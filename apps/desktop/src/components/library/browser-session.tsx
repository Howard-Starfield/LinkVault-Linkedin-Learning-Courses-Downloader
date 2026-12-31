import { forgetOffline, localPage, offline } from "./offline";
import { useEffect, useState, type ComponentProps } from "react";

export let requestedBookmark:string|undefined;
function sessionToken() {
  if (location.protocol !== "http:" || location.hostname !== "127.0.0.1" || "__TAURI_INTERNALS__" in window) return null;
  const key = "library.session";
  const match = /^#session=([\w-]{43})(?:&bookmark=(library\.moment\.[a-f0-9]{64}))?$/.exec(location.hash);
  const token = match?.[1];
  requestedBookmark = match?.[2];
  if (token) history.replaceState(null, "", location.pathname);
  try {
    if (token) sessionStorage.setItem(key, token);
    return token ?? sessionStorage.getItem(key);
  } catch { return token ?? null; }
}

const token = sessionToken();
export const pcBrowser = !!token;
export const homeNetwork = location.protocol === "https:" && !("__TAURI_INTERNALS__" in window);
export class PairingRequired extends Error {}
export function invitationCode(value: string) {
  const prefix = location.origin + "/#pair=";
  if (!homeNetwork || !value.startsWith(prefix)) return undefined;
  const token = value.slice(prefix.length);
  return /^[\w-]{43}$/.test(token) ? token : undefined;
}
export const invitation = invitationCode(location.href);
export const windowsSetup = homeNetwork && location.hash === "#windows-setup";
if (invitation || windowsSetup) history.replaceState(null, "", location.pathname);

export async function libraryRequest(path: string, options?: RequestInit) {
  const headers = new Headers(options?.headers);
  if (token) headers.set("Authorization", "Bearer " + token);
  // Inheriting the page's no-referrer policy can serialize Origin as "null"
  // for POST/PUT. Keep the exact-origin check and send only the host root.
  const result = await fetch(path, {
    ...options, headers, mode: "same-origin", credentials: homeNetwork ? "same-origin" : "omit",
    ...(homeNetwork && options?.method && options.method !== "GET"
      ? { referrer: location.origin + "/", referrerPolicy: "same-origin" as const } : {}),
    cache: "no-store", redirect: "error"
  });
  if (homeNetwork && result.status === 403 && path.startsWith("/api/library/editions/")) {
    if (path.endsWith("/clippings")) return result;
    if (!path.endsWith("/sync")) await forgetOffline();
    location.reload();
  }
  if (homeNetwork && result.status === 401) {
    await forgetOffline();
    if (path !== "/api/library/home") location.reload();
    throw new PairingRequired();
  }
  return result;
}

const loading = new Map<string, Promise<Blob>>();
export function pageBlob(src: string, signal?: AbortSignal) {
  const existing = loading.get(src);
  if (existing) return existing;
  async function load() {
    const local = await localPage(src).catch(() => undefined);
    if (local) return local;
    const response = await libraryRequest(src, { signal: offline() ? AbortSignal.timeout(30000) : signal });
    if (!response.ok) throw new Error("Image unavailable");
    const blob = await response.blob();
    if (!blob.size || !blob.type.startsWith("image/")) throw new Error("Invalid image");
    return blob;
  }
  if (!offline()) return load();
  const promise = load().finally(() => loading.delete(src));
  loading.set(src, promise);
  return promise;
}

// Keep the credential out of media URLs and release full-size pages on unmount.
export function LibraryImage({ src, ...props }: ComponentProps<"img">) {
  const [objectUrl, setObjectUrl] = useState<string>();
  useEffect(() => {
    if ((!token && !homeNetwork) || !src) return;
    const controller = new AbortController();
    let url: string | undefined;
    setObjectUrl(undefined);
    pageBlob(src, controller.signal).then(blob => {
      if (!controller.signal.aborted) {
        url = URL.createObjectURL(blob);
        setObjectUrl(url);
      }
    }).catch(() => {
      // Use the same image error path and retry controls as a native load.
      if (!controller.signal.aborted) setObjectUrl("data:,");
    });
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [src]);
  return <img {...props} src={token || homeNetwork ? objectUrl : src}/>;
}
