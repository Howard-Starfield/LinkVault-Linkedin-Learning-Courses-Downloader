import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import { validPlace } from "./book-api";
import { isItem } from "./home-api";
import { noteKey, offline, offlineSnapshot } from "./offline";
import { clippingDrafts, names, placeLabel, savedNotes, type Note } from "./offline-notes";

export type Moment = { kind:string; source:string; track:string; at:number };
type Edit = { moment:Moment; before:string|null; note:string|null };
const url="/api/library/notebook";

export function timeLabel(ms:number) {
  const s=Math.floor(ms/1000);
  const pad=(v:number)=>String(v).padStart(2,"0");
  return (s>=3600 ? Math.floor(s/3600)+":"+pad(Math.floor(s/60)%60) : Math.floor(s/60))+":"+pad(s%60);
}

export async function saveMoment(change:Edit) {
  if (isTauriRuntime()) return invoke<void>("library_notebook",{change});
  const result=await libraryRequest(url,{
    method:"PUT",keepalive:true,headers:{"Content-Type":"application/json"},body:JSON.stringify(change)
  });
  if (!result.ok) throw new Error("Bookmark unavailable.");
}

function parse(value:unknown):Note {
  if (!value || typeof value!=="object") throw new Error("Invalid entry.");
  const {id,kind,item,quote,note,location,tags,collections,annotation,place,at}=value as Record<string,unknown>;
  const strings=(v:unknown):v is string[]=>Array.isArray(v) && v.every(s=>typeof s==="string");
  if (!isItem(item) || typeof id!=="string" || typeof kind!=="string" || !Object.prototype.hasOwnProperty.call(names,kind)
    || typeof quote!=="string" || typeof note!=="string" || typeof location!=="string"
    || !strings(tags) || !strings(collections) || (annotation!==undefined && typeof annotation!=="string")
    || (place!==undefined && !validPlace(place))
    || (at!==undefined && (typeof at!=="number" || !Number.isSafeInteger(at) || at<0 || !item.target)))
    throw new Error("Invalid entry.");
  return {id,kind:kind as Note["kind"],item:{...item,place,annotation,at},quote,note,tags,collections,
    location:location || (place ? placeLabel(item,place) : "")};
}

export async function readNotebook(local:boolean,signal:AbortSignal) {
  const data=local ? await offlineSnapshot() : offline();
  const entries=data ? clippingDrafts(data) : [];
  // Overlay unsent replacements and removals once, just like the reader.
  const pending=new Set<string>();
  if (data) {
    const books=new Set<string>();
    for (const [id,draft] of data.annotationDrafts ?? []) {
      pending.add("booknote."+draft.book+"."+id);
      books.add(draft.book);
    }
    for (const edition of data.editions) {
      signal.throwIfAborted();
      if (!local && !books.has(noteKey(edition.item))) continue;
      const notes=await savedNotes(data,edition);
      entries.push(...(local ? notes : notes.filter(note=>pending.has(note.id))));
    }
    if (data.grant.id!==offline()?.grant.id) throw new Error("Offline access expired.");
    if (local) return entries;
  }
  let raw:unknown;
  if (isTauriRuntime()) raw=await invoke<unknown>("library_notebook",{change:null});
  else {
    const response=await libraryRequest(url,{signal});
    if (!response.ok) throw new Error("Notebook unavailable.");
    raw=await response.json();
  }
  if (!Array.isArray(raw)) throw new Error("Invalid notebook.");
  return entries.concat(raw.map(parse).filter(note=>!pending.has(note.id)));
}
