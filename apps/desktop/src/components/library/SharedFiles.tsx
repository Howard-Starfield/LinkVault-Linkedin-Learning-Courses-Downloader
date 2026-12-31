import { useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { Button, Dialog } from "../primitives";
import { readFilePreview, sharedFiles } from "./discovery-api";
import type { Item } from "./home-api";
import "./folders.css";

export function SharedFiles({close, open}: {close: () => void; open: (item: Item) => void}) {
  const [files,setFiles] = useState<Item[]>();
  const [filter,setFilter] = useState("");
  const [limit,setLimit] = useState(50);
  const [error,setError] = useState(false);
  useEffect(() => {
    const request = new AbortController();
    void sharedFiles(request.signal).then(setFiles).catch(() => { if (!request.signal.aborted) setError(true); });
    return () => request.abort();
  }, []);
  const visible = files?.filter(file => file.title.toLowerCase().includes(filter.trim().toLowerCase()));
  return <Dialog open title="Shared files" className="shared-files" onOpenChange={close}>
    <input type="search" aria-label="Filter shared files" placeholder="Filter files" value={filter}
      onChange={e => {setFilter(e.target.value); setLimit(50);}}/>
    {error ? <p role="alert">Check sharing and device permissions.</p> : !visible ? <p role="status">Loading…</p> :
      visible.length === 0 && <p>{filter ? "No matching files." : "No files shared."}</p>}
    {visible?.slice(0,limit).map(file => <button key={file.id} className="library-source" onClick={() => { close(); open(file); }}>
      {file.title}<ChevronRight size={16}/></button>)}
    {visible && visible.length > limit && <Button onClick={() => setLimit(n => n+50)}>Show more</Button>}
  </Dialog>;
}

export function FilePreview({item, close}: {item: Item; close: () => void}) {
  const [preview,setPreview] = useState<{text?:string; image?:string}>();
  const [error,setError] = useState("");
  useEffect(() => {
    const request = new AbortController();
    void readFilePreview(item.id,request.signal).then(setPreview).catch((reason:unknown) => {
      if (!request.signal.aborted) setError(reason instanceof Error ? reason.message : "Preview unavailable.");
    });
    return () => request.abort();
  }, [item.id]);
  return <Dialog open title={item.title} className="file-preview" onOpenChange={close}>
    {error ? <p role="alert">{error}</p> : !preview ? <p role="status">Loading…</p> :
      preview.image ? <img src={preview.image} alt={item.title} onError={() => setError("Image unavailable.")}/> :
        <pre dir="auto">{preview.text}</pre>}
  </Dialog>;
}
