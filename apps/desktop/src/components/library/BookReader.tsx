import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowLeft, Bookmark, ChevronLeft, ChevronRight, FolderOpen, List, Minus, Plus, ScanText, Trash2 } from "lucide-react";
import { Button, Dialog, IconButton } from "../primitives";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { cacheBook, manage, offline, useOffline } from "./offline";
import { loadBook, waiting } from "./offline-books";
import type { Book, Place, Places } from "./book-api";
import { placeLabel } from "./offline-notes";
import { discover } from "./discovery-api";
import { openEbook, type Ebook } from "./ebook";
import { useBookPlaces } from "./useBookPlaces";
import { BookAnnotations, textRanges } from "./BookAnnotations";
import { OcrReader, type Target } from "./OcrReader";
import "./book-reader.css";

type Content = Ebook | Awaited<ReturnType<typeof import("./pdf").openPdf>>;
type ReaderProps = { readOcr?:boolean; saveOcr?:boolean; annotate?:boolean; label?:boolean; item: Book; back: () => void };
const start = (position: number): Place => ({ position, block: 0, offset: 0 });
const same = (a: Place, b: Place) => a.position === b.position && a.block === b.block && a.offset === b.offset;

export default function BookReader({ item, sync, back, annotate=true, label=true,readOcr=true,saveOcr=true }: ReaderProps & { sync: boolean }) {
  const [loaded, setLoaded] = useState<{ content: Content; places: Places | null }>();
  const [error, setError] = useState("");
  const [cacheError, setCacheError] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let content: Content | undefined;
    async function read() {
      const device = offline()?.grant;
      const {blob,places,downloaded} = await loadBook(item.id,sync,signal);
      const bytes = await blob.arrayBuffer();
      signal.throwIfAborted();
      content = item.fileType === "pdf" ? await (await import("./pdf")).openPdf(bytes, signal, blob)
        : await openEbook(item.fileType, bytes, signal);
      if (signal.aborted) { content.destroy(); return; }
      if (device?.books) {
        const entry = { kind:"file" as const, id:item.id, title:item.title, fileType:item.fileType,
          issue:null, target:null, position:null, total:null, resumed:null, added:Math.floor(Date.now()/1000), partial:false };
        const previous = offline()?.books?.get(item.id);
        const record = places ? {places,updated:places.last ? previous?.updated ?? entry.added : null} : undefined;
        await cacheBook(entry,downloaded ? blob : null,device.id,record).catch(() => setCacheError(true));
      }
      if (!signal.aborted) setLoaded({ content, places });
    }
    const timer = window.setTimeout(() => void read().catch(() => {
      if (!signal.aborted) setError("Couldn’t open this book. Check file access and the connection to your PC. Protected or damaged books can’t be read.");
    }), 0);
    return () => { clearTimeout(timer); controller.abort(); content?.destroy(); };
  }, [item, sync, attempt]);
  if (loaded) return <ReadingView annotate={annotate} label={label} readOcr={readOcr} saveOcr={saveOcr} item={item} back={back} cacheError={cacheError} {...loaded}/>;
  return <div className="book-reader">
    <div className="book-bar"><Button variant="ghost" onClick={back}><ArrowLeft/>Back to library</Button></div>
    <div className="book-message">
      <strong>{item.title}</strong>
      {error ? <><p role="alert">{error}</p>
        <Button onClick={() => { setError(""); setAttempt(n => n+1); }}>Try again</Button>
        {isTauriRuntime() && <Button variant="ghost" onClick={() => void discover({action:"locate", item:item.id})
          .catch(() => setError("File unavailable. Scan again in Library folders."))}><FolderOpen/>Show in folder</Button>}
      </> : <p role="status">Opening {item.fileType.toUpperCase()}…</p>}
    </div>
  </div>;
}

const Prose = memo(function Prose({ blocks }: { blocks: Ebook["sections"][number]["blocks"] }) {
  return blocks.map((b,i) => b.type === "heading" ? <h2 dir="auto" key={i}>{b.text}</h2>
    : b.type === "image" ? <img key={i} src={b.url} alt={b.text}/>
    : b.type === "quote" ? <blockquote dir="auto" key={i}>{b.text}</blockquote> : <p dir="auto" key={i}>{b.text}</p>);
});

function ReadingView({ item, content, places: initial, back, cacheError, annotate, label, readOcr, saveOcr }: ReaderProps & {
  content: Content; places: Places | null; cacheError: boolean;
}) {
  const storage = useOffline();
  const copy = storage?.editions.find(e => e.item.id===item.id);
  const pending = waiting(storage?.books?.get(item.id));
  const [notice, setNotice] = useState("");
  const pdf = "render" in content ? content : null;
  const sections = "sections" in content ? content.sections : null;
  const total = pdf?.total ?? sections?.length ?? 1;
  const unit = pdf ? "page" : "section";
  const sync = useBookPlaces(item.id, initial);
  const [ocr,setOcr]=useState<Target|undefined>(()=>{
    const position=Number(item.target?.startsWith("ocr:") && item.target.slice(4));
    if (pdf && Number.isInteger(position) && position>0 && position<=total) return {position,match:item.ocrMatch};
  });
  const [annotation,setAnnotation]=useState(item.annotation);
  const [place, setPlace] = useState(() => {
    if (ocr) return start(ocr.position);
    if (item.place && item.place.position <= total) return item.place;
    return initial?.last && initial.last.position <= total ? initial.last : start(1);
  });
  const { position } = place;
  const section = sections?.[position-1];
  const [zoom, setZoom] = useState(100);
  const [width, setWidth] = useState(0);
  const [list, setList] = useState(false);
  const [failed, setFailed] = useState(false);
  const close = useCallback(() => setList(false), []);
  const scroll = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLElement>(null);
  const anchor = useRef(place);
  const intentional = useRef(false);
  const offer = sync.places?.offer;
  async function choose(accept: boolean) {
    if (!offer) return;
    try {
      const target = await sync.choose(offer.event,accept);
      setNotice("");
      if (target) go(target,false);
    } catch { setNotice("Reconnect to choose a reading place."); }
  }
  const marked = sync.places?.bookmarks.some(mark => same(place, mark));
  const describe = (p: Place) => placeLabel(item,p);
  const change = (p: Place, save: boolean, debounce = false) => {
    anchor.current = p;
    setPlace(p);
    if (save) sync.add({ action: "progress", place: p, total }, debounce);
  };

  // A paragraph index survives line wrapping. Reapply the fractional offset
  // when a page renders, a local illustration loads or the viewport changes.
  const restore = useCallback(() => {
    const pane = scroll.current, article = sheet.current, p = anchor.current;
    if (!pane || !article) return;
    intentional.current = false;
    const target = pdf ? article : article.children[p.block];
    if (!target || (!p.block && !p.offset)) { pane.scrollTop = 0; return; }
    const box = target.getBoundingClientRect();
    pane.scrollTop += box.top - pane.getBoundingClientRect().top + box.height * p.offset / 1000000;
  }, [pdf]);
  useLayoutEffect(() => {
    const pane = scroll.current, article = sheet.current;
    if (!pane || !article) return;
    pane.focus({ preventScroll: true });
    function resize() {
      if (pane && pdf) setWidth(Math.max(1, Math.min(880, pane.clientWidth - (pane.clientWidth < 550 ? 12 : 56))));
      restore();
    }
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(pane);
    observer.observe(article);
    return () => observer.disconnect();
  }, [pdf, restore]);
  useLayoutEffect(() => {
    restore();
    if (scroll.current) scroll.current.scrollLeft = 0;
    const root=sheet.current;
    const pane=scroll.current;
    if (!root || !pane) return;
    const reveal=()=>{
      if (!item.find || item.place?.position!==position) return;
      const block=root.children[item.place.block];
      // Adjacent DOM paragraphs share a boundary without a text separator.
      const target=!pdf && block instanceof HTMLElement && block.textContent.includes(item.find) ? block : root;
      const literal=item.find.replace(/[.*+?^${}()|[\]\\]/g,"\\$&").replace(/\s+/g,"\\s*");
      const match=new RegExp(literal,"iu").exec(target.textContent ?? "");
      if (!match) return;
      const range=textRanges(target)(match.index,match[0].length);
      if (!range) return;
      if (typeof Highlight!=="undefined") CSS.highlights.set("book-find",new Highlight(range));
      const box=range.getBoundingClientRect(), view=pane.getBoundingClientRect();
      if (!intentional.current && (box.top<view.top || box.bottom>view.bottom))
        pane.scrollTop+=box.top-view.top-pane.clientHeight/3;
    };
    if (!pdf) reveal();
    setFailed(false);
    const dispose=pdf && width ? pdf.render(root,position,Math.round(width*zoom/100),()=>setFailed(true),reveal) : null;
    return ()=>{dispose?.();CSS.highlights?.delete("book-find");};
  }, [pdf, position, width, zoom, restore, item]);

  function track() {
    const pane = scroll.current, article = sheet.current;
    if (!intentional.current || !pane || !article || failed) return;
    const top = pane.getBoundingClientRect().top;
    let block = 0;
    if (!pdf && pane.scrollTop > 0) {
      let end = article.children.length - 1;
      while (block < end) {
        const mid = (block + end) >> 1;
        if (article.children[mid].getBoundingClientRect().bottom <= top) block = mid + 1;
        else end = mid;
      }
    }
    const box = (pdf ? article : article.children[block]).getBoundingClientRect();
    const offset = Math.round(Math.max(0, Math.min(1, (top - box.top) / (box.height || 1))) * 1000000);
    const p = { position, block, offset };
    if (!same(anchor.current,p)) change(p,true,true);
  }
  function go(p: Place, save = true) {
    if (!Number.isInteger(p.position) || p.position < 1 || p.position > total) return;
    close();
    change(p,save);
    if (p.position === position) restore();
    scroll.current?.focus({ preventScroll: true });
  }
  function intent() { intentional.current = true; }
  function mark(p: Place, add: boolean) { sync.add({ action:"bookmark", place:p, add }); }
  return <div className="book-reader" onKeyDown={event => {
    if (list || (event.target instanceof Element && event.target.closest("dialog, [role=dialog]")) || event.target instanceof HTMLInputElement || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      if (pdf && zoom > 100) return;
      event.preventDefault();
      go(start(position + (event.key === "ArrowRight" ? 1 : -1)));
    } else intent();
  }}>
    <div className="book-bar">
      <IconButton aria-label="Back to library" title="Back to library" onClick={async () => { if (await sync.close()) back(); }}><ArrowLeft/></IconButton>
      <div className="book-name"><strong title={item.title}>{item.title}</strong><small>{item.fileType.toUpperCase()}
        {pending ? " · Waiting to sync" : copy ? " · Offline copy" : section && " · " + section.title}{!initial && " · Read only"}</small></div>
      <IconButton aria-label={pdf ? "Zoom out" : "Decrease text size"} disabled={zoom <= 70} onClick={() => setZoom(zoom-10)}><Minus/></IconButton>
      <button className="book-scale" aria-label="Reset size" onClick={() => setZoom(100)}>{zoom}%</button>
      <IconButton aria-label={pdf ? "Zoom in" : "Increase text size"} disabled={zoom >= (pdf ? 300 : 200)} onClick={() => setZoom(zoom+10)}><Plus/></IconButton>
      {initial && <IconButton aria-label={marked ? "Remove bookmark" : "Add bookmark"} title={marked ? "Remove bookmark" : "Add bookmark"}
        aria-pressed={!!marked} onClick={() => mark(place,!marked)}><Bookmark fill={marked ? "currentColor" : "none"}/></IconButton>}
      {(initial || sections || copy) && <IconButton aria-label={initial ? "Bookmarks and contents" : "Contents"} title="Reading places" onClick={() => setList(true)}><List/></IconButton>}
    </div>
    {cacheError && <p role="status" className="book-warning">Offline copy unavailable. Check storage and reopen while connected.</p>}
    {notice && <p role="alert" className="book-warning">{notice}</p>}
    {offer && !pending && sync.status === "saved" && <div className="book-warning" role="status">
      Saved place kept. Offline stop at {describe(offer.place)}.
      <Button onClick={() => void choose(true)}>Resume from offline device</Button>
      <Button variant="ghost" onClick={() => void choose(false)}>Keep saved place</Button>
    </div>}
    {sync.status === "failed" && <div className="book-warning" role="alert">Couldn’t save reading places.
      <Button onClick={() => void sync.flush()}>Retry</Button><Button variant="ghost" onClick={() => { sync.discard(); back(); }}>Leave without saving</Button></div>}
    {sync.status === "conflict" && sync.places?.last && <div className="book-warning" role="alert">
      Another device saved {describe(sync.places.last)}.
      <Button onClick={() => { if (sync.places?.last) go(sync.places.last,false); sync.resolve(null,total); }}>Use saved place</Button>
      <Button variant="ghost" onClick={() => sync.resolve(place,total)}>Keep my place</Button>
    </div>}
    {failed && <p className="book-warning" role="alert">This page couldn’t be displayed.</p>}
    <div className="book-scroll" tabIndex={0} role="region" aria-label={item.title} ref={scroll}
      onWheel={intent} onTouchStart={intent} onPointerDown={intent} onScroll={track}>
      <article ref={sheet} className={pdf ? "book-page" : "book-prose"} style={{fontSize: zoom * .19 + "px"}}>
        {section && <Prose blocks={section.blocks}/>}
      </article>
    </div>
    <form className="book-nav" onSubmit={event => {
      event.preventDefault();
      const input = event.currentTarget.querySelector("input");
      if (input) { go(start(input.valueAsNumber)); input.blur(); }
    }}>
      {pdf && <Button type="button" variant="ghost" className="book-ocr" aria-label="Page text" title="Page text (local OCR)"
        onClick={()=>setOcr({position})}><ScanText/><span>Page text</span></Button>}
      <IconButton type="button" aria-label={"Previous " + unit} disabled={position === 1} onClick={() => go(start(position-1))}><ChevronLeft/></IconButton>
      <label>{pdf ? "Page" : "Section"} <input key={position} type="number" aria-label={"Go to " + unit} min={1} max={total} required
        defaultValue={position} onFocus={event => event.currentTarget.select()} onBlur={event => { event.currentTarget.value = String(position); }}/> of {total}</label>
      <IconButton type="button" aria-label={"Next " + unit} disabled={position === total} onClick={() => go(start(position+1))}><ChevronRight/></IconButton>
      <span style={{width: (100*position/total) + "%"}}/>
    </form>
    {annotate && !ocr && <BookAnnotations item={{...item,annotation}} sheet={sheet} place={place} labels={!!label} jump={body=>{
      if (pdf && body.ocr) {
        setOcr({...body.place,start:body.start,quote:body.quote,annotation:body.id===annotation ? annotation : undefined});
        setAnnotation(undefined);
      }
      else go(body.place,false);
    }}/>}
    {pdf && ocr && <OcrReader item={{...item,annotation:ocr.annotation}} input={pdf} target={ocr}
      onTurn={n=>change(start(n),true)}
      access={{read:!!readOcr, save:!!saveOcr, annotate:!!annotate, labels:!!label}}
      close={(page,native)=>{
        setOcr(undefined);
        if (native || page!==position) go(native ?? start(page),false);
      }}/>}
    {list && <Dialog open title="Reading places" onOpenChange={close} className="book-list">
      {copy && <div className="book-storage"><span>{pending ? "Waiting to sync" : "Available offline"}</span>
        <Button variant="ghost" onClick={() => void manage(item.id,"pin").catch(() => setNotice("Couldn’t change the pin."))}>
          {copy.pinned ? "Unpin" : "Pin offline"}</Button></div>}
      {sync.places?.furthest && <Button variant="ghost" onClick={() => { if (sync.places?.furthest) go(sync.places.furthest); }}>
        Furthest · {describe(sync.places.furthest)}</Button>}
      {sync.places && <><h3>Bookmarks</h3>
        {!sync.places.bookmarks.length && <p>Use the bookmark button to save a place.</p>}
        {sync.places.bookmarks.map(p => <div key={[p.position,p.block,p.offset].join("-")}>
          <Button variant="ghost" onClick={() => go(p)}>{describe(p)}</Button>
          <IconButton aria-label={"Delete bookmark at " + describe(p)} onClick={() => mark(p,false)}><Trash2/></IconButton>
        </div>)}</>}
      {sections && <><h3>Contents</h3>{sections.map((s,i) => <Button key={i} variant="ghost" onClick={() => go(start(i+1))}>{i+1}. {s.title}</Button>)}</>}
    </Dialog>}
  </div>;
}
