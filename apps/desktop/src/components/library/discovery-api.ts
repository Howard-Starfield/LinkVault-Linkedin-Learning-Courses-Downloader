import { invoke } from "@tauri-apps/api/core";
import { libraryRequest } from "./browser-session";
import { isItem } from "./home-api";

export type Options = { recursive: boolean; automatic: boolean; startup: boolean };
export type Folder = Options & { id: number; path: string; shared: boolean; scanned: number | null; skipped: number };
export type Copy = {
  id: number; folder: number; relative: string; name: string; bytes: number; digest: string; itemId: string;
  state: "review" | "accepted" | "ignored"; missing: boolean; preferred: boolean; candidate: number | null;
};
export type Catalog = { folders: Folder[]; files: Copy[] };
export type Action =
  | { action: "list" | "startup" }
  | ({ action: "add" } & Options)
  | ({ action: "configure"; id: number; shared: boolean } & Options)
  | { action: "scan" | "remove" | "accept" | "ignore" | "prefer" | "separate" | "reveal"; id: number }
  | { action: "link"; id: number; candidate: number }
  | { action: "locate"; item: string };

export function discover(change: Action) {
  return invoke<Catalog>("library_discovery", { change });
}

let launch: Promise<Catalog> | undefined;
export function scanAtLaunch() {
  return launch ??= discover({ action: "startup" });
}

export async function sharedFiles(signal: AbortSignal) {
  const response = await libraryRequest("/api/library/files", { signal });
  if (!response.ok) throw new Error("Check your device's shared folder permission.");
  const items: unknown = await response.json();
  if (!Array.isArray(items) || !items.every(isItem) || items.some(item => item.kind !== "file")) {
    throw new Error("Invalid file list.");
  }
  return items;
}

export async function readFilePreview(id: string, signal: AbortSignal) {
  const response = await libraryRequest("/api/library/files/" + encodeURIComponent(id), { signal });
  if (!response.ok) throw new Error("File unavailable. Check permissions or scan the folder again on the PC.");
  const data: unknown = await response.json();
  if (typeof data === "string") return { text: data };
  if (data && typeof data === "object" && "image" in data && typeof data.image === "string"
    && /^data:image\/(png|jpeg|webp);base64,/.test(data.image)) return { image: data.image };
  throw new Error("Preview unavailable.");
}
