import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";
import { isItem, type Item } from "./home-api";

export const fields = {
  media: "Media type", tag: "Has tag", title: "Title contains",
  progress: "Saved progress", days: "Added in last (days)"
};
export type Field = keyof typeof fields;
export type Rule = {field: Exclude<Field, "days">; value: string} | {field: "days"; value: number};
export type Collection = {name: string; parent: string | null; any: boolean; rules: Rule[]};
type Labels = {tags: string[]; collections: string[]};
export type Entry = Item & {labels: Labels; matches: string[]};
export type Catalog = {collections: Collection[]; items: Entry[]};
export type Change =
  | {action: "create"; collection: Collection}
  | {action: "update"; before: Collection; collection: Collection}
  | {action: "delete"; before: Collection}
  | {action: "assign"; kind: Item["kind"]; id: string; before: Labels; labels: Labels};

const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object";
const names = (v: unknown): v is string[] => Array.isArray(v) && v.every(n => typeof n === "string");
function collection(v: unknown): v is Collection {
  return object(v) && typeof v.name === "string" && (v.parent === null || typeof v.parent === "string") &&
    typeof v.any === "boolean" && Array.isArray(v.rules) && v.rules.every((r: unknown) =>
      object(r) && typeof r.field === "string" && Object.prototype.hasOwnProperty.call(fields, r.field) &&
      (r.field === "days" ? typeof r.value === "number" : typeof r.value === "string"));
}
function entry(v: unknown): v is Entry {
  return object(v) && names(v.matches) && object(v.labels) && names(v.labels.tags) &&
    names(v.labels.collections) && isItem(v);
}

export async function catalog(change?: Change): Promise<Catalog> {
  let result: unknown;
  if (isTauriRuntime()) {
    result = await invoke<unknown>("library_collections", { change: change ?? null });
  } else {
    const response = await libraryRequest("/api/library/collections", {
      ...(change && {method: "PUT", headers: {"Content-Type":"application/json"}, body: JSON.stringify(change)}),
      signal: AbortSignal.timeout(30000)
    });
    if (response.status === 403) throw new Error("Check this device’s collection permissions on the PC.");
    if (!response.ok && response.status !== 409) throw new Error("Refresh Collections to check the latest changes.");
    result = await response.json();
    if (!response.ok && object(result) && typeof result.error === "string") throw new Error(result.error);
  }
  if (object(result) && Array.isArray(result.items) && result.items.every(entry)
    && Array.isArray(result.collections) && result.collections.every(collection)) {
    return {items: result.items, collections: result.collections};
  }
  throw new Error("Couldn’t load collections. Refresh to try again.");
}
