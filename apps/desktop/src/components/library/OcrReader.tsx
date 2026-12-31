import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, LoaderCircle, ScanText, Search, X } from "lucide-react";
import { Button, IconButton } from "../primitives";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { BookAnnotations, type NoteSource } from "./BookAnnotations";
import { type Place } from "./book-api";
import { offline } from "./offline";
import { pageSource, recognizer, transcript, type Language, type ScanSource, type Transcript } from "./ocr";
import "./ocr.css";

export type TextAccess = { read:boolean; save:boolean; annotate:boolean; labels:boolean };
export type Target = { position:number; match?:string; offset?:number; start?:number; quote?:string; annotation?:string };

type Props = {
  item:NoteSource; input:ScanSource; target:Target; access:TextAccess;
  onTurn:(position:number)=>void;
  close:(position:number,native?:Place)=>void;
};

export function OcrReader({item,input,target,access,onTurn,close}:Props) {
  const dialog=useRef<HTMLDialogElement>(null);
  const sheet=useRef<HTMLElement>(null);
  const job=useRef<AbortController|null>(null);
  const paper="pages" in input;
  const total=paper ? input.pages.length : input.total;
  const [page,setPage]=useState(target.position);
  const [language,setLanguage]=useState<Language>(paper?"chi_tra":"eng");
  const [saved,setSaved]=useState<Transcript|null>(null);
  const [reading,setReading]=useState(true);
  const [status,setStatus]=useState("");
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const [query,setQuery]=useState(target.match ?? "");
  const [index,setIndex]=useState(0);
  const [count,setCount]=useState(0);
  const [anchor,setAnchor]=useState<Target>(target);
  const current=paper ? input.pages[page-1] : undefined;
  const available=!paper || current?.status==="completed" && !!current.mediaUrl;
  const text=saved?.text ?? "";
  const canRead=access.read || !!offline()?.grant.searchContent;
  const canSave=access.read && access.save && (isTauriRuntime() || navigator.onLine);
  useLayoutEffect(()=>{
    const el=dialog.current;
    el?.showModal();
    return ()=>{ job.current?.abort(); el?.close(); };
  },[]);
  useEffect(()=>{
    const controller=new AbortController();
    const {signal}=controller;
    setReading(true);
    setSaved(null);
    setError("");
    setStatus("");
    async function read() {
      if (!canRead || !available) return;
      const data=await transcript(await pageSource(input,item.id,page),signal);
      if (signal.aborted) return;
      if (data) setLanguage(data.language);
      setSaved(data);
    }
    void read().catch(()=>{
      if (!signal.aborted) setError("Couldn’t load saved text. Check access or try scanning this page.");
    }).finally(()=>{ if (!signal.aborted) setReading(false); });
    return ()=>controller.abort();
  },[page,canRead,available,input,item.id]);

  useLayoutEffect(()=>{
    const root=sheet.current;
    if (!root) return;
    root.scrollTop=0;
    const node=root.firstChild;
    const literal=query.trim().replace(/[.*+?^${}()|[\]\\]/g,"\\$&").replace(/\s+/g,"\\s+");
    const matches=literal ? Array.from(text.matchAll(new RegExp(literal,"giu"))) : [];
    setCount(matches.length);
    const hit=matches[index];
    const start=hit?.index ?? anchor.start;
    const quote=hit?.[0] ?? anchor.quote;
    if (!node || !quote || start===undefined || !text.startsWith(quote,start)) {
      root.scrollTop=root.scrollHeight*(anchor.offset ?? 0)/1000000;
      return;
    }
    const range=new Range();
    range.setStart(node,start);
    range.setEnd(node,start+quote.length);
    const reveal=()=>{
      root.scrollTop+=range.getBoundingClientRect().top-root.getBoundingClientRect().top-root.clientHeight/3;
    };
    reveal();
    const resize=new ResizeObserver(reveal);
    resize.observe(root);
    if (hit && typeof Highlight!=="undefined") CSS.highlights.set("ocr-find",new Highlight(range));
    return ()=>{ resize.disconnect(); CSS.highlights?.delete("ocr-find"); };
  },[query,text,index,anchor,page]);

  async function scan(all:boolean) {
    if (job.current) return;
    const controller=new AbortController();
    job.current=controller;
    const {signal}=controller;
    setBusy(true);
    setError("");
    setQuery("");
    const engine=recognizer(input,language,signal);
    let added=0, skipped=0, empty=0;
    try {
      for(let n=all?1:page; n<=(all?total:page); n++) {
        signal.throwIfAborted();
        setStatus("Scanning page "+n+" of "+total+"…");
        if (paper && (input.pages[n-1].status!=="completed" || !input.pages[n-1].mediaUrl)) { skipped++; continue; }
        const source=canSave ? await pageSource(input,item.id,n) : null;
        if (all && source && await transcript(source,signal)) { skipped++; continue; }
        const data=await engine.scan(n,all);
        signal.throwIfAborted();
        if (!data) { skipped++; continue; }
        if (!data.text) { empty++; continue; }
        if (n===page) { setSaved(data); setAnchor({position:page}); }
        if (source) await transcript(source,signal,data);
        added++;
      }
      const summary=[added+" scanned",skipped && skipped+" skipped",empty && empty+" without text"].filter(Boolean);
      setStatus(all ? summary.join(" · ") : empty ? "No text found. Try a different language."
        : canSave ? "Saved for library search" : "Recognized on this device until you leave this page.");
    } catch {
      setStatus(signal.aborted ? "Scan stopped" : "");
      if (!signal.aborted) setError("Scan incomplete. Check the page, language and connection, then try again.");
    } finally {
      void engine.close();
      setBusy(false);
      job.current=null;
    }
  }

  function move(next:Target) {
    if (next.position!==page) { setSaved(null); setReading(true); }
    setAnchor(next);
    setIndex(0);
    setQuery("");
    setPage(next.position);
  }
  function turn(position:number) {
    move({position});
    onTurn(position);
  }

  return <dialog ref={dialog} className="ocr-view" aria-label="Page text" onCancel={e=>{e.preventDefault();close(page);}}>
    <div className="ocr-title">
      <div><h2>Page text</h2><p title={item.title}>{item.title}</p></div>
      <IconButton aria-label="Close page text" onClick={()=>close(page)}><X/></IconButton>
    </div>
    <div className="ocr-actions">
      <select aria-label="Recognition language" value={language} disabled={busy || reading}
        onChange={event=>{const value=event.target.value;if (value==="eng" || value==="chi_tra" || value==="chi_sim") setLanguage(value);}}>
        <option value="eng">English</option><option value="chi_tra">繁體中文</option><option value="chi_sim">简体中文</option>
      </select>
      {busy ? <Button variant="ghost" onClick={()=>job.current?.abort()}><LoaderCircle className="lv-button-spinner" aria-hidden/>Stop scan</Button> : <>
        <Button disabled={reading || !available} onClick={()=>void scan(false)}><ScanText/>{text?"Rescan page":"Scan page"}</Button>
        {canSave && total>1 && <Button variant="ghost" disabled={reading} onClick={()=>void scan(true)}>Scan all pages</Button>}
      </>}
    </div>
    {text && <div className="ocr-find">
      <Search/><input type="search" placeholder="Find on this page" aria-label="Find on this page" maxLength={160} value={query}
        onChange={e=>{setQuery(e.target.value);setIndex(0);}} onKeyDown={e=>{
          if (e.key==="Enter" && count) setIndex((index+(e.shiftKey?-1:1)+count)%count);
        }}/>
      {query.trim() && <><span>{count?index+1:0} / {count}</span>
        <IconButton aria-label="Next match" disabled={count<2} onClick={()=>setIndex((index+1)%count)}><ChevronRight/></IconButton></>}
    </div>}
    <p className="ocr-status" role={error?"alert":"status"}>{error || status || (reading ? "Checking for saved text…" :
      !available ? "This page hasn’t finished downloading." :
      !canSave ? "Local reading only. New scans won’t enter library search." :
      text ? "Check the wording against the original before quoting." :
      total===1 ? "Scans run locally. You can search saved text from Home." :
      paper ? "Scans run locally. Scan all skips saved and unavailable pages." :
      "Scans run locally. Scan all skips saved pages and pages with selectable text.")}</p>
    {!text && !reading && !busy && available && <div className="ocr-prompt">
      <ScanText/><h3>Read the words on this page</h3>
      <p>Choose the language on the page and scan it to make the text selectable.</p>
    </div>}
    <article ref={sheet} className="ocr-text" dir="auto" tabIndex={0} aria-label="Recognized text" hidden={!text}>{text}</article>
    <div className="ocr-footer">
      <IconButton aria-label="Previous text page" disabled={busy || page<=1} onClick={()=>turn(page-1)}><ChevronLeft/></IconButton>
      <span>Page {current?.pageNumber ?? page} of {total}</span>
      <IconButton aria-label="Next text page" disabled={busy || page>=total} onClick={()=>turn(page+1)}><ChevronRight/></IconButton>
    </div>
    {access.annotate && <BookAnnotations item={item} sheet={sheet} labels={access.labels}
      ocr={{dialog,pageId:current?.id,text,busy}} place={{position:page,block:0,offset:0}}
      jump={body=>{
        if (!body.ocr) { close(page,body.place);return; }
        const n=paper ? input.pages.findIndex(p=>p.id===body.pageId)+1 : body.place.position;
        if (n>0 && n<=total) move({...body.place,position:n,start:body.start,quote:body.quote});
        else setError("The original page is unavailable. The saved note is still in Notes and clips.");
      }}/>}
  </dialog>;
}
