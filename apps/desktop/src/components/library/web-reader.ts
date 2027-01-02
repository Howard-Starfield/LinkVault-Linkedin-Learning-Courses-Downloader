import { cached } from "./offline";
import type { NewspaperReaderPage, NewspaperReadingProgress } from "../newspaper/newspaper-api";
import { libraryRequest } from "./browser-session";

export const editionUrl = (id: string) => "/api/library/editions/" + encodeURIComponent(id);
async function request(path: string, options?: RequestInit): Promise<unknown> {
  const response = await libraryRequest(path, options);
  if (!response.ok) throw new Error("Edition unavailable");
  return response.json();
}

export async function webManifest(jobId: string): Promise<NewspaperReaderPage[]> {
  const saved = cached(jobId);
  return fetchManifest(jobId, saved ? AbortSignal.timeout(5000) : undefined).catch(error => {
    if (saved && (error instanceof TypeError || error?.name === "TimeoutError")) return saved.pages;
    throw error;
  });
}

// Sync recovery must never use an offline copy to decide which pages still exist.
export async function fetchManifest(jobId: string, signal?: AbortSignal): Promise<NewspaperReaderPage[]> {
  const base = editionUrl(jobId);
  const data = await request(base + "/pages", { signal });
  if (!Array.isArray(data)) throw new Error("Invalid edition");
  return data.map((row: unknown, canonicalIndex) => {
    if (row && typeof row === "object" && "id" in row && typeof row.id === "string"
      && "pageNumber" in row && typeof row.pageNumber === "string"
      && "mediaVersion" in row && typeof row.mediaVersion === "number"
      && "status" in row && typeof row.status === "string") {
      return {
        jobId, canonicalIndex, id: row.id, pageNumber: row.pageNumber, status: row.status, mediaVersion: row.mediaVersion,
        sectionName: "sectionName" in row && typeof row.sectionName==="string" ? row.sectionName : null,
        mediaUrl: row.status === "completed" ? base + "/pages/" + encodeURIComponent(row.id) + "?v=" + row.mediaVersion : null,
        pixelWidth: "pixelWidth" in row && typeof row.pixelWidth === "number" ? row.pixelWidth : null,
        pixelHeight: "pixelHeight" in row && typeof row.pixelHeight === "number" ? row.pixelHeight : null
      };
    }
    throw new Error("Invalid newspaper page");
  });
}

export async function saveWebProgress(jobId: string, pageId: string): Promise<NewspaperReadingProgress> {
  const data = await request(editionUrl(jobId) + "/progress", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ pageId })
  });
  return parseProgress(jobId, data);
}

export function parseProgress(jobId: string, data: unknown): NewspaperReadingProgress {
  if (data && typeof data === "object" && "lastPageId" in data && typeof data.lastPageId === "string"
    && "lastPageIndex" in data && typeof data.lastPageIndex === "number"
    && "furthestPageIndex" in data && typeof data.furthestPageIndex === "number"
    && "readPageCount" in data && typeof data.readPageCount === "number"
    && "updatedAt" in data && typeof data.updatedAt === "number") {
    return { jobId, lastPageId: data.lastPageId, lastPageIndex: data.lastPageIndex,
      furthestPageIndex: data.furthestPageIndex, readPageCount: data.readPageCount, updatedAt: data.updatedAt };
  }
  throw new Error("Reading progress was not confirmed");
}
