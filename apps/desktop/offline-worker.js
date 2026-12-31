// Vite supplies the versioned shell. Private API responses never enter this cache.
const prefix = "linkedvault-shell-";
const shell = prefix + version;
self.addEventListener("install", event => event.waitUntil((async () => {
  const cache = await caches.open(shell);
  for (let i = 0; i < assets.length; i += 4) await cache.addAll(assets.slice(i, i + 4));
  // A missing language pack must never block reading or device search.
  await Promise.allSettled(optional.map(url => cache.add(url)));
  await self.skipWaiting();
})()));

self.addEventListener("activate", event => event.waitUntil((async () => {
  for (const key of await caches.keys()) {
    if (key.startsWith(prefix) && key !== shell) await caches.delete(key);
  }
  await self.clients.claim();
})()));

self.addEventListener("fetch", event => {
  const url = new URL(event.request.url);
  if (event.request.method !== "GET" || url.origin !== location.origin) return;
  const extra=optional.includes(url.pathname);
  if (!extra && !assets.includes(url.pathname)) return;
  event.respondWith((async () => {
    const cached = await caches.match(url.pathname, { cacheName: shell });
    if (url.pathname !== "/" && cached) return cached;
    try {
      const response=await fetch(event.request, { signal: AbortSignal.timeout(5000) });
      if (extra && response.ok) {
        const cache=await caches.open(shell);
        await cache.put(url.pathname,response.clone()).catch(()=>{});
      }
      return response;
    }
    catch (error) { if (cached) return cached; throw error; }
  })());
});
