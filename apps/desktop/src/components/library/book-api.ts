import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import type { Item } from "./home-api";

export type Book = Pick<Item, "id" | "title" | "ocrMatch" | "place" | "find" | "annotation"> & { target?:string|null; fileType: "pdf" | "epub" | "mobi" | "azw3" };
export type Place = { position: number; block: number; offset: number };
export type Places = {
  offer?: { event: string; place: Place } | null;
  last: Place | null; furthest: Place | null; total: number; revision: number; bookmarks: Place[]; conflict: boolean;
};
export type Merge = { action:"merge"; event:string; revision:number; total:number;
  last:Place | null; furthest:Place | null; add:Place[]; remove:Place[] };
export type Edit = { action:"resolve"; event:string; accept:boolean } | { action: "progress"; place: Place; total: number; revision: number }
  | { action: "bookmark"; place: Place; add: boolean };

export function isBookType(value: unknown): value is Book["fileType"] {
  return value === "pdf" || value === "epub" || value === "mobi" || value === "azw3";
}
export function isBook(item: Item): item is Item & Book {
  return item.kind === "file" && isBookType(item.fileType);
}

export function validPlace(value: unknown): value is Place {
  if (!value || typeof value !== "object") return false;
  const p = value as Record<string,unknown>;
  return [p.position,p.block,p.offset].every(n => typeof n === "number" && Number.isSafeInteger(n) && n >= 0)
    && typeof p.position === "number" && p.position > 0;
}

const path = (id: string) => "/api/library/books/" + encodeURIComponent(id);
export async function openBook(id: string, signal: AbortSignal) {
  if (isTauriRuntime()) {
    const bytes = await invoke<unknown>("open_library_book", { id });
    if (bytes instanceof ArrayBuffer) return new Blob([bytes]);
    throw new Error("Invalid book data.");
  }
  const response = await libraryRequest(path(id), { signal });
  if (!response.ok) throw new Error("Book unavailable.");
  return response.blob();
}

export async function bookPlaces(id: string, edit: Edit | Merge | null = null, signal?: AbortSignal): Promise<Places> {
  let result: unknown;
  if (isTauriRuntime()) result = await invoke<unknown>("book_places", { id, edit });
  else {
    const response = await libraryRequest(path(id) + "/places", edit ? {
      method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(edit), keepalive: edit.action !== "merge", signal: AbortSignal.timeout(6000)
    } : { signal });
    if (!response.ok) throw new Error("Reading places unavailable.");
    result = await response.json();
  }
  if (result && typeof result === "object") {
    const {last,furthest,total,revision,bookmarks,conflict,offer} = result as Record<string,unknown>;
    if ((last === null || validPlace(last)) && (furthest === null || validPlace(furthest))
      && typeof revision === "number" && Number.isSafeInteger(revision) && typeof total === "number"
      && Array.isArray(bookmarks) && bookmarks.every(validPlace) && typeof conflict === "boolean") {
      if (offer == null) return {last,furthest,total,revision,bookmarks,conflict};
      if (typeof offer === "object" && "event" in offer && typeof offer.event === "string"
          && "place" in offer && validPlace(offer.place)) {
        return {last,furthest,total,revision,bookmarks,conflict,offer:{event:offer.event,place:offer.place}};
      }
    }
  }
  throw new Error("Invalid reading places.");
}
