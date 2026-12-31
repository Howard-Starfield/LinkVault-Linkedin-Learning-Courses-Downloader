import { lazy, Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { ArrowLeft, BookOpen, Check, FileText, FolderOpen, FolderPlus, RefreshCw, Settings2 } from "lucide-react";
import { Button, Dialog } from "../primitives";
import { discover, scanAtLaunch, type Action, type Catalog, type Copy, type Folder, type Options } from "./discovery-api";
import { isBookType, type Book } from "./book-api";
import "./folders.css";

const BookReader = lazy(() => import("./BookReader"));

const tabs = ["Folders", "Review Inbox", "Files", "Copies", "Missing", "Ignored"] as const;
type Tab = typeof tabs[number];
type Run = (change: Action) => Promise<void>;
const size = (n: number) => n < 1024 ? n + " B" : n < 1048576 ? Math.ceil(n / 1024) + " KB" : (n / 1048576).toFixed(1) + " MB";

function Configure({ folder, close, run, busy, error }: {
  folder: Folder | null; close: () => void; run: Run; busy: boolean; error: string;
}) {
  const [recursive, setRecursive] = useState(folder?.recursive ?? true);
  const [automatic, setAutomatic] = useState(folder?.automatic ?? false);
  const [startup, setStartup] = useState(folder?.startup ?? false);
  const [shared, setShared] = useState(folder?.shared ?? false);
  const [remove, setRemove] = useState(false);
  const options: Options = { recursive, automatic, startup };
  return <Dialog open title={folder ? "Folder settings" : "Add a folder"} className="folder-config" onOpenChange={close}>
    {folder && <p>{folder.path}</p>}
    {remove && folder ? <>
      <p>Remove this folder and its review decisions from LinkedVault? All original files stay on disk.</p>
      <div className="folder-actions"><Button disabled={busy} onClick={() => setRemove(false)}>Cancel</Button>
        <Button variant="danger" disabled={busy} onClick={() => void run({ action: "remove", id: folder.id })}>Confirm removal</Button></div>
    </> : <>
      <label><input type="checkbox" checked={recursive} onChange={e => setRecursive(e.target.checked)}/>Include subfolders</label>
      <label><input type="checkbox" checked={startup} onChange={e => setStartup(e.target.checked)}/>Scan when LinkedVault starts</label>
      <label><input type="checkbox" checked={automatic} onChange={e => setAutomatic(e.target.checked)}/>Automatically add recognized files</label>
      <p>{automatic ? "Unclear names and possible versions go to the Review Inbox." : "Review each new file before it appears in your library."}</p>
      {folder && <label><input type="checkbox" checked={shared} onChange={e => setShared(e.target.checked)}/>Show this folder on the web</label>}
      <p>{shared ? "This PC and authorized devices can see accepted files, including future additions." :
        "Desktop only. Files stay in their original location."}</p>
      {folder && <p>Changes to discovery apply on the next scan. Turning off subfolders hides their files immediately.</p>}
      <div className="folder-actions">
        {folder && <Button variant="ghost" disabled={busy} onClick={() => setRemove(true)}>Remove folder</Button>}
        <Button variant="primary" disabled={busy} onClick={() => void run(folder
          ? { action: "configure", id: folder.id, shared, ...options } : { action: "add", ...options })}>
          {busy ? "Working…" : folder ? "Save settings" : "Choose folder and scan"}
        </Button>
      </div>
    </>}
    {error && <p role="alert">{error}</p>}
  </Dialog>;
}

export default function LibraryFolders({ close }: { close: () => void }) {
  const [reading, setReading] = useState<Book | null>(null);
  const [tab, setTab] = useState<Tab>("Folders");
  const [editing, setEditing] = useState<Folder | null>();
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(50);
  const [data, setData] = useState<Catalog>({ folders: [], files: [] });
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState("");
  const run = useCallback(async (change: Action) => {
    setBusy(true);
    setError("");
    try {
      const next = await discover(change);
      setData(next);
      setEditing(undefined);
    } catch (e) {
      setError(typeof e === "string" ? e : "Couldn’t read the folder catalog.");
    } finally { setBusy(false); }
  }, []);
  useEffect(() => {
    let active = true;
    void scanAtLaunch().catch(() => {}).then(() => { if (active) void run({ action: "list" }); });
    return () => { active = false; };
  }, [run]);
  const dismiss = useCallback(() => { if (!busy) { setEditing(undefined); setError(""); } }, [busy]);
  const { groups, byId, paths, counts, rows, identical } = useMemo(() => {
    const groups = new Map<string, Copy[]>();
    const byId = new Map(data.files.map(file => [file.id, file]));
    const paths = new Map(data.folders.map(folder => [folder.id, folder.path]));
    const counts = new Map<number, number>();
    const identical = new Map<string, number>();
    const rows: Record<Exclude<Tab, "Folders">, Copy[]> = {
      "Review Inbox": [], Files: [], Copies: [], Missing: [], Ignored: []
    };
    for (const file of data.files) {
      if (file.missing) { if (file.state !== "ignored") rows.Missing.push(file); continue; }
      counts.set(file.folder, (counts.get(file.folder) ?? 0) + 1);
      if (file.state !== "ignored") identical.set(file.digest, (identical.get(file.digest) ?? 0) + 1);
      if (file.state === "ignored") rows.Ignored.push(file);
      else if (file.state === "review") rows["Review Inbox"].push(file);
      else {
        const group = groups.get(file.itemId);
        if (group) group.push(file);
        else groups.set(file.itemId, [file]);
      }
    }
    for (const copies of groups.values()) {
      rows.Files.push(copies[0]);
      if (copies.length > 1) rows.Copies.push(copies[0]);
    }
    return { groups, byId, paths, counts, rows, identical };
  }, [data]);
  const results = tab === "Folders" ? [] : rows[tab].filter(f =>
    (tab === "Copies" ? groups.get(f.itemId) ?? [f] : [f]).some(v => v.relative.toLowerCase().includes(query.toLowerCase())));
  const choose = (name: Tab) => { setTab(name); setQuery(""); setLimit(50); };
  const show = (id: number) => <Button variant="ghost" disabled={busy} onClick={() => void run({action:"reveal",id})}><FolderOpen size={16}/>Show in folder</Button>;
  const details = (f: Copy) => <span className="folder-name"><strong>{f.name}</strong>
    <small>{paths.get(f.folder)}{f.relative !== f.name && " · " + f.relative} · {size(f.bytes)}</small></span>;

  return <>
  {reading && <Suspense fallback={<p role="status">Opening book…</p>}>
    <BookReader item={reading} sync back={() => setReading(null)}/>
  </Suspense>}
  <div hidden={!!reading} className="library-home folder-page">
    <header><Button variant="ghost" onClick={close}><ArrowLeft size={16}/>Home</Button>
      <Button disabled={busy} onClick={() => setEditing(null)}><FolderPlus size={16}/>Add folder</Button></header>
    <h1>Library folders</h1>
    <nav aria-label="Folder views">{tabs.map(name => <button key={name} aria-current={name === tab ? "page" : undefined} onClick={() => choose(name)}>
      {name} <span>{name === "Folders" ? data.folders.length : rows[name].length}</span></button>)}</nav>
    {busy && <p role="status">Checking folders…</p>}
    {error && editing === undefined && <p role="alert">{error}</p>}
    {tab === "Folders" ? <section>
      <p>Scan local documents, books, images, audio and video. LinkedVault leaves your files in place.</p>
      {!busy && !data.folders.length && <h2>Choose your first folder</h2>}
      {data.folders.map(folder => <article key={folder.id}>
        <div className="folder-row"><FolderOpen size={24}/><span className="folder-name">
          <strong>{folder.path}</strong>
          <small>{[folder.shared ? "Shared on web" : "Desktop only",folder.automatic ? "Auto-add" : "Review first",
            folder.recursive ? "Includes subfolders" : "Top level",folder.startup ? "Scan at startup" : "Manual scans"].join(" · ")}</small>
          <small>{counts.get(folder.id) ?? 0} files · {folder.skipped} skipped · {folder.scanned ? new Date(folder.scanned*1000).toLocaleString() : "Not scanned"}</small>
        </span>
        <div className="folder-actions">
          <Button disabled={busy} onClick={() => void run({action:"scan",id:folder.id})}><RefreshCw size={15}/>Scan now</Button>
          <Button variant="ghost" disabled={busy} onClick={() => setEditing(folder)}><Settings2 size={16}/>Settings</Button>
        </div></div>
      </article>)}
    </section> : <section>
      <div className="folder-row"><p>{{
        "Review Inbox":"Check new files and possible versions. Ignored files stay on disk.",
        Files:"One entry per item. Choose a preferred version in Copies.",
        Copies:"Identical files share one entry. Linked versions share labels and playback progress.",
        Missing:"Reconnect the folder and scan again. Exact copies reconnect by content.",
        Ignored:"Add an ignored file back to the library at any time."
      }[tab]}</p><input type="search" placeholder="Filter files" aria-label="Filter files" value={query}
        onChange={e => {setQuery(e.target.value); setLimit(50);}}/></div>
      {!busy && !results.length && <h2>{query ? "No matching files" : tab === "Review Inbox" ? "Nothing to review" : "No files here"}</h2>}
      {results.slice(0,limit).map(f => {
        const candidate = f.candidate ? byId.get(f.candidate) : undefined;
        const copies = groups.get(f.itemId) ?? [];
        if (tab === "Copies") return <article key={f.id}>
          <strong>{copies.every(v => v.digest === f.digest) ? "Identical copies" : "Linked versions"} · {copies.length}</strong>
          {copies.map((copy,i) => <div className="folder-row" key={copy.id}>{details(copy)}
            {show(copy.id)}
            {copy.digest !== copy.itemId && <Button variant="ghost" disabled={busy}
              onClick={() => void run({action:"separate",id:copy.id})}>Unlink version</Button>}
            {i === 0 ? <span className="folder-current"><Check size={16}/>Preferred</span> :
              <Button disabled={busy} onClick={() => void run({action:"prefer",id:copy.id})}>Use this copy</Button>}</div>)}
        </article>;
        const fileType = f.name.split(".").pop()?.toLowerCase();
        return <article key={f.id}>
          <div className="folder-row"><FileText size={20}/>{details(f)}
            {tab === "Files" && copies.length > 1 && <Button onClick={() => choose("Copies")}>{copies.length} copies</Button>}
          </div>
          {tab === "Review Inbox" && (identical.get(f.digest) ?? 0) > 1 &&
            <p>{identical.get(f.digest)} identical copies found. Accepted copies share one library entry.</p>}
          {candidate && <p>Possible version of <strong>{candidate.name}</strong> · {size(candidate.bytes)}. Linking shares labels and playback progress.</p>}
          <div className="folder-actions">
            {tab === "Files" && isBookType(fileType) && <Button disabled={busy}
              onClick={() => setReading({ id: f.itemId, title: f.name, fileType })}><BookOpen size={16}/>Read</Button>}
            {!f.missing && show(f.id)}
            {tab !== "Ignored" && <Button variant="ghost" disabled={busy} onClick={() => void run({action:"ignore",id:f.id})}>Ignore</Button>}
            {!f.missing && f.state !== "accepted" && <Button disabled={busy} onClick={() => void run({action:"accept",id:f.id})}>{candidate ? "Keep separate" : "Add to library"}</Button>}
            {candidate && <Button disabled={busy} onClick={() => void run({action:"link",id:f.id,candidate:candidate.id})}>Link versions</Button>}
          </div>
        </article>;
      })}
      {results.length > limit && <Button onClick={() => setLimit(n => n + 50)}>Show more</Button>}
    </section>}
    {editing !== undefined && <Configure folder={editing} close={dismiss} run={run} busy={busy} error={error}/>}
  </div></>;
}
