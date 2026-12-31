import { bookPlaces, openBook, type Edit, type Merge, type Place, type Places } from "./book-api";
import { cached, changeLibrary, localBook, offline } from "./offline";

export type StoredBook = { places: Places; updated: number | null; pending?: Merge; sending?: Merge };
export function waiting(book: StoredBook | undefined) { return !!(book?.pending || book?.sending); }
const lost = (e: unknown) => e instanceof TypeError || (e instanceof DOMException && e.name === "TimeoutError");
const compare = (a: Place, b: Place) => a.position-b.position || a.block-b.block || a.offset-b.offset;

export async function loadBook(id: string, sync: boolean, signal: AbortSignal) {
  const local = offline()?.books?.get(id);
  try {
    const timeout = cached(id) ? AbortSignal.any([signal,AbortSignal.timeout(15000)]) : signal;
    const [blob, places] = await Promise.all([openBook(id,timeout),
      !sync ? null : local && waiting(local) ? local.places : bookPlaces(id,null,timeout)]);
    return { blob, places, downloaded:true };
  } catch (error) {
    // An HTTP denial or an invalid server response must never unlock cached data.
    if (!lost(error) || signal.aborted) throw error;
    const blob = await localBook(id);
    if (!blob) throw error;
    return { blob, places: sync && offline()?.grant.progress ? local?.places ?? null : null, downloaded:false };
  }
}

function apply(places: Places, merge: Merge) {
  const bookmarks = places.bookmarks.filter(p => !merge.remove.some(r => !compare(p,r)));
  for (const mark of merge.add) if (!bookmarks.some(p => !compare(p,mark))) bookmarks.push(mark);
  if (bookmarks.length > 512) throw new Error("Bookmark limit reached.");
  const f = merge.furthest;
  return { ...places, bookmarks:bookmarks.sort(compare), conflict:false,
    last:merge.last ?? places.last, total:merge.total || places.total,
    furthest:f && (!places.furthest || compare(f,places.furthest)>0) ? f : places.furthest };
}

export async function savePlace(id: string, edit: Edit, revision: number) {
  const previous = offline()?.books?.get(id);
  if (!previous) return bookPlaces(id,edit);
  if (!waiting(previous) && navigator.onLine) {
    try {
      const reply = await bookPlaces(id,edit);
      await changeLibrary(data => {
        const record = data.books?.get(id);
        if (!record || waiting(record)) return;
        record.places = { ...reply, conflict:false };
        if (edit.action === "progress") record.updated = Math.floor(Date.now()/1000);
      });
      return reply;
    } catch (error) { if (!lost(error)) throw error; }
  }
  if (edit.action === "resolve") throw new Error("Reconnect to choose a reading place.");
  // Keep one final stop, a high-water mark and only the last intent per bookmark.
  await changeLibrary(data => {
    const book = data.books?.get(id);
    if (!book || !data.grant.books || !data.grant.progress) throw new Error("Reading sync disabled.");
    const merge: Merge = book.pending ?? {action:"merge",event:crypto.randomUUID(),revision,
      total:book.places.total,last:null,furthest:null,add:[],remove:[]};
    if (edit.action === "progress") {
      merge.last = edit.place;
      merge.total = edit.total;
      if (!merge.furthest || compare(edit.place,merge.furthest)>0) merge.furthest = edit.place;
      book.updated = Math.floor(Date.now()/1000);
    } else {
      merge.add = merge.add.filter(mark => compare(mark,edit.place)!==0);
      merge.remove = merge.remove.filter(mark => compare(mark,edit.place)!==0);
      (edit.add ? merge.add : merge.remove).push(edit.place);
      if (merge.add.length>512 || merge.remove.length>512) throw new Error("Reconnect to sync bookmarks.");
    }
    book.pending = merge;
    book.places = apply(book.places,merge);
  });
  const saved = offline()?.books?.get(id);
  if (!saved) throw new Error("Could not save place.");
  return saved.places;
}

let syncing: Promise<boolean> | undefined;
export function syncBooks() {
  return syncing ??= flush().finally(() => { syncing = undefined; });
}
async function flush() {
  let changed = false;
  const library = offline();
  if (!library?.grant.books || !library.grant.progress) return false;
  for (const [id,entry] of library.books ?? []) {
    if (!waiting(entry)) continue;
    try {
      // Freeze the request across lost replies. New edits get a different event.
      await changeLibrary(data => {
        const record = data.books?.get(id);
        if (record && !record.sending) {
          record.sending = record.pending;
          delete record.pending;
        }
      });
      const sent = offline()?.books?.get(id)?.sending;
      if (!sent || offline()?.grant.id !== library.grant.id) continue;
      const reply = await bookPlaces(id,sent);
      await changeLibrary(data => {
        const record = data.books?.get(id);
        if (record?.sending?.event !== sent.event) return;
        delete record.sending;
        if (record.pending) {
          if (sent.last && reply.last && !compare(sent.last,reply.last)) record.pending.revision = reply.revision;
          record.places = apply(reply,record.pending);
        } else if (data.editions.some(e => e.item.id===id)) record.places=reply;
        else data.books?.delete(id);
      });
      changed = true;
    } catch { /* The next Home refresh retries the same event. */ }
  }
  return changed;
}
