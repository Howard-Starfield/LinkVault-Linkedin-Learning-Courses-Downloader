import { LibraryTitle } from "../newspaper/EditionName";
import { useState } from "react";
import { HardDrive, Pin, PinOff, Trash2 } from "lucide-react";
import { ClippingAnnotationDialog } from "../newspaper/ClippingAnnotationDialog";
import { discardDraft, retryDraft, storeDraft } from "./clipping-drafts";
import { Button, Dialog, IconButton } from "../primitives";
import type { Item } from "./home-api";
import { waiting } from "./offline-books";
import { bytesUsed, limits, manage, MiB, noteKey, useOffline } from "./offline";

export function OfflineEditions({ disconnected, open, refresh, editing, setEditing }: {
  editing:string; setEditing:(id:string)=>void;
  disconnected: boolean; open: (item: Item) => void; refresh: () => void;
}) {
  const data = useOffline();
  const [discard, setDiscard] = useState("");
  const [show, setShow] = useState(false);
  const [error, setError] = useState("");
  if (!data) return null;
  const { editions, reading } = data;
  const drafts = [...(data.drafts?.values() ?? [])];
  const active = data.drafts?.get(editing);
  const preview = active && editions.find(e => e.item.id === active.job)?.pages.find(p =>
    p.id === active.request.pageId && p.mediaVersion === active.request.expectedMediaVersion);
  const title = data.grant.books ? "Offline library" : "Offline editions";
  const annotations = [...(data.annotationDrafts?.values() ?? [])];
  const pending = annotations.some(a => !a.error) || [...(data.books?.values() ?? [])].some(waiting) || [...reading.values()].some(entry => entry.pending) || drafts.some(d => d.queued && !d.error);
  function save(change: Promise<void>) {
    setError("");
    void change.then(refresh).catch(e => setError(e instanceof Error ? e.message : "Couldn’t update offline copies."));
  }
  return <div className="offline-shelf">
    <Button variant="ghost" onClick={() => { setError(""); setShow(true); }}>
      <HardDrive/> {title} · {editions.length}
    </Button>
    <small role="status">{drafts.length ? drafts.length + (drafts.length === 1 ? " clipping draft" : " clipping drafts") + " · " : ""}
      {pending ? "Waiting to sync" : annotations.some(a => a.error) || drafts.some(d => d.error) ? "Review needed" : disconnected ? "Reading offline" : ""}</small>
    {show && <Dialog open title={title} onOpenChange={setShow} className="offline-settings"
      description="Books and complete newspaper editions save when opened here. Pin copies to keep them.">
      <form onSubmit={event => {
        event.preventDefault();
        const form = new FormData(event.currentTarget);
        save(limits(Number(form.get("days")), Number(form.get("limit"))));
      }}>
        <label>Keep for (days)<input name="days" type="number" min="1" max="3650" required defaultValue={data.days}/></label>
        <label>Limit (MB)<input name="limit" type="number" min="1" max="32768" required defaultValue={data.limit}/></label>
        <Button type="submit">Apply</Button>
      </form>
      <p role="status">{Math.ceil(bytesUsed(editions)/MiB)} of {data.limit} MB used. Oldest unpinned copies go first.</p>
      {error && <p role="alert">{error}</p>}
      {drafts.length > 0 && <strong>Clipping drafts</strong>}
      {drafts.map(draft => {
        const id = draft.request.operationId;
        return <div className="offline-draft" key={id}>
          <strong>{draft.title}</strong>
          <small>{!data.grant.createClippings ? "Clipping creation disabled on PC" :
            draft.error ?? (draft.queued ? "Waiting to sync" : "Only on this browser")}</small>
          <div>
            <Button variant="ghost" onClick={() => setEditing(id)}>{draft.attempted ? "View" : "Edit"}</Button>
            {data.grant.createClippings && (!draft.queued || draft.error) &&
              <Button onClick={() => save(retryDraft(id))}>{draft.error ? "Retry" : "Send to PC"}</Button>}
            <Button variant="ghost" onClick={() => {
              if (discard === id) { save(discardDraft(id)); setDiscard(""); }
              else setDiscard(id);
            }}>{discard === id ? "Confirm discard" : "Discard"}</Button>
          </div>
        </div>;
      })}
      {annotations.some(a=>a.error) && <p role="alert">Open Notes and clips in the affected book or newspaper to review unsynced changes.</p>}
      {editions.map(({ item, pinned, bytes }) => <div key={item.id} className="offline-copy">
        <button type="button" onClick={() => { setShow(false); open(item); }}>
          <LibraryTitle item={item}/><small>{item.issue ?? item.fileType?.toUpperCase()} · {Math.ceil(bytes/MiB)} MB{pinned && " · Pinned"}{annotations.some(a=>a.book===noteKey(item) && a.error) && " · Review needed"}</small>
        </button>
        <IconButton aria-label={(pinned ? "Unpin " : "Pin ") + (item.issue ?? item.title)} onClick={() => save(manage(item.id, "pin"))}>
          {pinned ? <PinOff/> : <Pin/>}
        </IconButton>
        <IconButton disabled={pinned} aria-label={"Remove offline copy " + (item.issue ?? item.title)} onClick={() => save(manage(item.id, "remove"))}>
          <Trash2/>
        </IconButton>
      </div>)}
      <small>Only copies on this device count here. Browser cleanup can remove them. Access changes take effect on reconnect.</small>
    </Dialog>}
    {!show && error && <p role="alert">{error}</p>}
    {active && <ClippingAnnotationDialog key={editing} value={active.request.annotation}
      preview={{ url: preview?.mediaUrl ?? undefined, rect: active.request.rect }}
      readOnly={active.attempted || !data.grant.createClippings}
      close={() => setEditing("")} done={(annotation, rect) => {
        save(storeDraft({ ...active, request: { ...active.request, annotation, rect: rect ?? active.request.rect } }));
        setEditing("");
      }}/>}
  </div>;
}
