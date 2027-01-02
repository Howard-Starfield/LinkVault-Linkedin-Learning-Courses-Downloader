import { useEffect, useRef, useState } from "react";
import { Bookmark, BookmarkCheck, CloudOff, Download, HardDrive, List, Pin, X } from "lucide-react";
import { toast } from "sonner";
import { Button, IconButton } from "../primitives";
import type { NewspaperReaderPage as Page } from "../newspaper/newspaper-api";
import { EditionName } from "../newspaper/EditionName";
import { pageBlob } from "./browser-session";
import type { Item } from "./home-api";
import { cacheEdition, manage, useOffline, type Places } from "./offline";
import { record } from "./reading-sync";

export function ReadingPlaces({ item, edition, pages, active, places, saved, jump, disabled }: {
  edition: { editionName: string; editionEn?: string; publicationDate: string };
  item?: Item; pages: Page[]; active: Page; places?: Places; saved: (state: Places) => void;
  jump: (index: number) => void; disabled: boolean;
}) {
  const storage = useOffline();
  const dialog = useRef<HTMLDialogElement>(null);
  const [saving, setSaving] = useState(false);
  const [retry, setRetry] = useState(0);
  const [message, setMessage] = useState("");
  const [ready, setReady] = useState(false);
  const device = storage?.grant.id;
  const id = active.jobId;
  const copy = storage?.editions.find(e => e.item.id === id);
  const waiting = storage?.reading.get(id)?.pending;
  const marked = places?.bookmark === active.id;
  const bookmark = pages.find(p => p.id === places?.bookmark);
  const furthest = pages[places?.progress?.furthestPageIndex ?? -1];

  useEffect(() => {
    if (!item || !device) return;
    let stale = false;
    setMessage("");
    setReady(false);
    void cacheEdition(item, pages, pageBlob).then(() => {
      if (!stale) setReady(true);
    }).catch(error => {
      if (!stale) setMessage(error instanceof Error ? error.message : "Couldn’t save this edition.");
    });
    return () => { stale = true; };
  }, [item, pages, device, retry]);

  async function toggleBookmark() {
    setSaving(true);
    try {
      const next = await record(id, { bookmark: marked ? "" : active.id });
      if (next) saved(next);
      else toast.error("Couldn’t save your bookmark.");
    } catch {
      toast.error("Couldn’t save your bookmark.");
    } finally {
      setSaving(false);
    }
  }

  function go(page: Page) { dialog.current?.close(); jump(page.canonicalIndex); }
  const status = message ? "Offline copy unavailable" : ready && copy ? "Available offline" : "Saving offline…";
  if (!device && !places) return null;
  const action = marked ? "Remove bookmark" : bookmark ? "Move bookmark to " + active.pageNumber : "Bookmark " + active.pageNumber;
  return <>
    {places && <Button variant="ghost" size="xs" disabled={disabled || saving || active.status !== "completed"}
      aria-label={action} aria-pressed={marked} title={action} onClick={toggleBookmark}>
      {marked ? <BookmarkCheck/> : <Bookmark/>}
    </Button>}
    <Button variant="ghost" size="xs" disabled={disabled} aria-label="Reading places" title={device ? "Reading places · " + status : "Reading places"}
      onClick={() => dialog.current?.showModal()}>
      <List/>
      {device && (message ? <CloudOff/> : ready ? <HardDrive/> : <Download/>)}
    </Button>
    <dialog ref={dialog} aria-label="Reading places" className="reading-places" onKeyDown={event => event.stopPropagation()}>
      <div className="library-heading"><strong>Reading places</strong>
        <IconButton aria-label="Close reading places" onClick={() => dialog.current?.close()}><X/></IconButton>
      </div>
      <div><EditionName name={edition.editionName} english={edition.editionEn}/>
        <p>{edition.publicationDate} · {active.pageNumber}</p>
      </div>
      {places && <>
        {bookmark && <Button variant="ghost" onClick={() => go(bookmark)}>Go to bookmark · {bookmark.pageNumber}</Button>}
        {furthest && <Button variant="ghost" onClick={() => go(furthest)}>Furthest page · {furthest.pageNumber}</Button>}
        {waiting && <p role="status">Saved on this device. Waiting to sync.</p>}
      </>}
      {device && <div className="reading-copy">
        <p role="status">{status}</p>
        {message && <><small>{message}</small>
          <Button variant="ghost" onClick={() => setRetry(n => n + 1)}>Retry offline save</Button></>}
        {copy && <Button variant="ghost" onClick={() => void manage(id,"pin").catch(() => toast.error("Couldn’t change the pin."))}>
          <Pin/>{copy.pinned ? "Unpin edition" : "Pin edition"}</Button>}
      </div>}
    </dialog>
  </>;
}
