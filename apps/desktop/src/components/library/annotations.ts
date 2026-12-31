import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime, type ClippingAnnotation } from "../newspaper/newspaper-api";
import { validPlace, type Place } from "./book-api";
import { libraryRequest } from "./browser-session";
import { canAnnotate, noteKey, changeLibrary, localAnnotations, offline } from "./offline";

type Body = {
  id:string; revision:string; kind:"highlight"|"clip"|"note";
  place:Place; ocr?:boolean; pageId?:string; start:number; quote:string; noteMarkdown:string; image:string|null;
};
type Labels = Pick<ClippingAnnotation,"tags"|"collections">;
export type Annotation = { body:Body; labels:Labels };
type Change = { id:string; before:string|null; previous:Labels; next:Annotation|null };
export type AnnotationDraft = { book:string; change:Change; attempted?:boolean; error?:boolean };

const object = (v: unknown): v is Record<string,unknown> => !!v && typeof v==="object";
const names = (v: unknown) => Array.isArray(v) && v.every(n=>typeof n==="string");
function valid(v: unknown): v is Annotation {
  if (!object(v) || !object(v.body) || !object(v.labels)) return false;
  const b=v.body;
  return typeof b.id==="string" && typeof b.revision==="string" && validPlace(b.place) &&
    (b.kind==="note" || b.kind==="clip" || b.kind==="highlight") &&
    (b.ocr===undefined || typeof b.ocr==="boolean") && (b.pageId===undefined || typeof b.pageId==="string") &&
    typeof b.start==="number" && Number.isSafeInteger(b.start) && b.start>=0 &&
    typeof b.quote==="string" && typeof b.noteMarkdown==="string" &&
    (b.image===null || typeof b.image==="string" && /^[A-Za-z0-9+/]+=*$/.test(b.image)) &&
    names(v.labels.tags) && names(v.labels.collections);
}
const disconnected = (e:unknown) => e instanceof TypeError || e instanceof DOMException;
async function request(id:string,change:Change|null) {
  let value:unknown;
  if (isTauriRuntime()) value=await invoke<unknown>("book_annotations",{id,change});
  else {
    const response=await libraryRequest("/api/library/books/"+encodeURIComponent(id)+"/annotations",{
      signal:AbortSignal.timeout(12000),
      ...(change && {method:"PUT",headers:{"Content-Type":"application/json"},body:JSON.stringify(change)})
    });
    if (!response.ok) throw new Error("Check annotation access and reopen the reader.");
    value=await response.json();
  }
  if (Array.isArray(value) && value.every(valid)) return value;
  throw new Error("Invalid annotations.");
}

// Store the snapshot separately so progress writes never copy saved clip images.
async function cache(book:string, entries:Annotation[], device:string, ack?:string) {
  await changeLibrary((data,store)=>{
    if (data.grant.id!==device || !canAnnotate(book,data.grant)) return;
    if (!data.grant.viewLabels) entries=entries.map(({body})=>({body,labels:{tags:[],collections:[]}}));
    if (data.editions.some(e=>noteKey(e.item)===book)) store.put(entries,"notes:"+book);
    if (ack) data.annotationDrafts?.delete(ack);
  });
}

export async function cachedAnnotations(book:string) {
  const local=await localAnnotations(book);
  return Array.isArray(local) && local.every(valid) ? local : [];
}

export async function readAnnotations(book:string,signal:AbortSignal) {
  try {
    const device=offline()?.grant.id;
    const result=await request(book,null);
    if (!signal.aborted && device) await cache(book,result,device);
    return result;
  } catch (error) {
    if (!disconnected(error)) throw error;
    return cachedAnnotations(book);
  }
}

export function withDrafts(book:string, saved:Annotation[], drafts?:Map<string,AnnotationDraft>) {
  const result=new Map(saved.map(n=>[n.body.id,n]));
  for (const draft of drafts?.values() ?? []) {
    if (draft.book!==book) continue;
    const {id,next}=draft.change;
    if (next) result.set(id,next);
    else result.delete(id);
  }
  return [...result.values()];
}

export async function saveAnnotation(book:string,old:Annotation|undefined,next:Annotation|null) {
  const id=next?.body.id ?? old?.body.id;
  if (!id) throw new Error("Missing annotation");
  const change={id,before:old?.body.revision ?? null,previous:old?.labels ?? {tags:[],collections:[]},next};
  if (new Blob([JSON.stringify(change)]).size>128*1024) throw new Error("Shorten the note or reduce the selection.");
  if (!canAnnotate(book)) return request(book,change);
  await changeLibrary(data=>{
    if (!canAnnotate(book,data.grant)) throw new Error("Annotations disabled.");
    const drafts=data.annotationDrafts ??= new Map();
    const prior=drafts.get(id);
    if (prior?.attempted) throw new Error("Wait for sync before editing this annotation.");
    if (prior && !prior.change.before && !next) drafts.delete(id);
    else drafts.set(id,{book,change:prior ? {...prior.change,next} : change});
  });
  if (sending) void sending.then(syncAnnotations);
  else void syncAnnotations();
}

export function resolveDraft(id:string,copy:boolean) {
  return changeLibrary(data=>{
    const draft=data.annotationDrafts?.get(id);
    if (!draft?.error) return;
    const next=draft.change.next;
    if (copy && next) {
      const key=crypto.randomUUID();
      next.body={...next.body,id:key,revision:crypto.randomUUID()};
      data.annotationDrafts?.set(key,{book:draft.book,change:{id:key,before:null,previous:{tags:[],collections:[]},next}});
    }
    data.annotationDrafts?.delete(id);
  }).then(syncAnnotations);
}

let sending:Promise<boolean>|undefined;
export function syncAnnotations():Promise<boolean> {
  if (!navigator.onLine || !offline()?.annotationDrafts?.size) return Promise.resolve(false);
  return sending ??= flush().finally(()=>{ sending=undefined; });
}
async function flush() {
  let changed=false;
  const local=offline();
  if (!local) return false;
  for (const [id,draft] of local.annotationDrafts ?? []) {
    if (draft.error) continue;
    try {
      let sent:AnnotationDraft|undefined;
      await changeLibrary(data=>{
        const entry=data.annotationDrafts?.get(id);
        if (data.grant.id!==local.grant.id || !canAnnotate(draft.book,data.grant) || !entry || entry.error) return;
        entry.attempted=true;
        sent=entry;
      });
      if (!sent) continue;
      const response=await request(sent.book,sent.change);
      await cache(sent.book,response,local.grant.id,id);
      changed=true;
    } catch (error) {
      if (disconnected(error)) break;
      await changeLibrary(data=>{
        const entry=data.annotationDrafts?.get(id);
        if (entry && data.grant.id===local.grant.id) entry.error=true;
      }).catch(()=>undefined);
    }
  }
  return changed;
}
