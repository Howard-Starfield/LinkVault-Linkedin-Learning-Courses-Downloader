import { LibraryTitle } from "../newspaper/EditionName";
import { lazy, Suspense, type TouchEvent, useCallback, useEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, BookOpen, Bookmark, ChevronLeft, ChevronRight, Clock3, Download, Eye, FolderOpen, GraduationCap, House, Library, Menu, Moon, Newspaper, NotebookPen, PlaySquare, Plus, RotateCw, Search, SlidersHorizontal, Sun, X } from "lucide-react";
import { Button, Dialog, IconButton, LibraryBrand } from "../primitives";
import { getLibraryItem, isTauriRuntime, type NewspaperLibraryItem } from "../newspaper/newspaper-api";
import { readNewspaperReaderPreferences, writeNewspaperReaderPreferences } from "../newspaper/newspaper-reader-preferences";
import { defaults, readCover, readHome, saveSections, sectionLabels, shelves, sources, type Home, type Item, type Section } from "./home-api";
import { isBook, type Book } from "./book-api";
import { discover, scanAtLaunch } from "./discovery-api";
import { SharedFiles, FilePreview } from "./SharedFiles";
import { LibrarySearch } from "./LibrarySearch";
import { OfflineEditions } from "./OfflineEditions";
import { offline, useOffline } from "./offline";
import { syncClips } from "./clipping-drafts";
import { syncAnnotations } from "./annotations";
import { syncBooks, waiting } from "./offline-books";
import { syncPending } from "./reading-sync";
import { PairingRequired, pcBrowser, requestedBookmark } from "./browser-session";
import { BrowserControl, PairDevice } from "./BrowserAccess";
import "./library.css";

const LibraryFolders = lazy(() => import("./LibraryFolders"));
const Collections = lazy(() => import("./Collections"));
const Notebook = lazy(() => import("./Notebook"));
const WebDownloads = lazy(() => import("./WebDownloads"));
const BookReader = lazy(() => import("./BookReader"));
const WebPlayer = lazy(() => import("./WebPlayer"));
const Reader = lazy(() => import("../newspaper/NewspaperReader").then(m => ({ default: m.NewspaperReader })));
const native = isTauriRuntime();
const shelfIcons = { newspapers: Newspaper, continue: Bookmark, recent: Clock3, videos: PlaySquare, courses: GraduationCap, collections: FolderOpen };
type ReaderItem = Pick<NewspaperLibraryItem, "jobId" | "editionName" | "publicationDate" | "lastPageId" | "lastPageIndex"> & { editionEn?: string; outputDir?: string; offlineItem?: Item; initialPageId?: string; ocrMatch?:string; annotation?:string };
type Props = {
  onOpen?: (item: Item) => void;
  onAdd?: (kind: Item["kind"]) => void;
  onClipping?: (id: string) => void;
};

function displayTitle(item: Item) {
  return item.titleZh ? item.titleZh + " · " + item.title : item.title;
}

function label(item: Item) {
  return item.kind === "newspaper" ? displayTitle(item) + " · " + item.issue : item.title;
}

function issueDate(issue: string | null, weekday = false) {
  const date = new Date(issue + "T12:00:00");
  return Number.isNaN(date.valueOf()) ? issue || "Undated" : date.toLocaleDateString("en-US", {
    weekday: weekday ? "long" : undefined, month: "short", day: "numeric", year: "numeric"
  });
}

function caption(item: Item, resume = false, dated = false) {
  if (item.kind === "newspaper") {
    const pages = resume ? "Page " + item.position : item.partial ? "Partial" : item.total + " pages";
    return dated ? pages : issueDate(item.issue) + " · " + pages;
  }
  if (isBook(item)) {
    const unit = item.fileType === "pdf" ? "Page" : "Section";
    return item.fileType.toUpperCase() + (item.position ? " · " + unit + " " + item.position + " of " + item.total : "");
  }
  const t = item.position;
  return t && resume ? sources[item.kind] + " · " + Math.floor(t / 60) + ":" + String(t % 60).padStart(2,"0") : sources[item.kind];
}

type Covers = Map<string, Promise<string>>;

// Only decode visible pages, once per edition across shelves.
function PageImage({ id, covers }: { id: string; covers: Covers }) {
  const ref = useRef<HTMLImageElement>(null);
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    if (!ref.current) return;
    let active = true;
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return;
      observer.disconnect();
      const pending = covers.get(id) ?? readCover(id);
      covers.set(id, pending);
      pending.then(src => { if (active) setUrl(src); }).catch(() => { covers.delete(id); });
    }, { rootMargin: "90px" });
    observer.observe(ref.current);
    return () => { active = false; observer.disconnect(); };
  }, [covers, id]);
  return <img ref={ref} src={url} alt="" loading="lazy"
    draggable={false} onError={e => { e.currentTarget.hidden = true; }}/>;
}

function Cover({ item, covers }: { item: Item; covers: Covers }) {
  const Mark = item.kind==="youtube" || item.fileType==="media" ? PlaySquare
    : item.kind==="linkedin" || item.kind==="coursera" ? GraduationCap : BookOpen;
  return <span className="library-book" data-kind={item.kind} data-format={item.fileType} aria-hidden="true">
    <span className="library-leaf"><BookOpen size={22}/></span>
    <span className="library-face">
      {item.kind === "newspaper" ? <span className="library-paper">
        <b lang="zh-Hant">世界日報</b><small>WORLD JOURNAL</small>
        <span><LibraryTitle item={item}/></span><time>{item.issue}</time>
      </span> : <span className="library-binding">
        <small>{item.fileType?.toUpperCase() ?? sources[item.kind]}</small>
        <b>{item.title}</b><Mark/>
      </span>}
      {item.kind === "newspaper" && <PageImage key={item.id} id={item.id} covers={covers}/>}
    </span>
    {item.resumed !== null && <span className="library-ribbon"/>}
  </span>;
}

function LayoutDialog({ sections, newspaperDays, close, saved }: {
  sections: Section[]; newspaperDays: number; close: () => void; saved: (next: Section[], days: number) => void;
}) {
  const [days, setDays] = useState(newspaperDays);
  const [order, setOrder] = useState([...sections, ...defaults.filter(s => !sections.includes(s))]);
  const [visible, setVisible] = useState(sections);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(false);
  function move(i: number, by: number) {
    const next = order.slice();
    [next[i], next[i+by]] = [next[i+by], next[i]];
    setOrder(next);
  }
  async function submit() {
    const next = order.filter(s => visible.includes(s));
    setSaving(true);
    try { await saveSections(next, days); saved(next, days); }
    catch { setError(true); setSaving(false); }
  }
  return <Dialog open title="Customize home" onOpenChange={saving ? () => {} : close}>
    {order.map((section, i) => <div key={section} className="library-order">
      <label><input type="checkbox" checked={visible.includes(section)} disabled={saving || (visible.length === 1 && visible[0] === section)}
        onChange={e => setVisible(e.target.checked ? [...visible, section] : visible.filter(s => s !== section))}/>{sectionLabels[section]}</label>
      <IconButton aria-label={"Move " + sectionLabels[section] + " up"} disabled={saving || i === 0} onClick={() => move(i, -1)}><ArrowUp/></IconButton>
      <IconButton aria-label={"Move " + sectionLabels[section] + " down"} disabled={saving || i === order.length - 1} onClick={() => move(i, 1)}><ArrowDown/></IconButton>
    </div>)}
    <label className="library-days">Newspaper view
      <select disabled={saving || !visible.includes("newspapers")} value={days} onChange={e => setDays(Number(e.target.value))}>
        <option value={3}>Latest 3 days</option>
        <option value={2}>Latest 2 days</option>
        <option value={1}>Latest day</option>
        <option value={0}>Compact row</option>
      </select>
    </label>
    {error && <p role="alert">Couldn’t save this layout. Check the connection and retry.</p>}
    <div className="library-actions"><Button disabled={saving} variant="ghost" onClick={() => { setOrder(defaults); setVisible(defaults); setDays(3); }}>Restore defaults</Button>
      <Button disabled={saving} onClick={() => void submit()}>{saving ? "Saving…" : "Save layout"}</Button></div>
  </Dialog>;
}

type ShelfProps = {
  section: Section; items: Item[]; covers: Covers;
  expanded: boolean; standalone: boolean; browse: (section: Section | null) => void;
  open: (item: Item, button: HTMLElement) => void; preview: (item: Item, button: HTMLElement) => void;
};

function Shelf({ newspaperDays, ...props }: ShelfProps & { newspaperDays: number }) {
  const { section, items, expanded, browse } = props;
  const title = sectionLabels[section];
  const heading = <h2>{expanded ? title :
    <button className="library-browse" aria-label={"View " + title + " shelf"} onClick={() => browse(section)}>{title}<ChevronRight/></button>}</h2>;
  const papers = section === "newspapers" && !expanded;
  const dates = papers ? [...new Set(items.map(item => item.issue))].slice(0, newspaperDays) : [];
  return <section className="library-shelf" data-shelf={section} data-expanded={expanded} aria-label={title}>
    {dates.length ? <>
      {heading}
      {dates.map((issue, index) => <ShelfRow key={issue} {...props} items={items.filter(item => item.issue === issue)}
        day={issueDate(issue, true)} latest={index === 0 && !!issue}/>)}
    </> : <ShelfRow {...props} items={papers ? items.slice(0, 12) : items} heading={heading}/>}
  </section>;
}

function useRail(count: number, expanded = false, collapsed = false) {
  const rail = useRef<HTMLDivElement>(null);
  const [bounds, setBounds] = useState({ left: false, right: false });
  useEffect(() => {
    const el = rail.current;
    if (!el) return;
    const measure = () => {
      const left = el.scrollLeft > 1;
      const right = el.scrollLeft + el.clientWidth + 1 < el.scrollWidth;
      setBounds(prev => prev.left === left && prev.right === right ? prev : { left, right });
    };
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    el.addEventListener("scroll", measure);
    measure();
    return () => { observer.disconnect(); el.removeEventListener("scroll", measure); };
  }, [count, expanded, collapsed]);
  return { rail, bounds };
}

function MobileTabs({ count, children }: { count: number; children: React.ReactNode }) {
  const { rail, bounds } = useRail(count);
  return <nav className="library-tabs" aria-label="Library shelves">
    <div ref={rail} data-left={bounds.left} data-right={bounds.right}>{children}</div>
  </nav>;
}

function ShelfRow({ section, items, covers, open, preview, expanded, standalone, browse, heading, day, latest }: ShelfProps & {
  heading?: React.ReactNode; day?: string; latest?: boolean;
}) {
  const [collapsed, setCollapsed] = useState(false);
  const { rail, bounds } = useRail(items.length, expanded, collapsed);
  const title = day ?? sectionLabels[section];
  function scroll(by: number) {
    const el = rail.current;
    if (el) el.scrollBy({ left: by * el.clientWidth * 0.88 });
  }
  return <div className={day ? "library-day" : undefined}>
    {!standalone && <div className="library-heading">
      {day ? <h3><button aria-expanded={!collapsed} onClick={() => setCollapsed(!collapsed)}>
        {day}{latest && <span className="library-new">NEW</span>}<ChevronRight size={15}/>
      </button></h3> : heading}
      {expanded ? <Button variant="ghost" onClick={() => browse(null)}><ChevronLeft/>All shelves</Button> :
        !collapsed && (bounds.left || bounds.right) && <div className="library-arrows">
        <IconButton aria-label={"Previous " + title} disabled={!bounds.left} onClick={() => scroll(-1)}><ChevronLeft/></IconButton>
        <IconButton aria-label={"More " + title} disabled={!bounds.right} onClick={() => scroll(1)}><ChevronRight/></IconButton>
      </div>}
    </div>}
    {!items.length && section === "collections" && <Button variant="ghost" onClick={() => browse(section)}><FolderOpen/>Browse all items and tags</Button>}
    {!collapsed && <div ref={rail} className="library-rail">
      {items.map(item => <article key={item.kind + item.id} className="library-volume">
        <button type="button" className="library-open" data-volume={JSON.stringify([section, item.kind, item.id])} aria-label={"Open " + label(item)} onClick={event => open(item, event.currentTarget)}>
          <Cover item={item} covers={covers}/>
          <span className="library-caption">
            {item.kind === "newspaper" ? <LibraryTitle item={item}/> : <strong title={item.title}>{item.title}</strong>}
            <small>{caption(item, section === "continue", !!day)}</small>
            {section === "continue" && !!item.position && !!item.total &&
              <progress aria-label="Progress" max={item.total} value={item.position}/>}
          </span>
        </button>
        {section !== "continue" && <button className="library-preview" type="button" aria-label={"Preview " + label(item)}
          onClick={event => preview(item, event.currentTarget)}><Eye size={16}/></button>}
      </article>)}
    </div>}
  </div>;
}

export default function LibraryHome({ onOpen, onAdd, onClipping }: Props) {
  const [home, setHome] = useState<Home | null>(null);
  const [revision, setRevision] = useState(0);
  const [pairing, setPairing] = useState(false);
  const [failed, setFailed] = useState(false);
  const [search, setSearch] = useState("");
  const [submitted, setSubmitted] = useState<{local:boolean; run:number}>();
  const [editingDraft,setEditingDraft]=useState("");
  function changeSearch(value: string) {
    setSubmitted(undefined);
    setSearch(value);
  }
  const [organize, setOrganize] = useState<Item | null>(null);
  const [compact, setCompact] = useState(() => !onOpen && window.matchMedia("(max-width: 1023px)").matches);
  useEffect(() => {
    if (onOpen) return;
    const screen = window.matchMedia("(max-width: 1023px)");
    const update = () => setCompact(screen.matches);
    update();
    screen.addEventListener("change", update);
    return () => screen.removeEventListener("change", update);
  }, [onOpen]);
  const drawer = useRef<HTMLDialogElement>(null);
  const swipe = useRef<{ x: number; y: number } | null>(null);
  function startSwipe(event: TouchEvent) {
    swipe.current = null;
    if (!compact || event.touches.length !== 1 || !(event.target instanceof Element)) return;
    if (!event.currentTarget.contains(event.target)) return;
    const modal = event.target.closest("dialog, [role=dialog], [role=alertdialog]");
    if (modal && modal !== drawer.current) return;
    if (event.target.closest(".library-tabs, input, textarea, select, [contenteditable], video")) return;
    const touch = event.touches[0];
    swipe.current = { x: touch.clientX, y: touch.clientY };
  }
  function finishSwipe(event: TouchEvent) {
    const start = swipe.current;
    swipe.current = null;
    if (!start || event.touches.length || !event.changedTouches.length) return;
    const dx = event.changedTouches[0].clientX - start.x;
    const dy = event.changedTouches[0].clientY - start.y;
    if (Math.abs(dx) < 60 || Math.abs(dx) < Math.abs(dy) * 2) return;
    if (dx > 0) drawer.current?.showModal();
    else drawer.current?.close();
  }
  const swipeHandlers = compact ? {
    onTouchStart: startSwipe, onTouchEnd: finishSwipe, onTouchCancel: () => { swipe.current = null; }
  } : {};
  const [shelf, setShelf] = useState<Section | null>(null);
  const [notebook, setNotebook] = useState(!!requestedBookmark);
  const initial = useRef(requestedBookmark);
  const [preview, setPreview] = useState<Item | null>(null);
  const [folders, setFolders] = useState(false);
  const [documentItem, setDocument] = useState<Item | null>(null);
  const closeDocument = useCallback(() => setDocument(null), []);
  const closeFolders = useCallback(() => {
    setFolders(false);
    if (native) { setRevision(n => n + 1); setSubmitted(undefined); }
  }, []);
  const [editing, setEditing] = useState(false);
  const [adding, setAdding] = useState(false);
  const [downloads, setDownloads] = useState<"quick" | "list" | null>(null);
  const closeDownloads = useCallback(() => {setDownloads(null); setRevision(n => n+1);}, []);
  const [book, setBook] = useState<Book | null>(null);
  const [playing, setPlaying] = useState<Item | null>(null);
  const [reader, setReader] = useState<ReaderItem | null>(null);
  const [preferences, setPreferences] = useState(readNewspaperReaderPreferences);
  const [openError, setOpenError] = useState("");
  const [dark, setDark] = useState(() => {
    try {
      const theme = localStorage.getItem("library.theme");
      if (theme) return theme === "dark";
    } catch { /* Private browsing can disable storage. */ }
    return window.matchMedia("(prefers-color-scheme: dark)").matches;
  });
  useEffect(() => {
    if (!native) return;
    let current = true;
    void scanAtLaunch().then(() => {
      if (current) setRevision(n => n + 1);
    }).catch((reason: unknown) => {
      if (current) setOpenError(typeof reason === "string" ? reason : "Couldn’t scan library folders.");
    });
    return () => { current = false; };
  }, []);
  const lastFocus = useRef<HTMLElement | null>(null);
  const scrollTop = useRef(0);
  const content = useRef<HTMLDivElement>(null);
  const closeLayout = useCallback(() => setEditing(false), []);
  const closePreview = useCallback(() => setPreview(null), []);
  const closeAdd = useCallback(() => setAdding(false), []);
  const [covers, setCovers] = useState<Covers>(() => new Map());
  const sections = home?.sections ?? defaults;
  const local = useOffline();
  const bookPending = [...(local?.annotationDrafts?.values() ?? [])].some(d => !d.error) || [...(local?.books?.values() ?? [])].some(waiting);
  const pending = local && (bookPending || [...local.reading.values()].some(r => r.pending) ||
    (local.grant.createClippings && [...(local.drafts?.values() ?? [])].some(d => d.queued && !d.error)));

  useEffect(() => {
    if (!local) return;
    const reconnect = () => {
      if (!offline()) { location.reload(); return; }
      if (bookPending || local.grant.books && home?.disconnected) { setRevision(n => n + 1); return; }
      void Promise.all([syncPending(), syncClips()]).then(results => {
        const changed = results.some(Boolean);
        if ((changed || home?.disconnected) && !reader) setRevision(n => n + 1);
      });
    };
    const expire = window.setInterval(() => {
      if (!offline() || (navigator.onLine && (pending || home?.disconnected))) reconnect();
    }, 15000);
    const refresh = () => setRevision(n => n + 1);
    window.addEventListener("online", refresh);
    window.addEventListener("offline", refresh);
    window.addEventListener("focus", reconnect);
    return () => {
      window.clearInterval(expire);
      window.removeEventListener("online", refresh);
      window.removeEventListener("offline", refresh);
      window.removeEventListener("focus", reconnect);
    };
  }, [local, pending, bookPending, reader, home?.disconnected]);

  useEffect(() => {
    const controller = new AbortController();
    setFailed(false);
    readHome(controller.signal).then(next => {
      if (controller.signal.aborted) return;
      if (next.permissions && !next.permissions.newspapers) {
        setReader(null);
        setPreview(item => item?.kind === "newspaper" ? null : item);
        setCovers(new Map());
      }
      if (next.permissions && (!next.permissions.files || !next.permissions.books)) setBook(null);
      if (!next.disconnected) setPairing(false);
      setHome(next);
      if (!next.disconnected) void Promise.all([syncPending(), syncClips(), syncBooks(), syncAnnotations()]).then(results => {
        const changed = results.some(Boolean);
        if (changed && !controller.signal.aborted) setRevision(n => n + 1);
      });
    }).catch((error: unknown) => {
      if (controller.signal.aborted) return;
      if (error instanceof PairingRequired) {
        setHome(null);
        setCovers(new Map());
        setPairing(true);
      } else setFailed(true);
    });
    return () => controller.abort();
  }, [revision]);

  useEffect(() => {
    if (folders || documentItem || downloads || book || playing || reader || editing || preview || adding || pairing) return;
    const refresh = () => setRevision(n => n + 1);
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [folders, documentItem, downloads, book, playing, reader, editing, preview, adding, pairing]);

  useEffect(() => {
    if (!onOpen) document.documentElement.dataset.theme = dark ? "dark" : "light";
  }, [dark, onOpen]);

  function showPreview(item: Item, button: HTMLElement) {
    lastFocus.current = button;
    setPreview(item);
  }

  function canPlay(item: Item) {
    return !onOpen && (item.kind !== "file" || item.fileType === "media") && item.kind !== "clipping" && item.kind !== "newspaper" && (home?.permissions?.playback ?? true);
  }

  function back() {
    setBook(null);
    setPlaying(null);
    setReader(null);
    setRevision(n => n + 1);
    requestAnimationFrame(() => {
      if (content.current) content.current.scrollTop = scrollTop.current;
      if (document.activeElement !== document.body) return;
      // Crossing the phone breakpoint can replace the rail with a grid while reading.
      const previous = lastFocus.current;
      const key = previous?.dataset.volume;
      const target = previous?.isConnected || !key ? previous :
        content.current?.querySelector<HTMLElement>(`[data-volume="${CSS.escape(key)}"]`);
      target?.focus({ preventScroll: true });
    });
  }

  async function open(item: Item, button?: HTMLElement) {
    if (item.draft) { setEditingDraft(item.draft); return; }
    if (item.kind === "file") {
      setPreview(null);
      setOpenError("");
      if (isBook(item) && (home?.permissions?.books ?? true)) {
        if (button) lastFocus.current = button;
        scrollTop.current = content.current?.scrollTop ?? 0;
        const [prefix,source,annotation] = item.id.split(".");
        setBook(prefix === "booknote" && source && annotation ? {
          id:source,title:item.target ?? item.title,fileType:item.fileType,annotation
        } : item);
        return;
      }
      if (native) {
        try { await discover({ action: "locate", item: item.id }); }
        catch { setOpenError("File unavailable. Scan the folder again in Library folders."); }
        return;
      }
      if ((item.fileType === "pdf" || item.fileType === "text" || item.fileType === "image") && (home?.permissions?.searchContent ?? true)) {
        setDocument(item);
        return;
      }
    }
    if (item.kind !== "newspaper" && !canPlay(item)) {
      if (onOpen) { setPreview(null); onOpen(item); }
      else setPreview(item);
      return;
    }
    setOpenError("");
    setPreview(null);
    if (button) lastFocus.current = button;
    scrollTop.current = content.current?.scrollTop ?? 0;
    if (canPlay(item)) { setPlaying(item); return; }
    try {
      const note=/^booknote\.paper-([\w-]+)\.([\w-]+)$/.exec(item.id);
      const parent=note ? {...item,id:note[1],title:item.target ?? item.title,target:null} : item;
      const edition = native ? await getLibraryItem(parent.id) : {
        offlineItem: parent, jobId: parent.id, editionName: parent.title, publicationDate: parent.issue ?? "",
        lastPageIndex: item.position ? item.position - 1 : null
      };
      setReader({ ...edition, editionName: parent.titleZh || edition.editionName, editionEn: parent.title,
        initialPageId: parent.target?.replace(/^ocr:/,""), ocrMatch:item.ocrMatch, annotation:item.annotation ?? note?.[2] });
    } catch { setOpenError("Couldn’t open this edition. Check its download folder and try again."); }
  }
  if (pairing) return <PairDevice/>;
  if (native && folders) return <Suspense fallback={<p role="status">Opening library folders…</p>}>
    <LibraryFolders close={closeFolders}/>
  </Suspense>;
  const canManage = !onOpen && !!home && (home.permissions?.downloads ?? true);
  const allowLayout = home?.permissions?.layout ?? true;
  const groups = shelves(home?.items ?? []);
  const query = search.trim().toLocaleLowerCase();
  const found = home?.items.filter(item => (label(item) + " " + sources[item.kind]).toLocaleLowerCase().includes(query)) ?? [];
  const canBrowse = !!home && !home.disconnected && (home.permissions?.collections ?? true);
  const canEdit = canBrowse && (home?.permissions?.manageCollections ?? true);
  const shown = sections.filter(key => groups[key].length || (key === "collections" && canBrowse && home?.items.length));
  const landing = compact ? (shown.includes("newspapers") ? "newspapers" : shown[0]) : null;
  const selected = shelf && (shown.includes(shelf) || (shelf === "collections" && canBrowse)) ? shelf : landing;
  const organizing = selected === "collections" && canBrowse && !notebook;
  const disconnected=!!home?.disconnected;
  const includeText = home?.permissions?.searchContent ?? true;
  const canSearch = !!home && (!disconnected || includeText && !!local?.grant.searchContent) && !organizing && !notebook && !!query;
  // A reconnect must never silently submit a device-only query to the PC.
  const submit=()=>setSubmitted(last=>({local:disconnected,run:(last?.run ?? 0)+1}));
  function refresh() {
    setRevision(n=>n+1);
    if (submitted?.local===disconnected) submit();
  }
  function browse(section: Section | null, notes=false) {
    drawer.current?.close();
    changeSearch("");
    initial.current=undefined;
    setNotebook(notes);
    setOrganize(null);
    setShelf(section);
    if (content.current) content.current.scrollTop = 0;
    requestAnimationFrame(() => {
      content.current?.querySelector("h1")?.focus({ preventScroll: true });
      content.current?.querySelector(".library-tabs [aria-current]")?.scrollIntoView({block:"nearest", inline:"nearest"});
    });
  }
  function switchTheme() {
    setDark(!dark);
    try { localStorage.setItem("library.theme", dark ? "light" : "dark"); } catch { /* Session only. */ }
  }
  const tools = <div className="library-tools">
    <div className="library-search-bar">
      <label><Search size={16}/><input aria-label={notebook ? "Search notebook" : organizing ? "Search collections" : "Search home"} type="search" placeholder={organizing ? "Search items or tags" : notebook ? "Search notebook" : "Search library"} value={search}
        enterKeyHint="search" onChange={event => changeSearch(event.target.value)} disabled={!home}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Enter" && canSearch) submit();
          if (event.key === "Escape") changeSearch("");
        }}/></label>
      <IconButton aria-label="Refresh library" title="Refresh library" onClick={() => { setCovers(new Map()); refresh(); }}><RotateCw/></IconButton>
      {allowLayout && !notebook && <IconButton aria-label="Customize home" title="Customize home" disabled={!home} onClick={() => setEditing(true)}><SlidersHorizontal/></IconButton>}
    </div>
    {!onOpen && <IconButton aria-label="Switch theme" onClick={switchTheme}>{dark ? <Sun/> : <Moon/>}</IconButton>}
    {canManage && <>
      <IconButton aria-label="Downloads" title="Downloads" onClick={() => setDownloads("list")}><Download/></IconButton>
      <Button className="library-add" title={pcBrowser ? "Quick Add" : "Send to PC"} onClick={() => setDownloads("quick")}><Plus/><span>{pcBrowser ? "Quick Add" : "Send to PC"}</span></Button>
    </>}
    {native && <IconButton aria-label="Library folders" title="Library folders and Review Inbox" onClick={() => setFolders(true)}><FolderOpen/></IconButton>}
    {native && <BrowserControl/>}
    {onAdd && <Button className="library-add" onClick={() => setAdding(true)}><Plus/>Add</Button>}
  </div>;

  function shelfButtons(tabs: boolean) {
    const navigation: Section[] = tabs
      ? ["newspapers", "continue", "collections", "courses", "videos", "recent"]
      : ["continue", "collections", "newspapers", "courses", "videos", "recent"];
    return <>
      {!failed && navigation.filter(section => shown.includes(section)).map(section => {
        const Icon = shelfIcons[section];
        return <button key={section} aria-current={!notebook && selected === section && (!query || organizing) ? "page" : undefined}
          onClick={() => browse(section)}>{!tabs && <Icon/>}{sectionLabels[section]}
          {!tabs && (section !== "collections" || !canBrowse) && <span>{groups[section].length}</span>}</button>;
      })}
      {home && !failed && <button aria-current={notebook ? "page" : undefined} onClick={() => browse(null,true)}>
        {!tabs && <NotebookPen/>}Notebook</button>}
    </>;
  }
  const showNavigation = !onOpen && !reader && !book && !playing;
  const sidebar = <nav className="library-nav" aria-label="Library shelves">
    <div className="library-brand"><LibraryBrand/>
      {compact && <IconButton aria-label="Close library menu" onClick={()=>drawer.current?.close()}><X/></IconButton>}
    </div>
    {!compact && <button aria-current={!selected && !query && !notebook ? "page" : undefined} onClick={() => browse(null)}><House/>Home</button>}
    {shelfButtons(false)}
  </nav>;

  return <>
    {showNavigation && (compact ? <dialog ref={drawer} className="library-drawer" aria-label="Library menu"
      onClick={event => { if (event.target === event.currentTarget) event.currentTarget.close(); }}
      {...swipeHandlers}>{sidebar}</dialog> : sidebar)}
    <div hidden={!!reader || !!book || !!playing} className="library-home" ref={content} aria-label="Library home" {...swipeHandlers}>
      <header>
        <h1 tabIndex={-1}>{notebook ? <>
          <IconButton aria-label="Back to Home" title="Back to Home" onClick={()=>browse(null)}><ChevronLeft/></IconButton>
          Notebook
        </> : <>
          {compact && <IconButton className="library-menu" aria-label="Open library menu" aria-haspopup="dialog"
            onClick={() => drawer.current?.showModal()}><Menu/></IconButton>}
          {!onOpen && <span className="library-brand"><LibraryBrand/></span>}
          <span className="library-title">{organizing ? "Collections" : "Home"}</span>
        </>}</h1>
        {tools}
      </header>
      {compact && showNavigation && home && !failed && <MobileTabs count={shown.length}>{shelfButtons(true)}</MobileTabs>}
      {home && !failed && local && <OfflineEditions disconnected={disconnected} open={open} editing={editingDraft} setEditing={setEditingDraft}
        refresh={refresh}/>}
      {onOpen && home && !failed && !notebook && <Button variant="ghost" className="notebook-jump" onClick={()=>browse(null,true)}><NotebookPen/>Notebook</Button>}
      {!native && !home?.disconnected && !failed && !organizing && !notebook && !query && home?.items.some(item => item.kind === "file") &&
        <Button variant="ghost" onClick={() => setFolders(true)}><FolderOpen/>Shared files</Button>}
      {canBrowse && !failed && !organizing && !notebook && !shown.includes("collections") &&
        <Button variant="ghost" onClick={()=>browse("collections")}><FolderOpen/>Open collections</Button>}
      {failed && <div className="library-message" role="alert"><Library size={38}/>
        <h2>{onOpen ? "Library unavailable" : "Waiting for your library"}</h2>
        <p>{onOpen ? "Couldn’t read the local library. Your downloads are still available from the sidebar." :
          location.protocol === "https:" ? "Check that this device is on your home network and that sharing is on in LinkedVault." :
          "In the desktop app, go to Home, choose Browser access and select Open in browser."}</p>
        <Button onClick={() => setRevision(n => n + 1)}>Try again</Button></div>}
      {openError && <p role="alert" className="library-error">{openError}<IconButton aria-label="Dismiss" onClick={() => setOpenError("")}><X/></IconButton></p>}
      {!home && !failed && <p role="status">Opening library…</p>}
      {home && !failed && (notebook ?
        <Suspense fallback={<p role="status">Opening Notebook…</p>}>
          <Notebook key={JSON.stringify(home.permissions)+disconnected} query={search.trim()} local={disconnected}
            initial={initial.current} open={open} revision={revision} cover={item=><Cover item={item} covers={covers}/>}/>
        </Suspense> : organizing ?
        <Suspense fallback={<p role="status">Opening collections…</p>}>
          <Collections query={query} editable={canEdit} open={open} initial={organize} revision={revision}
            close={() => browse(null)} cover={item => <Cover item={item} covers={covers}/>}/>
        </Suspense> : canSearch && submitted?.local===disconnected ?
        <LibrarySearch key={submitted.run + JSON.stringify(home.permissions)} query={search.trim()} open={open} local={disconnected}
          close={() => setSubmitted(undefined)} cover={item => <Cover item={item} covers={covers}/>}/>
        : query ? <>
        {canSearch && <div className="library-search-action">
          <Button onClick={submit}><Search size={16}/>{disconnected ? "Search this device" : includeText ? "Search all downloads" : "Search all titles"}</Button>
          <span>{disconnected ? 'Search saved books, page text, notes and clips. Use quotes for a phrase.' :
            includeText ? 'Includes captions, notes and course materials. Use quotes for a phrase.' : "Search across your allowed shelves."}</span>
        </div>}
        <section className="library-results">
        <h2>Home matches</h2>
        {!found.length && <p>No matches on Home.</p>}
        {found.map(item => <button key={item.kind + item.id} onClick={event => void open(item, event.currentTarget)}>
          <Cover item={item} covers={covers}/><span><LibraryTitle item={item}/><small>{caption(item)}</small></span>
        </button>)}
      </section></> : shown.length ? (selected ? [selected] : shown).map(section =>
        <Shelf key={section} section={section} items={groups[section]} covers={covers} open={open} preview={showPreview}
          newspaperDays={home.newspaperDays ?? 3} expanded={selected === section} standalone={compact} browse={browse}/>
      ) : <div className="library-message">
        <div className="library-stack" aria-hidden="true"><i/><i/><i lang="zh-Hant">世界日報</i></div>
        <h2>{home.items.length ? "No items on these shelves" : "Your library starts here"}</h2>
        <p>{home.permissions ? "Ask the library owner to check your device permissions and visible shelves." : "Downloaded newspapers, videos and courses appear here."}</p>
        {home.items.length && allowLayout ? <Button onClick={() => setEditing(true)}>Customize home</Button>
          : onAdd && <Button onClick={() => onAdd("newspaper")}><Plus/>Download a newspaper</Button>}
      </div>)}
    </div>
    {editing && allowLayout && home && <LayoutDialog sections={sections} newspaperDays={home.newspaperDays ?? 3} close={closeLayout}
      saved={(next, newspaperDays) => { setHome(current => current && { ...current, sections: next, newspaperDays }); closeLayout(); }}/>}
    {!native && folders && <SharedFiles close={closeFolders} open={item => void open(item)}/>}
    {documentItem && <FilePreview item={documentItem} close={closeDocument}/>}
    {adding && onAdd && <Dialog open title="Add to library" onOpenChange={closeAdd}>
      {native && <button className="library-source" onClick={() => { closeAdd(); setFolders(true); }}>Library folders<ChevronRight size={16}/></button>}
      {(["newspaper", "youtube", "linkedin", "coursera"] as const).map(kind =>
        <button className="library-source" key={kind} onClick={() => { closeAdd(); onAdd(kind); }}>{sources[kind]}<ChevronRight size={16}/></button>)}
    </Dialog>}
    {preview && <Dialog open title={displayTitle(preview)} titleContent={<LibraryTitle item={preview}/>} onOpenChange={closePreview} className="library-look">
      <Cover item={preview} covers={covers}/>
      <p>{caption(preview, preview.resumed !== null)}</p>
      {canEdit && !organizing && <Button variant="ghost" onClick={() => {
        browse("collections"); setOrganize(preview); closePreview();
      }}><FolderOpen/>Organize</Button>}
      {(preview.kind === "newspaper" || onOpen || canPlay(preview) || (isBook(preview) && (home?.permissions?.books ?? true)) ||
        (preview.kind === "file" && (preview.fileType === "pdf" || preview.fileType === "text" || preview.fileType === "image") && includeText)) ? <Button onClick={() => void open(preview)}>
        {preview.kind === "newspaper" ? <BookOpen/> : <FolderOpen/>}
        {isBook(preview) && (home?.permissions?.books ?? true) ? "Read" : preview.kind === "newspaper" && preview.position ? "Resume on page " + preview.position : preview.kind === "file" && native ? "Show in folder" : "Open"}</Button> : <p>Available in the desktop app.</p>}
    </Dialog>}
    {downloads && canManage && <Suspense fallback={<p role="status">Opening downloads…</p>}>
      <WebDownloads quick={downloads === "quick"} onClose={closeDownloads}/>
    </Suspense>}
    {book && <Suspense fallback={<p role="status">Opening book…</p>}>
      <BookReader key={book.id + String(home?.permissions?.progress)} item={book} sync={home?.permissions?.progress ?? true} back={back}
        annotate={home?.permissions?.annotations ?? true}
        readOcr={home?.permissions?.searchContent ?? true} saveOcr={home?.permissions?.saveOcr ?? true}
        label={home?.disconnected ? !!local?.grant.labelBooks : canEdit}/>
    </Suspense>}
    {playing && <Suspense fallback={<p role="status">Opening player…</p>}>
      <WebPlayer item={playing} sync={home?.permissions?.progress ?? true} canBookmark={home?.permissions?.mediaNotes ?? true} back={back}/>
    </Suspense>}
    {reader && <Suspense fallback={<p role="status">Opening edition…</p>}>
      <Reader item={reader} offlineItem={reader.offlineItem} syncProgress={home?.permissions?.progress} {...preferences} clippingCapability={onClipping ? { enabled: true, onCreated: onClipping } :
          pcBrowser || (home?.permissions?.newspapers && home.permissions.createClippings) ? { enabled: true, web: true } : undefined}
        textAccess={{read:home?.permissions?.searchContent ?? true,save:home?.permissions?.saveOcr ?? true,
          annotate:home?.permissions?.paperNotes ?? true,labels:home?.disconnected ? !!local?.grant.labelBooks : canEdit}}
        onPageToneChange={pageTone => {
          const next = { ...preferences, pageTone };
          setPreferences(next);
          writeNewspaperReaderPreferences(next);
        }}
        onClose={back}
      />
    </Suspense>}
  </>;
}
