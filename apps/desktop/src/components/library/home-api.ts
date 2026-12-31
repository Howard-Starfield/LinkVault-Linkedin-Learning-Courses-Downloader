import { invoke } from "@tauri-apps/api/core";
import { authorizeOffline, checkBookAccess, cached, localPage, offlineHome } from "./offline";
import { sharedFiles } from "./discovery-api";
import { homeNetwork, libraryRequest } from "./browser-session";
import { editionUrl } from "./web-reader";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import type { Place } from "./book-api";

export const sectionLabels = {
  newspapers: "Newspapers", continue: "Continue", recent: "Recently added",
  courses: "Courses", videos: "Videos", collections: "Collections"
};
export type Section = keyof typeof sectionLabels;
export const defaults = Object.keys(sectionLabels) as Section[];
export const sources = {
  newspaper: "World Journal", linkedin: "LinkedIn Learning", coursera: "Coursera",
  youtube: "YouTube", clipping: "Clippings", file: "Local file"
};
export type Item = {
  id: string;
  ocrMatch?: string;
  place?: Place;
  annotation?: string;
  at?: number;
  draft?: string;
  find?: string;
  kind: keyof typeof sources;
  fileType?: "media" | "text" | "image" | "other" | "pdf" | "epub" | "mobi" | "azw3";
  title: string;
  titleZh?: string;
  added: number;
  resumed: number | null;
  position: number | null;
  total: number | null;
  issue: string | null;
  partial: boolean;
  target: string | null;
};

export const permissionLabels = {
  newspapers: "Read newspapers", progress: "Sync reading and playback progress",
  courses: "Browse courses", videos: "Browse YouTube videos", clippings: "See clipping titles",
  clippingNotes: "Read saved newspaper clipping notes in Notebook",
  files: "Browse files in shared folders",
  books: "Read shared PDFs and ebooks (allows full file access)",
  annotations: "Read and edit book highlights, notes and clips",
  paperNotes: "Read and edit newspaper text highlights, notes and clips",
  searchContent: "Search downloaded text, read allowed note excerpts and view shared documents and images",
  saveOcr: "Save and replace recognized page text for library search",
  collections: "Browse shared collections, rules and tags",
  manageCollections: "Manage shared collections and tags for everyone",
  createClippings: "Create newspaper clippings with notes and labels",
  playback: "Play videos in allowed shelves",
  mediaNotes: "Read and edit timestamp bookmarks and their notes for playable media",
  layout: "Change the shared Home layout",
  downloads: "Add and manage downloads across all providers"
};
export type Permissions = Record<keyof typeof permissionLabels, boolean>;
export type Device = { id: string; name: string; expires: number; permissions: Permissions };
export type NetworkStatus = {
  adapters: { name: string; ip: string }[];
  origin: string | null;
  address: string | null;
  expires: number | null;
  fingerprint: string | null;
  setupSha256?: string;
  setupUntil?: number;
  invite: { code: string; qr: string; expires: number; full: boolean; attempts: number } | null;
  devices: Device[];
};
export type NetworkChange =
  | { action: "status" | "stop" | "cancel" | "export" | "windowsSetup" | "shareSetup" | "stopSetup" }
  | { action: "invite"; full: boolean }
  | { action: "start" | "reset"; ip: string }
  | { action: "update"; id: string; permissions: Permissions }
  | { action: "revoke"; id: string };

export function libraryNetwork(change: NetworkChange) {
  return invoke<NetworkStatus>("library_network", { change });
}

export type Home = { sections: Section[] | null; newspaperDays?: number; items: Item[]; permissions?: Permissions; disconnected?: boolean };
function isPermissions(value: unknown): value is Permissions {
  return !!value && typeof value === "object" &&
    Object.keys(permissionLabels).every(name => typeof (value as Record<string, unknown>)[name] === "boolean");
}
const optionalNumber = (n: unknown) => n === null || (typeof n === "number" && Number.isFinite(n) && n >= 0);
export function isItem(data: unknown): data is Item {
  if (!data || typeof data !== "object") return false;
  const row = data as Record<string, unknown>;
  if (row.kind === "file" && !["media","text","image","other","pdf","epub","mobi","azw3"].some(type => type === row.fileType)) return false;
  return typeof row.id === "string" && row.id.length > 0 && typeof row.title === "string"
    && (row.titleZh === undefined || typeof row.titleZh === "string")
    && typeof row.kind === "string" && Object.prototype.hasOwnProperty.call(sources, row.kind)
    && typeof row.added === "number" && optionalNumber(row.resumed) && optionalNumber(row.position)
    && optionalNumber(row.total) && (row.issue === null || typeof row.issue === "string")
    && typeof row.partial === "boolean" && (row.target === null || typeof row.target === "string");
}

function isLayout(value: unknown): value is Section[] {
  return Array.isArray(value) && value.length > 0 && new Set(value).size === value.length
    && value.every((key: unknown) => typeof key === "string" && Object.prototype.hasOwnProperty.call(sectionLabels, key));
}

export async function readCover(jobId: string) {
  if (isTauriRuntime()) return invoke<string>("get_newspaper_cover", { jobId });
  const first = cached(jobId)?.pages[0]?.mediaUrl;
  let blob: Blob;
  if (first && !navigator.onLine) {
    const page = await localPage(first);
    if (!page) throw new Error("Cover unavailable");
    blob = page;
  } else try {
    const response = await libraryRequest(editionUrl(jobId) + "/cover", { signal: AbortSignal.timeout(5000) });
    if (!response.ok) throw new Error("Cover unavailable");
    blob = await response.blob();
  } catch (error) {
    const local = first && unreachable(error) && await localPage(first);
    if (!local) throw error;
    blob = local;
  }
  // Like the desktop cover, share this small rendition for the lifetime of Home.
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onloadend = () => typeof reader.result === "string" ? resolve(reader.result) : reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

export function libraryBrowser(action: "open" | "stop" | "status", bookmark?:string) {
  return invoke<boolean>("library_browser", { action, bookmark:bookmark ?? null });
}

export function unreachable(error: unknown) {
  return error instanceof TypeError || (error instanceof DOMException && error.name === "TimeoutError");
}

export async function readHome(signal: AbortSignal): Promise<Home> {
  let data: unknown;
  if (isTauriRuntime()) data = await invoke<unknown>("get_library_home");
  else {
    let response;
    const request = () => libraryRequest("/api/library/home", {
      signal: homeNetwork ? AbortSignal.any([signal, AbortSignal.timeout(5000)]) : signal
    });
    try {
      response = await request();
    } catch (error) {
      if (!homeNetwork || signal.aborted || !unreachable(error)) throw error;
      try {
        return await offlineHome();
      } catch {
        // A new device has no local copy. Retry the read once so a dropped
        // first connection doesn't hide the host's pairing challenge.
        if (signal.aborted || !navigator.onLine) throw error;
        response = await request();
      }
    }
    if (!response.ok) throw new Error("Library unavailable");
    data = await response.json();
  }
  if (data && typeof data === "object" && "items" in data && Array.isArray(data.items)
    && data.items.every(isItem) && "sections" in data && (data.sections === null || isLayout(data.sections))) {
    const newspaperDays = "newspaperDays" in data ? data.newspaperDays : 3;
    if (typeof newspaperDays !== "number" || !Number.isInteger(newspaperDays) || newspaperDays < 0 || newspaperDays > 3)
      throw new Error("Invalid newspaper layout");
    const home = { items: data.items, sections: data.sections, newspaperDays };
    if ("permissions" in data) {
      if (!isPermissions(data.permissions)) throw new Error("Invalid device permissions");
      if (homeNetwork && !signal.aborted) {
        await authorizeOffline("offline" in data ? data.offline : null, data.permissions);
        await checkBookAccess(data.items, () => sharedFiles(signal));
      }
      return { ...home, permissions: data.permissions };
    }
    return home;
  }
  throw new Error("Invalid library response");
}

export async function saveSections(sections: Section[], newspaperDays: number) {
  const layout = { sections, newspaperDays };
  if (isTauriRuntime()) return invoke<void>("save_library_sections", layout);
  const result = await libraryRequest("/api/library/sections", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(layout)
  });
  if (result.status !== 204) throw new Error("Layout was not saved");
}

export function shelves(items: Item[]): Record<Section, Item[]> {
  return {
    newspapers: items.filter(item => item.kind === "newspaper")
      .sort((a, b) => (b.issue ?? "").localeCompare(a.issue ?? "")),
    continue: items.filter(item => item.resumed !== null && item.position !== null)
      .sort((a, b) => (b.resumed ?? 0) - (a.resumed ?? 0)).slice(0, 6),
    recent: [...items].sort((a,b) => b.added - a.added).slice(0, 12),
    courses: items.filter(item => item.kind === "linkedin" || item.kind === "coursera")
      .sort((a,b) => b.added - a.added).slice(0, 12),
    videos: items.filter(item => item.kind === "youtube"),
    collections: items.filter(item => item.kind === "clipping")
  };
}
