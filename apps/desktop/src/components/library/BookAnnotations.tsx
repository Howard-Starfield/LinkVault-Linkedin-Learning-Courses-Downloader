import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { Highlighter, NotebookPen, Pencil, Scissors, Trash2 } from "lucide-react";
import { Button, Dialog, IconButton } from "../primitives";
import { ClippingAnnotationDialog } from "../newspaper/ClippingAnnotationDialog";
import type { ClippingAnnotation, NormalizedCropRect } from "../newspaper/newspaper-api";
import type { Book, Place } from "./book-api";
import { useOffline } from "./offline";
import { type Annotation, readAnnotations, saveAnnotation, resolveDraft, withDrafts } from "./annotations";
import "./annotations.css";

type Body = Annotation["body"];
export type NoteSource = Omit<Book,"fileType"> & {fileType:Book["fileType"]|"newspaper"};
type Selection = Pick<Body,"start"|"quote"|"place">;
type Editor = { body:Body; old?:Annotation; source?:HTMLCanvasElement|HTMLImageElement; preview?:string };
const crop = { x:.06, y:.06, width:.88, height:.32 };
const names = { note:"Note", highlight:"Highlight", clip:"Clip" };

// Only plain text offsets, never book HTML. Verify the quote before painting
// a range so a different linked version cannot highlight unrelated text.
function selected(root:HTMLElement, position:number):Selection|undefined {
  const selection = document.getSelection();
  if (!selection?.rangeCount || selection.isCollapsed) return;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return;
  const quote = range.toString();
  if (!quote.trim()) return;
  const before = document.createRange();
  before.selectNodeContents(root);
  before.setEnd(range.startContainer,range.startOffset);
  const start = before.toString().length;
  const block = root.classList.contains("book-page") ? 0 :
    Math.max(0,Array.from(root.children).findIndex(node=>node.contains(range.startContainer)));
  const target = root.classList.contains("book-page") ? root : root.children[block] ?? root;
  const box = target.getBoundingClientRect();
  const fraction = (range.getBoundingClientRect().top-box.top+target.scrollTop)/Math.max(1,target.scrollHeight);
  return {start,quote,place:{position,block,offset:Math.round(Math.max(0,Math.min(1,fraction))*1000000)}};
}

export function textRanges(root:HTMLElement) {
  const walker=document.createTreeWalker(root,NodeFilter.SHOW_TEXT);
  const runs:{node:Node;start:number;end:number}[]=[];
  let count=0;
  while (walker.nextNode()) {
    const node=walker.currentNode, start=count;
    count+=node.nodeValue?.length ?? 0;
    runs.push({node,start,end:count});
  }
  return (start:number,length:number)=>{
    const a=runs.find(r=>r.end>start), b=runs.find(r=>r.end>=start+length);
    if (!a || !b) return;
    const range=document.createRange();
    range.setStart(a.node,start-a.start);
    range.setEnd(b.node,start+length-b.start);
    return range;
  };
}

function paint(root:HTMLElement, items:Annotation[], position:number, ocr:boolean, pageId?:string) {
  const text=root.textContent ?? "";
  const highlight=new Highlight();
  const rangeAt=textRanges(root);
  for (const {body} of items) {
    const {start,quote}=body;
    if (!!body.ocr!==ocr || (pageId ? body.pageId!==pageId : body.place.position!==position)
      || !quote || !text.startsWith(quote,start)) continue;
    const range=rangeAt(start,quote.length);
    if (range) highlight.add(range);
  }
  CSS.highlights.set("book-ink",highlight);
}

function jpeg(source:NonNullable<Editor["source"]>,rect:NormalizedCropRect,preview=false) {
  const w=source instanceof HTMLImageElement ? source.naturalWidth : source.width;
  const h=source instanceof HTMLImageElement ? source.naturalHeight : source.height;
  const canvas=document.createElement("canvas");
  const ctx=canvas.getContext("2d");
  if (!ctx || !w || !h) throw new Error("Wait for this page to finish loading.");
  for (const limit of [1200,900,660,480,320]) {
    const scale=Math.min(1,limit/Math.max(w*rect.width,h*rect.height));
    canvas.width=Math.max(1,Math.round(w*rect.width*scale));
    canvas.height=Math.max(1,Math.round(h*rect.height*scale));
    ctx.fillStyle="white";
    ctx.fillRect(0,0,canvas.width,canvas.height);
    ctx.drawImage(source,w*rect.x,h*rect.y,w*rect.width,h*rect.height,0,0,canvas.width,canvas.height);
    const url=canvas.toDataURL("image/jpeg",.85);
    if (preview) return url;
    if (url.length<=80000) return url.split(",")[1];
  }
  throw new Error("Try a smaller area.");
}

export function BookAnnotations({item,sheet,place,labels,jump,ocr}:{
  item:NoteSource; sheet:RefObject<HTMLElement|null>; place:Place; labels:boolean; jump:(note:Body)=>void;
  ocr?:{dialog:RefObject<HTMLDialogElement|null>;pageId?:string;text:string;busy:boolean};
}) {
  const local=useOffline();
  const drafts=local?.annotationDrafts;
  const pending=[...(drafts?.values() ?? [])].filter(d=>d.book===item.id);
  const [saved,setSaved]=useState<Annotation[]>([]);
  const items=useMemo(()=>withDrafts(item.id,saved,drafts),[item.id,saved,drafts]);
  const [selection,setSelection]=useState<Selection>();
  const [list,setList]=useState(false);
  const [editor,setEditor]=useState<Editor>();
  const [error,setError]=useState("");
  const [remove,setRemove]=useState("");
  const [reload,setReload]=useState(0);
  const opened=useRef(false);
  const close=useCallback(()=>{setList(false);setRemove("");setError("");},[]);
  const position=place.position;
  useEffect(()=>{
    const refresh=()=>setReload(n=>n+1);
    window.addEventListener("online",refresh);
    return ()=>window.removeEventListener("online",refresh);
  },[]);
  useEffect(()=>{
    const controller = new AbortController();
    void readAnnotations(item.id,controller.signal).then(result=>{
      if (!controller.signal.aborted) setSaved(result);
    }).catch(()=>{ if (!controller.signal.aborted) setError("Couldn’t load annotations. Check access and reopen the reader."); });
    return ()=>controller.abort();
  },[item.id,pending.length,reload]);
  useEffect(()=>{
    if (!item.annotation || opened.current) return;
    const match=items.find(a=>a.body.id===item.annotation);
    if (match) { opened.current=true; jump(match.body); setList(!!match.body.ocr===!!ocr); }
  },[item.annotation,items,jump]);
  useEffect(()=>{
    const root=sheet.current;
    if (!root) return;
    const capture=()=>setSelection(selected(root,position));
    document.addEventListener("selectionchange",capture);
    return ()=>document.removeEventListener("selectionchange",capture);
  },[sheet,position]);
  useEffect(()=>{
    const root=sheet.current;
    if (!root || !CSS.highlights || typeof Highlight==="undefined") return;
    const draw=()=>paint(root,items,position,!!ocr,ocr?.pageId);
    draw();
    const observer=new MutationObserver(draw);
    if (!ocr && item.fileType==="pdf") observer.observe(root,{childList:true,subtree:true});
    return ()=>{observer.disconnect();CSS.highlights.delete("book-ink");};
  },[sheet,position,items,item.fileType,ocr?.text,ocr?.pageId]);

  const media=()=>sheet.current?.querySelector<HTMLCanvasElement>("canvas[data-ready]") ??
    Array.from(sheet.current?.querySelectorAll("img") ?? []).find(img=>img.naturalWidth>0 && img.getBoundingClientRect().bottom>0 && img.getBoundingClientRect().top<innerHeight);
  function create(kind:Body["kind"], text?:Selection, source?:Editor["source"]) {
    const body={id:crypto.randomUUID(),revision:crypto.randomUUID(),kind,noteMarkdown:"",image:null,
      start:0,quote:"",place,...text,...(ocr && {ocr:true,pageId:ocr.pageId})};
    let preview:string|undefined;
    try {
      if (source) preview=jpeg(source,{x:0,y:0,width:1,height:1},true);
    } catch { setError("Couldn’t prepare this area. Reopen the page and try again."); return; }
    window.getSelection()?.removeAllRanges();
    setSelection(undefined);
    close();
    setEditor({body,source,preview});
  }
  async function save(old:Annotation|undefined,next:Annotation|null) {
    try {
      const result=await saveAnnotation(item.id,old,next);
      if (result) setSaved(result);
      setEditor(undefined);setRemove("");setError("");
    } catch (reason) {setError(reason instanceof Error ? reason.message : "Couldn’t save this change. Reopen the reader to refresh.");}
  }
  function done(details:ClippingAnnotation, rect?:NormalizedCropRect) {
    if (!editor) return;
    const {body,source,old}=editor;
    const {noteMarkdown,...names}=details;
    try {
      const image=source && rect ? jpeg(source,rect) : body.image;
      void save(old,{body:{...body,revision:crypto.randomUUID(),noteMarkdown,image},labels:names});
    } catch {setError("Choose a smaller area.");}
  }
  const current=selection?.place.position===position ? selection : undefined;
  const messages=pending.filter(d=>d.error);
  const visible=items.slice().sort((a,b)=>Number(b.body.id===item.annotation)-Number(a.body.id===item.annotation)
    || a.body.place.position-b.body.place.position || a.body.start-b.body.start);
  return <>
    <IconButton className="book-notes-button" title="Notes and clips" aria-label="Notes and clips" data-pending={!!pending.length}
      disabled={ocr?.busy} onClick={()=>setList(true)}><NotebookPen/></IconButton>
    {current && !ocr?.busy && !list && !editor && <div className="book-selection" onPointerDown={event=>event.preventDefault()}>
      {current.quote.length>6000 ? <small>Select up to 6,000 characters.</small> : <>
        <Button variant="ghost" onClick={()=>create("highlight",current)}><Highlighter/>Highlight</Button>
        <Button variant="ghost" onClick={()=>create("clip",current)}><Scissors/>Clip text</Button>
      </>}
    </div>}
    {editor && <ClippingAnnotationDialog value={{noteMarkdown:editor.body.noteMarkdown,
      tags:editor.old?.labels.tags ?? [],collections:editor.old?.labels.collections ?? []}}
      book={{title:names[editor.body.kind],quote:editor.body.quote,labels,image:editor.body.image,required:editor.body.kind==="note",error}}
      preview={editor.preview ? {local:true,rect:crop,url:editor.preview} : undefined} done={done} close={()=>{setEditor(undefined);setError("");}}/>}
    {list && <Dialog open title="Notes and clips" portal={ocr?.dialog.current} onOpenChange={close} className="book-notes">
      <div className="book-note-actions">
        <Button disabled={!!ocr && !ocr.text} onClick={()=>create("note")}><Pencil/>Add note</Button>
        {!ocr && (item.fileType==="pdf" || media()) && <Button variant="ghost" onClick={()=>{
          const source=media();
          if (source) create("clip",undefined,source);
          else setError("Wait for this page to finish loading.");
        }}><Scissors/>Clip area</Button>}
      </div>
      <small>Select text on the page to highlight or clip it.</small>
      {error && <p role="alert">{error}</p>}
      {pending.length>messages.length && <small role="status">Waiting to sync</small>}
      {messages.map(({change})=><div key={change.id} role="alert">
        {change.next ? <>
          This edit couldn’t sync. Keep the PC version or save a separate copy.
          <blockquote dir="auto">{change.next.body.noteMarkdown || change.next.body.quote || "Area clip"} · {change.next.body.ocr || item.fileType==="pdf"?"Page":"Section"} {change.next.body.place.position}</blockquote>
        </> : "The PC copy changed before removal. Keep it and review the latest version."}
        <div className="book-note-actions">
          <Button variant="ghost" onClick={()=>void resolveDraft(change.id,false).then(()=>setReload(n=>n+1))}>Keep PC version</Button>
          {change.next && <Button onClick={()=>void resolveDraft(change.id,true)}>Save as copy</Button>}
        </div>
      </div>)}
      {visible.map(entry=>{
        const {body}=entry;
        const locked=drafts?.get(body.id)?.attempted;
        return <article key={body.id}>
          <button className="book-note-open" onClick={()=>{close();jump(body);}}>
            <small>{names[body.kind]} · {body.ocr?"Page text":item.fileType==="pdf"?"Page":"Section"} {body.place.position}</small>
            {body.quote && <blockquote dir="auto">{body.quote}</blockquote>}
            {body.image && <img src={"data:image/jpeg;base64,"+body.image} alt="Clipped area"/>}
            {body.noteMarkdown && <p dir="auto">{body.noteMarkdown}</p>}
            <small>{[...entry.labels.tags.map(t=>"#"+t),...entry.labels.collections].join(" · ")}</small>
          </button>
          <div className="book-note-actions">
            <Button variant="ghost" disabled={locked} onClick={()=>{close();setEditor({body,old:entry});}}><Pencil/>Edit</Button>
            <Button variant="ghost" disabled={locked} onClick={()=>remove===body.id ? void save(entry,null) : setRemove(body.id)}>
              <Trash2/>{remove===body.id?"Confirm removal":"Remove"}</Button>
          </div>
        </article>;
      })}
    </Dialog>}
  </>;
}
