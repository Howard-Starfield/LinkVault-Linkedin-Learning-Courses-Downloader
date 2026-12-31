import { LibraryTitle } from "../newspaper/EditionName";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { Bookmark, ChevronRight, ExternalLink, Highlighter, Pencil, Scissors, StickyNote } from "lucide-react";
import { Button, IconButton } from "../primitives";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { libraryBrowser, sources, type Item } from "./home-api";
import { MomentEditor } from "./MediaBookmark";
import { readNotebook, timeLabel } from "./notebook-api";
import { names, type Note } from "./offline-notes";
import { keywords } from "./offline-search";
import "./notebook.css";

const filters={all:"All",highlight:"Highlights",note:"Notes",clip:"Clips",bookmark:"Bookmarks"};
const icons={bookmark:Bookmark,clip:Scissors,note:StickyNote,highlight:Highlighter};
const native=isTauriRuntime();
type Filter=keyof typeof filters;
type Props={
  query:string; local:boolean; revision:number; initial?:string;
  open:(item:Item,button?:HTMLElement)=>void; cover:(item:Item)=>ReactNode;
};

function find(entries:Note[],query:string,filter:Filter) {
  let terms:RegExp[];
  try { terms=query ? keywords(query) : []; }
  catch { return {items:[],invalid:true}; }
  const items=entries.filter(({item,kind,quote,note,tags,collections,location})=>{
    if (filter!=="all" && kind!==filter && !(filter==="note" && note)) return false;
    if (!terms.length) return true;
    const text=[item.title,item.titleZh,item.issue,sources[item.kind],location,names[kind],quote,note,...tags,...collections,
      item.at===undefined ? "" : timeLabel(item.at)].join(" ").normalize("NFKC").replace(/\s+/gu," ");
    return terms.every(word=>word.test(text));
  });
  return {items,invalid:false};
}

function Passage({text,quote=false}:{text:string;quote?:boolean}) {
  const [full,setFull]=useState(false);
  const long=text.length>420;
  const Body=quote ? "blockquote" : "p";
  return <Body dir="auto">{long && !full ? text.slice(0,420)+"…" : text}
    {long && <button aria-expanded={full} onClick={()=>setFull(!full)}>{full ? "Show less" : "Show more"}</button>}
  </Body>;
}

export default function Notebook({query,local,revision,initial,open,cover}:Props) {
  const [entries,setEntries]=useState<Note[]>();
  const [error,setError]=useState("");
  const [filter,setFilter]=useState<Filter>("all");
  const [limit,setLimit]=useState(48);
  const [edit,setEdit]=useState<Note>();
  const [reload,setReload]=useState(0);
  const [jump,setJump]=useState(initial);
  const finish=useCallback((saved:boolean)=>{
    setEdit(undefined);
    if (saved) setReload(n=>n+1);
  },[]);
  useEffect(()=>{
    const controller=new AbortController();
    setError("");
    readNotebook(local,controller.signal).then(result=>{
      if (!controller.signal.aborted) setEntries(result);
    }).catch(()=>{
      if (controller.signal.aborted) return;
      setEntries(undefined);
      setError("Couldn’t open Notebook. Refresh the library and try again.");
    });
    return ()=>controller.abort();
  },[local,revision,reload]);
  useEffect(()=>{
    if (!entries || !jump) return;
    setJump(undefined);
    const match=entries.find(entry=>entry.id===jump);
    if (match?.item.at!==undefined) open(match.item);
    else setError("This bookmark is no longer available in the browser. Check the file and its sharing settings.");
  },[entries,jump,open]);
  useEffect(()=>setLimit(48),[query,filter]);

  const {items,invalid}=find(entries ?? [],query,filter);
  return <section className="notebook" aria-label="Notebook">
    <div className="notebook-filters" role="group" aria-label="Filter notebook">
      {(Object.keys(filters) as Filter[]).map(key=>
        <button key={key} aria-pressed={key===filter} onClick={()=>setFilter(key)}>{filters[key]}</button>)}
    </div>
    {error && <p role="alert">{error}</p>}
    {invalid ? <p role="alert">Enter up to 12 words or quoted phrases within 160 characters.</p> :
      <p role="status">{!entries ? !error && "Opening Notebook…" :
        items.length ? items.length+(items.length===1 ? " entry" : " entries")+(local ? " on this device" : "") :
        query || filter!=="all" ? "No matches. Try another word or filter." :
        local ? "No saves in your offline copies yet." : "Bookmarks, highlights, notes and clips from your library appear here."}</p>}
    {items.slice(0,limit).map(entry=>{
      const {item,kind,id,location,quote,note,tags,collections,status}=entry;
      const Icon=icons[kind];
      const browser=native && item.at!==undefined && (item.kind==="coursera" || item.kind==="file");
      const available=native || item.kind!=="clipping" || !!item.draft;
      const time=item.at===undefined ? "" : timeLabel(item.at);
      const action=time ? (browser ? "Play in browser at " : "Play at ")+time :
        item.draft ? "Open draft" : item.kind==="clipping" ? "Open clip" : "Open source";
      return <article key={id} className="notebook-entry" data-kind={kind}>
        {cover(item)}
        <div className="notebook-body">
          <div className="notebook-meta"><Icon size={15}/>{[names[kind],item.issue,location,time].filter(Boolean).join(" · ")}
            {status && <strong>{status}</strong>}</div>
          <h3><LibraryTitle item={item}/></h3>
          {quote && <Passage text={quote} quote/>}
          {note && <Passage text={note}/>}
          {(tags.length>0 || collections.length>0) && <small>{[...tags.map(tag=>"#"+tag),...collections].join("  ·  ")}</small>}
          <div className="notebook-links">
            {available ? <button aria-label={action+" · "+item.title} onClick={event=>{
              if (browser) void libraryBrowser("open",id).catch(()=>setError("Couldn’t open this bookmark in the browser."));
              else open(item,event.currentTarget);
            }}>{action}{browser ? <ExternalLink size={14}/> : <ChevronRight size={15}/>}</button> :
              <span>Open this clipping in the desktop app.</span>}
            {time && <IconButton title="Edit bookmark" aria-label={"Edit bookmark at "+time} onClick={()=>setEdit(entry)}><Pencil size={16}/></IconButton>}
          </div>
        </div>
      </article>;
    })}
    {items.length>limit && <Button onClick={()=>setLimit(n=>n+48)}>Show more entries</Button>}
    {edit?.item.at!==undefined && edit.item.target && <MomentEditor close={finish} before={edit.note}
      moment={{kind:edit.item.kind,source:edit.item.id,track:edit.item.target,at:edit.item.at}}/>}
  </section>;
}
