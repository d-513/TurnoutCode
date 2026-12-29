// Turnout PWA service worker: the app shell, so the UI opens without the Hub. Network first, the
// cached copy when the Hub can't be reached: online the app is always the Hub's current build (it is
// released from main without versions, and nothing is kept compatible with an older page). Never /api:
// what the Hub last said is kept by the app itself (src/api/snapshot.ts) and shown as such. Never shared
// artifact pages either: they are people's files behind a link, not the app.
const CACHE = "turnout-shell-v4";
const SHELL = ["/index.html", "/manifest.webmanifest", "/favicon.svg", "/apple-touch-icon.png", "/icon.svg", "/icon-192.png"];

/** The scripts and styles a start page loads (hashed names that change with every build). */
const assetsOf = (html) => [...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((m) => m[1]);

async function entryAssets() {
  return assetsOf(await (await fetch("/index.html", { cache: "no-store" })).text());
}

/**
 * A new build is out (the start page names other entry files): drop the old build's files, so the
 * cache holds one build and doesn't grow with every release. Files loaded later (the editor, the
 * whiteboard) are cached again when they are used.
 */
async function keepOnly(html) {
  const keep = new Set(assetsOf(html));
  if (!keep.size) return;
  const cache = await caches.open(CACHE);
  for (const req of await cache.keys()) {
    const path = new URL(req.url).pathname;
    if (path.startsWith("/assets/") && !keep.has(path)) await cache.delete(req);
  }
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
  if (
    e.request.method !== "GET" ||
    url.origin !== location.origin ||
    url.pathname.startsWith("/api/") ||
    url.pathname.startsWith("/artifacts/view/") ||
    e.request.headers.has("range")
  )
    return;
  const page = e.request.mode === "navigate" || url.pathname === "/" || url.pathname === "/index.html";
  e.respondWith(
    fetch(e.request)
      .then((res) => {
        if (res.ok && res.type === "basic") {
          const copy = res.clone();
          e.waitUntil(
            caches.open(CACHE).then(async (c) => {
              if (!page) return c.put(e.request, copy);
              // Every page of the app is the start page (hash routes): one copy, under its own name.
              // Only cache HTML that actually references Turnout's built assets so a reverse-proxy
              // login/error page can never poison the offline app shell.
              const html = await copy.text();
              const nextAssets = assetsOf(html);
              if (!nextAssets.length) return;
              const old = await c.match("/index.html", { ignoreVary: true });
              const before = old ? assetsOf(await old.text()).join() : "";
              await c.put("/index.html", new Response(html, { headers: copy.headers }));
              if (before && before !== nextAssets.join()) await keepOnly(html);
            }),
          );
        }
        return res;
      })
      // The Hub answers with `Vary: origin` (CORS) and module scripts are requested with an Origin, the
      // precached copies without one: without ignoreVary nothing would match.
      .catch(() =>
        caches
          .match(page ? "/index.html" : e.request, { ignoreVary: true })
          .then((r) => r || Response.error()),
      ),
  );
});
