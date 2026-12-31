import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import { isItem, type Item } from "./home-api";

export type Hit = { item: Item; source: string; before: string; matched: string; after: string };
export type Cursor = [number, number];
type Page = { hits: Hit[]; next: Cursor | null; skipped: number };

const count = (n: unknown) => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
function isPage(value: unknown): value is Page {
  if (!value || typeof value !== "object") return false;
  const { hits, next, skipped } = value as Record<string, unknown>;
  return count(skipped) && (next === null || (Array.isArray(next) && next.length === 2 && next.every(count)))
    && Array.isArray(hits) && hits.every((hit: unknown) => {
      if (!hit || typeof hit !== "object") return false;
      const row = hit as Record<string, unknown>;
      return isItem(row.item) && ["source", "before", "matched", "after"].every(k => typeof row[k] === "string");
    });
}

export async function searchLibrary(query: string, [offset, skip]: Cursor, signal: AbortSignal, local:boolean) {
  if (local) return (await import("./offline-search")).searchOffline(query,[offset,skip],signal);
  const request = { query, offset, skip };
  let page: unknown;
  if (isTauriRuntime()) {
    page = await invoke<unknown>("search_library", { request });
  } else {
    const response = await libraryRequest("/api/library/search", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(request), signal
    });
    if (response.status === 400) throw new Error("Use up to 12 words or quoted phrases within 160 characters.");
    if (response.status === 429) throw new Error("Another search is running. Try again shortly.");
    if (!response.ok) throw new Error("Couldn’t search the library. Check your connection to the PC.");
    page = await response.json();
  }
  if (!isPage(page)) throw new Error("Couldn’t read the search results.");
  return page;
}
