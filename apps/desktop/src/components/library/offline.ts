import { useSyncExternalStore } from "react";
import type { NewspaperReaderPage as Page, NewspaperReadingProgress as Progress } from "../newspaper/newspaper-api";
import type { AnnotationDraft } from "./annotations";
import type { ClipDraft } from "./clipping-drafts";
import type { StoredBook } from "./offline-books";
import type { Home, Item, Permissions } from "./home-api";

type Grant = { id: string; expires: number; progress: boolean; newspapers?: boolean; books?: boolean; annotations?:boolean; paperNotes?:boolean; searchContent?:boolean; viewLabels?:boolean; labelBooks?:boolean; createClippings?: boolean };
export type Places = {
  progress: Progress | null;
  bookmark: string | null;
  offer: { eventId: string; pageId: string; device: string } | null;
};
export type Merge = { action: "merge"; eventId: string; base: Progress | null; visited: string[]; bookmark?: string };
type Reading = Places & { pending?: Merge };
export type Edition = { item: Item; pages: Page[]; opened: number; bytes: number; pinned: boolean; transcripts?: Record<string,number> };
export type Library = {
  grant: Grant;
  editions: Edition[];
  reading: Map<string, Reading>;
  books?: Map<string, StoredBook>;
  annotationDrafts?: Map<string, AnnotationDraft>;
  drafts?: Map<string, ClipDraft>;
  days: number;
  limit: number;
};

const day = 86400000;
export const MiB = 1024 * 1024;
let database: Promise<IDBDatabase> | undefined;
let library: Library | undefined;
let installed: Promise<boolean> | undefined;
const listeners = new Set<() => void>();

function publish(next?: Library) {
  library = next;
  listeners.forEach(fn => fn());
}
export function useOffline() {
  return useSyncExternalStore(fn => { listeners.add(fn); return () => listeners.delete(fn); }, () => library);
}
export function offline() {
  return library && valid(library) ? library : undefined;
}
function valid(data: Library) { return data.grant.expires * 1000 > Date.now(); }

function openStore() {
  return database ??= new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open("linkedvault-newspapers", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("reader");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

// Re-read metadata under the same transaction as the blobs so concurrent tabs,
// eviction and quota failures cannot publish an incomplete edition.
async function transaction(edit: (data: Library | undefined, store: IDBObjectStore) => Library | undefined) {
  const db = await openStore();
  return new Promise<void>((resolve, reject) => {
    const tx = db.transaction("reader", "readwrite", { durability: "strict" });
    const store = tx.objectStore("reader");
    const request = store.get("library");
    let next: Library | undefined;
    request.onsuccess = () => {
      try {
        next = edit(request.result, store);
        if (next) store.put(next, "library");
        else store.clear();
      } catch (error) { tx.abort(); reject(error); }
    };
    tx.oncomplete = () => { publish(next); resolve(); };
    tx.onabort = () => reject(tx.error ?? new Error("Storage unavailable"));
  });
}

export function changeLibrary(edit: (data: Library, store: IDBObjectStore) => void) {
  const current = offline()?.grant;
  return transaction((data, store) => {
    if (!data || !valid(data) || current?.id !== data.grant.id) throw new Error("Pairing expired");
    edit(data, store);
    return data;
  });
}

export async function forgetOffline() {
  publish();
  await transaction(() => undefined).catch(() => undefined);
}

// A second tab may have revoked access or removed a copy since Home loaded.
// Searches and the notebook must read the current grant without touching LRU.
export async function offlineSnapshot() {
  const device = offline()?.grant.id;
  const db = await openStore();
  const data = await new Promise<Library | undefined>((resolve, reject) => {
    const read = db.transaction("reader").objectStore("reader").get("library");
    read.onsuccess = () => resolve(read.result);
    read.onerror = () => reject(read.error);
  });
  if (!data || !valid(data) || data.grant.id !== device) throw new Error("Reopen your offline library to check access.");
  return data;
}

export const noteKey = (item:Item) => item.kind==="newspaper" ? "paper-"+item.id : item.id;
export const canAnnotate = (id:string, grant=offline()?.grant) =>
  !!(id.startsWith("paper-") ? grant?.paperNotes : grant?.annotations);

function clearText(entry:Edition, store:IDBObjectStore) {
  for (const [key,bytes] of Object.entries(entry.transcripts ?? {})) {
    store.delete(key);
    entry.bytes-=bytes;
  }
  delete entry.transcripts;
}

function remove(data: Library, store: IDBObjectStore, id: string) {
  const entry = data.editions.find(e => e.item.id === id);
  if (entry) {
    clearText(entry,store);
    store.delete("notes:"+noteKey(entry.item));
  }
  if (entry?.item.kind === "file") {
    store.delete(bookKey(id));
    const book = data.books?.get(id);
    if (!book?.pending && !book?.sending) data.books?.delete(id);
  }
  entry?.pages.forEach(p => { if (p.mediaUrl) store.delete(p.mediaUrl); });
  data.editions = data.editions.filter(e => e.item.id !== id);
  if (!data.reading.get(id)?.pending) data.reading.delete(id);
}

export const bytesUsed = (entries: Edition[]) => entries.reduce((sum, e) => sum + e.bytes, 0);
function prune(data: Library, store: IDBObjectStore, keep?: string) {
  let size = bytesUsed(data.editions);
  for (const entry of [...data.editions].sort((a,b) => a.opened - b.opened)) {
    if (entry.pinned || entry.item.id === keep) continue;
    if (entry.opened + day * data.days <= Date.now() || size > data.limit * MiB) {
      size -= entry.bytes;
      remove(data, store, entry.item.id);
    }
  }
  if (size > data.limit * MiB) throw new Error("Increase the storage limit or unpin a copy.");
}

export function limits(days: number, limit: number) {
  return changeLibrary((data, store) => {
    data.days = days;
    data.limit = limit;
    prune(data, store);
  });
}
export function manage(id: string, action: "remove" | "pin") {
  return changeLibrary((data, store) => {
    const entry = data.editions.find(e => e.item.id === id);
    if (action === "remove") remove(data, store, id);
    else if (entry) { entry.pinned = !entry.pinned; entry.opened = Date.now(); }
  });
}

async function installShell() {
  const registration = await navigator.serviceWorker.register("/offline-worker.js");
  if (!registration.active && registration.installing) {
    const worker = registration.installing;
    await new Promise<void>((resolve, reject) => {
      worker.onstatechange = () => {
        if (worker.state === "activated") resolve();
        if (worker.state === "redundant") reject(new Error("Reader installation failed"));
      };
    });
  }
  await navigator.serviceWorker.ready;
  return true;
}

export async function authorizeOffline(value: unknown, permissions: Permissions) {
  if (!value || typeof value !== "object" || !("id" in value) || typeof value.id !== "string"
      || !("expires" in value) || typeof value.expires !== "number" || value.expires * 1000 <= Date.now()) {
    return forgetOffline();
  }
  const { newspapers, progress, createClippings } = permissions;
  const books = permissions.files && permissions.books;
  const annotations = books && permissions.annotations;
  const paperNotes = newspapers && permissions.paperNotes;
  const viewLabels = (annotations || paperNotes) && permissions.collections;
  const labelBooks = viewLabels && permissions.manageCollections;
  const grant = { annotations, paperNotes, searchContent:permissions.searchContent, viewLabels, labelBooks, id: value.id, expires: value.expires, progress, newspapers, books, createClippings: newspapers && createClippings };
  await transaction((data, store) => {
    if (data?.grant.id !== grant.id) {
      store.clear();
      return { grant, editions: [], reading: new Map(), days: 7, limit: 1024 };
    }
    for (const entry of data.editions) {
      const key=noteKey(entry.item);
      if (!canAnnotate(key,grant) || data.grant.viewLabels && !viewLabels) store.delete("notes:"+key);
      if (!grant.searchContent) {
        clearText(entry,store);
        for (const page of entry.pages) page.sectionName=null;
      }
    }
    for (const [id,draft] of data.annotationDrafts ?? []) {
      if (!canAnnotate(draft.book,grant)) data.annotationDrafts?.delete(id);
    }
    data.grant = grant;
    if (!progress || !newspapers) data.reading.clear();
    if (!progress || !books) data.books?.clear();
    if (!newspapers) data.drafts?.clear();
    for (const {item} of data.editions) {
      if (item.kind === "file" ? !books : !newspapers) remove(data,store,item.id);
    }
    prune(data, store);
    return data;
  }).catch(() => publish());
  installed ??= installShell().catch(() => { installed = undefined; return false; });
}

export async function offlineHome(): Promise<Home> {
  await transaction((data, store) => {
    if (!data || !valid(data)) return undefined;
    prune(data, store);
    return data;
  });
  const data = offline();
  if (!data) throw new Error("Offline library unavailable");
  const items = data.editions.map(({ item }) => {
    if (item.kind === "file") {
      const record = data.books?.get(item.id);
      return { ...item, position:record?.places.last?.position ?? null, resumed:record?.updated ?? null,
        total:record?.places.total ?? null };
    }
    const p = data.reading.get(item.id)?.progress;
    return { ...item, position: p ? p.lastPageIndex + 1 : null, resumed: p?.updatedAt ?? null };
  });
  return { disconnected: true, items, sections: data.grant.books ? ["newspapers","continue","recent"] : ["newspapers","continue"],
    permissions: { newspapers: data.grant.newspapers ?? true, progress: data.grant.progress, videos: false, courses: false,
      downloads: false, playback: false, mediaNotes:false, layout: false, clippings: false, clippingNotes:false,
      collections: false, files: !!data.grant.books, annotations:!!data.grant.annotations, paperNotes:!!data.grant.paperNotes,
      saveOcr:false, books: !!data.grant.books, searchContent: !!data.grant.searchContent,
      manageCollections: false, createClippings: !!data.grant.createClippings } };
}

export function cached(id: string) { return offline()?.editions.find(e => e.item.id === id); }
const bookKey = (id: string) => "book:" + id;
export function localBook(id: string) {
  return localPage(bookKey(id), id);
}
export async function localPage(url: string, bookId?: string): Promise<Blob | undefined> {
  const data = await localRecord(url,bookId);
  if (data instanceof Blob) return data;
  if (data && typeof data === "object" && "bytes" in data && data.bytes instanceof ArrayBuffer
      && "type" in data && typeof data.type === "string") return new Blob([data.bytes], { type:data.type });
}
export function localAnnotations(id: string) { return localRecord("notes:"+id,id); }
async function localRecord(url: string, bookId?: string): Promise<unknown> {
  const current = offline();
  if (!current || !current.editions.some(e => bookId ? noteKey(e.item) === bookId
    : e.pages.some(page => page.mediaUrl === url))) return;
  const db = await openStore();
  return new Promise((resolve, reject) => {
    const tx = db.transaction("reader");
    const store = tx.objectStore("reader");
    const check = store.get("library");
    const page = store.get(url);
    tx.oncomplete = () => {
      const data: Library | undefined = check.result;
      resolve(data && valid(data) && data.grant.id === current.grant.id &&
        (!bookId || data.grant.books && url === bookKey(bookId) || canAnnotate(bookId,data.grant) && url === "notes:"+bookId ||
          data.grant.searchContent && data.editions.some(e=>noteKey(e.item)===bookId && e.transcripts?.[url])) ? page.result : undefined);
    };
    tx.onabort = () => reject(tx.error);
  });
}

export function localTranscript(id:string, key:string) {
  return localRecord("ocr:"+id+":"+key,id);
}
export function cacheTranscript(id:string, key:string, text:unknown, device:string) {
  return changeLibrary((data,store)=>{
    const entry=data.editions.find(e=>noteKey(e.item)===id);
    if (!entry || !data.grant.searchContent || data.grant.id!==device) return;
    const records=entry.transcripts ??= {};
    const slot="ocr:"+id+":"+key;
    const size=new Blob([JSON.stringify(text)]).size;
    const delta=size-(records[slot] ?? 0);
    if (bytesUsed(data.editions)+delta>data.limit*MiB) return;
    records[slot]=size;
    entry.bytes+=delta;
    store.put(text,slot);
  });
}

export async function checkBookAccess(items: Item[], all: () => Promise<Item[]>) {
  const data = offline();
  if (!data?.grant.books) return;
  const copies = data.editions.filter(e => e.item.kind === "file");
  if (!copies.length) return;
  const visible = new Set(items.filter(i => i.kind === "file").map(i => i.id));
  if (copies.every(c => visible.has(c.item.id))) return;
  // Home is a limited shelf. Confirm omissions against the full shared catalog.
  const shared = new Set((await all()).map(item => item.id));
  await changeLibrary((next,store) => {
    if (next.grant.id !== data.grant.id) return;
    for (const {item} of copies) if (!shared.has(item.id)) {
      remove(next,store,item.id);
      next.books?.delete(item.id);
      for (const [key,draft] of next.annotationDrafts ?? []) if (draft.book===item.id) next.annotationDrafts?.delete(key);
    }
  });
}

// Some WebKit profiles reject Blob writes in IndexedDB. Only retry that
// aborted transaction, with the same bytes, quota checks and device grants.
async function saveMedia(files: Map<string, Blob>, edit: (data: Library, store: IDBObjectStore) => void) {
  type Bytes = { type: string; bytes: ArrayBuffer };
  const write = (values: ReadonlyMap<string, Blob | Bytes>) => changeLibrary((data, store) => {
    edit(data, store);
    values.forEach((value, key) => store.put(value, key));
  });
  try { await write(files); }
  catch (error) {
    if (!files.size || !(error instanceof DOMException && error.name === "UnknownError" && /blob/i.test(error.message))) throw error;
    const values = new Map<string, Bytes>();
    for (const [key, blob] of files) values.set(key, { type:blob.type, bytes:await blob.arrayBuffer() });
    await write(values);
  }
}

export async function cacheBook(item: Item, blob: Blob | null, device: string, record?: StoredBook) {
  if (blob && !await installed) throw new Error("Reader installation failed");
  await saveMedia(new Map(blob ? [[bookKey(item.id), blob]] : []), (data,store) => {
    if (!data.grant.books || data.grant.id !== device) throw new Error("Offline access expired");
    const old = data.editions.find(e => e.item.id === item.id);
    const current = data.books?.get(item.id);
    if (record && data.grant.progress && !current?.pending && !current?.sending) {
      (data.books ??= new Map()).set(item.id, record);
    }
    if (!blob) { if (old) old.opened = Date.now(); return; }
    putCopy(data,store,item,[],blob.size);
  });
}

function putCopy(data: Library, store: IDBObjectStore, item: Item, pages: Page[], bytes: number) {
  const old = data.editions.find(e => e.item.id === item.id);
  if (old?.transcripts && pages.length) {
    const current=new Set(pages.map(p=>"ocr:"+noteKey(item)+":"+p.id+":"+p.mediaVersion));
    for (const key of Object.keys(old.transcripts)) if (!current.has(key)) {
      store.delete(key);
      delete old.transcripts[key];
    }
  }
  const transcripts=old?.transcripts;
  bytes+=Object.values(transcripts ?? {}).reduce((a,b)=>a+b,0);
  // A search or notebook jump is transient. A normal reopen must use the
  // synchronized reading place, even if the preview was the first visit.
  const {id,kind,title,titleZh,fileType,issue,total,added,partial}=item;
  data.editions = [{ item: { id,kind,title,titleZh,fileType,issue,total,added,partial,target:null,position:null,resumed:null }, pages, bytes, transcripts,
    pinned:old?.pinned ?? false, opened:Date.now() }, ...data.editions.filter(e => e !== old)];
  prune(data,store,item.id);
}

const saving = new Map<string, Promise<void>>();
export function cacheEdition(item: Item, pages: Page[], load: (url: string) => Promise<Blob>) {
  const id = item.id;
  const existing = saving.get(id);
  if (existing) return existing;
  const grant = offline()?.grant;
  async function save() {
    if (!grant || item.partial || !pages.length || pages.some(p => !p.mediaUrl)) throw new Error("Incomplete edition");
    const previous = cached(id);
    const same = previous?.pages.length === pages.length && pages.every((p, i) => p.mediaUrl === previous.pages[i].mediaUrl);
    const blobs = new Map<string, Blob>();
    let bytes = 0;
    if (!same) {
      for (const page of pages) {
        if (!page.mediaUrl || offline()?.grant.id !== grant.id) throw new Error("Offline access expired");
        const blob = await load(page.mediaUrl);
        bytes += blob.size;
        if (bytes > (offline()?.limit ?? 0) * MiB) throw new Error("Increase the offline storage limit.");
        blobs.set(page.mediaUrl, blob);
      }
    }
    if ((!same || installed) && !await installed) throw new Error("Reopen on a trusted HTTPS connection to save offline.");
    await saveMedia(blobs, (data, store) => {
      if (data.grant.id !== grant.id || data.grant.newspapers === false) throw new Error("Pairing changed");
      const old = data.editions.find(e => e.item.id === id);
      if (same) {
        if (old) { old.opened = Date.now(); old.pages = pages; }
        return;
      }
      old?.pages.forEach(p => { if (p.mediaUrl) store.delete(p.mediaUrl); });
      putCopy(data,store,item,pages,bytes);
    });
  }
  const task = save().finally(() => saving.delete(id));
  saving.set(id, task);
  return task;
}
