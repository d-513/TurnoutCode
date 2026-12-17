// Turnout PWA service worker: the app shell, so the UI opens without the Hub. Network first, the
// cached copy when the Hub can't be reached. Never /api: what the Hub last said is kept by the
// app itself (src/api/snapshot.ts) and shown as such.
const CACHE = "turnout-shell-v2";
const SHELL = ["/", "/index.html", "/manifest.webmanifest", "/icon.svg"];

/** The scripts and styles the start page loads (hashed names that change with every build). */
async function entryAssets() {
  const html = await (await fetch("/index.html", { cache: "no-store" })).text();
  return [...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((m) => m[1]);
}

self.addEventListener("install", (e) => {
  e.waitUntil(
    caches
      .open(CACHE)
      .then(async (c) => c.addAll([...SHELL, ...(await entryAssets().catch(() => []))]))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (e) => {
  e.waitUntil(
    caches
      .keys()
      // Only our own old shells: "transformers-cache" holds the voice model the user downloaded.
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith("turnout-shell-") && k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (e) => {
  const url = new URL(e.request.url);
  if (e.request.method !== "GET" || url.origin !== location.origin || url.pathname.startsWith("/api/")) return;
  e.respondWith(
    fetch(e.request)
      .then((res) => {
        if (res.ok) {
          const copy = res.clone();
          caches.open(CACHE).then((c) => c.put(e.request, copy));
        }
        return res;
      })
      // Pages of the app are all index.html (hash routes); anything else as it was cached. The Hub
      // answers with `Vary: origin` (CORS) and module scripts are requested with an Origin, the
      // precached copies without one: without ignoreVary nothing would match.
      .catch(() =>
        caches
          .match(e.request, { ignoreVary: true })
          .then((r) => r || (e.request.mode === "navigate" ? caches.match("/index.html", { ignoreVary: true }) : Response.error())),
      ),
  );
});
