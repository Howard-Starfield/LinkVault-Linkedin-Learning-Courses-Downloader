import { toast } from "sonner";
import type { CreateNewspaperClippingRequest } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import { changeLibrary, offline } from "./offline";
import { editionUrl } from "./web-reader";

export type ClipDraft = {
  job: string;
  title: string;
  request: CreateNewspaperClippingRequest;
  queued: boolean;
  attempted?: boolean;
  error?: string;
};

export async function postClipping(job: string, request: CreateNewspaperClippingRequest) {
  const result = await libraryRequest(editionUrl(job) + "/clippings", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(request), signal: AbortSignal.timeout(30000)
  });
  if (result.status === 403) throw new Error("Enable clipping creation on the PC before retrying.");
  if (result.status === 404) throw new Error("The source page is unavailable on the PC.");
  if (result.status === 413) throw new Error("Shorten the note before saving.");
  if (result.status === 422) {
    const failure: unknown = await result.json();
    if (failure && typeof failure === "object" && "safeMessage" in failure && typeof failure.safeMessage === "string"
      && "code" in failure && typeof failure.code === "string" && "retryable" in failure && typeof failure.retryable === "boolean") {
      throw failure;
    }
  }
  if (!result.ok) throw new Error("Couldn’t confirm this clipping. Retry from Offline editions.");
  const data: unknown = await result.json();
  if (!data || typeof data !== "object" || !("saved" in data) || data.saved !== true) {
    throw new Error("The PC didn’t confirm this clipping.");
  }
}

export async function storeDraft(draft: ClipDraft) {
  await changeLibrary(data => {
    if (!data.grant.createClippings) throw new Error("Clipping creation is disabled.");
    const id = draft.request.operationId;
    const drafts = data.drafts ??= new Map();
    if (drafts.get(id)?.attempted) throw new Error("This clipping was already submitted.");
    drafts.set(id, draft);
  });
  if (draft.queued) void syncClips();
}

export function discardDraft(id: string) {
  return changeLibrary(data => { data.drafts?.delete(id); });
}

let sending: Promise<boolean> | undefined;
export function syncClips() {
  if (!offline()?.grant.createClippings || !navigator.onLine) return Promise.resolve(false);
  if (sending) return sending;
  sending = sendQueued().finally(() => { sending = undefined; });
  return sending;
}

async function sendQueued() {
  let changed = false;
  for (const [id, draft] of offline()?.drafts ?? []) {
    if (!draft.queued || draft.error) continue;
    try {
      // Freeze the payload before sending. Lost replies can safely reuse its UUID.
      let current: ClipDraft | undefined;
      await changeLibrary(data => {
        const entry = data.drafts?.get(id);
        if (!data.grant.createClippings || !entry?.queued || entry.error) return;
        entry.attempted = true;
        current = entry;
      });
      if (!current) continue;
      await postClipping(current.job, current.request);
      await discardDraft(id);
      changed = true;
      toast.success("Clipping saved on PC", { description: draft.title });
    } catch (error) {
      if (error instanceof TypeError || error instanceof DOMException) break;
      const message = error && typeof error === "object" && "safeMessage" in error
        ? String(error.safeMessage) : error instanceof Error ? error.message : "Review this draft.";
      await changeLibrary(data => {
        const entry = data.drafts?.get(id);
        if (entry) entry.error = message;
      }).catch(() => undefined);
      toast.error("Clipping needs attention", { description: message });
    }
  }
  return changed;
}

export async function retryDraft(id: string) {
  await changeLibrary(data => {
    const draft = data.drafts?.get(id);
    if (draft) { draft.error = undefined; draft.queued = true; }
  });
  await syncClips();
}
