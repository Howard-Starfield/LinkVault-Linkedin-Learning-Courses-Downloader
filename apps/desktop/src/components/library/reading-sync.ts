import { toast } from "sonner";
import { invoke } from "@tauri-apps/api/core";
import type { NewspaperReaderPage as Page } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import { changeLibrary, offline, type Merge, type Places } from "./offline";
import { editionUrl, fetchManifest, parseProgress } from "./web-reader";

type Resolve = { action: "resolve"; eventId: string; accept: boolean };
function validOffer(value: unknown): value is Places["offer"] {
  return value === null || (!!value && typeof value === "object" && "eventId" in value && typeof value.eventId === "string" &&
    "device" in value && typeof value.device === "string" && "pageId" in value && typeof value.pageId === "string");
}
class RejectedMerge extends Error {}

async function request(job: string, change?: Merge | Resolve): Promise<Places> {
  let value: unknown;
  if ("__TAURI_INTERNALS__" in window) {
    value = await invoke<unknown>("newspaper_reading_state", { jobId: job, change: change ?? null });
  } else {
    const response = await libraryRequest(editionUrl(job) + "/sync", {
      signal: AbortSignal.timeout(6000),
      ...(change && { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(change) })
    });
    if (response.status === 400 && change?.action === "merge") throw new RejectedMerge();
    if (!response.ok) throw new Error("Couldn’t sync reading places.");
    value = await response.json();
  }
  if (value && typeof value === "object" && "progress" in value && "bookmark" in value && "offer" in value) {
    const { offer, bookmark, progress } = value;
    if ((bookmark === null || typeof bookmark === "string") && validOffer(offer)) {
      return { progress: progress === null ? null : parseProgress(job, progress), bookmark, offer };
    }
  }
  throw new Error("Invalid reading places.");
}

export async function readPlaces(job: string, resolve?: Resolve): Promise<Places> {
  const saved = offline()?.reading.get(job);
  if (saved?.pending && !resolve) return saved;
  const result = await request(job, resolve).catch(error => {
    if (!resolve && saved && (error instanceof TypeError || error instanceof DOMException)) return saved;
    throw error;
  });
  if (offline()?.grant.progress) {
    await changeLibrary(data => {
      if (data.grant.progress && !data.reading.get(job)?.pending) data.reading.set(job, result);
    });
  }
  return offline()?.reading.get(job) ?? result;
}

// Persist a single pending change per edition before starting a network request.
// A new stop moves to the end without losing coverage of earlier pages.
export async function recordReadingChange(job: string, edit: { page: Page } | { bookmark: Places["bookmark"] }) {
  // The sync protocol uses an empty string to clear and omission to leave the bookmark alone.
  const bookmark = "bookmark" in edit ? edit.bookmark ?? "" : undefined;
  const eventId = crypto.randomUUID();
  if (!offline() && "bookmark" in edit) {
    return request(job, { action: "merge", eventId, base: null, visited: [], bookmark });
  }
  await changeLibrary(data => {
    if (!data.grant.progress) throw new Error("Reading sync disabled");
    const saved = data.reading.get(job) ?? { progress: null, bookmark: null, offer: null };
    const pending: Merge = { action: "merge", base: saved.progress, visited: [], ...saved.pending, eventId };
    if ("page" in edit) {
      const { id, canonicalIndex } = edit.page;
      pending.visited = [...pending.visited.filter(p => p !== id), id];
      saved.progress = { jobId: job, lastPageId: id, lastPageIndex: canonicalIndex,
        furthestPageIndex: Math.max(canonicalIndex, saved.progress?.furthestPageIndex ?? 0),
        updatedAt: Math.floor(Date.now()/1000), readPageCount: saved.progress?.readPageCount ?? 1 };
    } else {
      pending.bookmark = bookmark;
      saved.bookmark = edit.bookmark;
    }
    data.reading.set(job, { ...saved, pending });
  });
  if (syncing) void syncing.then(syncPending);
  else void syncPending();
  return offline()?.reading.get(job);
}

let syncing: Promise<boolean> | undefined;
export function syncPending() {
  if (!offline()?.grant.progress) return Promise.resolve(false);
  if (syncing) return syncing;
  syncing = flush().finally(() => { syncing = undefined; });
  return syncing;
}

async function sendPending(job: string, sent: Merge) {
  try {
    return { applied: sent, confirmed: await request(job, sent) };
  } catch (error) {
    if (!(error instanceof RejectedMerge)) throw error;
    const pages = await fetchManifest(job, AbortSignal.timeout(5000));
    const available = new Set(pages.filter(page => page.status === "completed").map(page => page.id));
    if (!available.size || offline()?.reading.get(job)?.pending?.eventId !== sent.eventId) throw error;

    // A stale visit can reject the same batch as the bookmark. Omit an
    // unavailable bookmark, but keep an explicit clear and the replay ID.
    const visited = sent.visited.filter(id => available.has(id));
    const applied = { ...sent, visited };
    if (sent.bookmark && !available.has(sent.bookmark)) delete applied.bookmark;
    if (visited.length === sent.visited.length && applied.bookmark === sent.bookmark) throw error;
    return { applied, confirmed: await request(job, applied) };
  }
}

async function flush() {
  let changed = false;
  for (const [job, entry] of offline()?.reading ?? []) {
    if (!entry.pending) continue;
    try {
      const sent = entry.pending;
      const { applied, confirmed } = await sendPending(job, sent);
      let skipped = false;
      await changeLibrary(data => {
        const local = data.reading.get(job);
        if (!local?.pending || !data.grant.progress) return;
        if (local.pending.eventId === sent.eventId) {
          data.reading.set(job, confirmed);
          skipped = applied !== sent;
        } else {
          // The reader turned another page while this update was in flight.
          // A delayed conflict response must never make a newer offline stop
          // look like an edit based on the PC position.
          if (confirmed.progress?.lastPageId === applied.visited[applied.visited.length - 1] && applied.visited.length) {
            local.pending.base = confirmed.progress;
          }
          local.offer = confirmed.offer;
        }
      });
      if (skipped) toast.warning("Some newspaper pages are no longer available on the PC. Their reading changes were skipped.");
      changed = true;
    } catch { /* Keep the original baseline and event ID for reconnect. */ }
  }
  return changed;
}
