// A phone keeps an installed app open for days, and the Hub is updated from main meanwhile: nothing is kept
// compatible, so a page from before would talk to a Hub that changed under it. When the app comes back to the
// front, or the Hub comes back, it asks for the start page (never cached, see public/sw.js) and reloads if that
// starts another build. Drafts are kept (features/blocks/drafts.ts), so nothing written is lost; while a field
// has the focus it waits for the next time.
import { typesText } from "./viewport";

/** The script a start page starts with (`/assets/index-<hash>.js`), or null. */
export function entryScript(html: string): string | null {
  return /<script\b[^>]*\bsrc="(\/assets\/[^"]+\.js)"/.exec(html)?.[1] ?? null;
}

/** Whether the start page served now starts another build than the one running (`current`, a path). */
export async function newBuild(current: string | null, fetchHtml: () => Promise<string>): Promise<boolean> {
  if (!current) return false;
  const next = entryScript(await fetchHtml().catch(() => ""));
  return !!next && next !== current;
}

const EVERY_MS = 60_000;

/** Reloads onto a new build when the app is back in front (`visibilitychange`) or `onBack` fires. */
export function reloadOnNewBuild(onBack: (f: () => void) => () => void): () => void {
  const src = document.querySelector<HTMLScriptElement>('script[type="module"][src*="/assets/"]')?.src;
  const current = src ? new URL(src, location.href).pathname : null;
  let last = Date.now();
  const check = async () => {
    if (document.visibilityState !== "visible" || Date.now() - last < EVERY_MS) return;
    last = Date.now();
    const fetchHtml = async () => (await fetch("/index.html", { cache: "no-store" })).text();
    if ((await newBuild(current, fetchHtml)) && !typesText(document.activeElement)) location.reload();
  };
  const onVisible = () => void check();
  document.addEventListener("visibilitychange", onVisible);
  const stop = onBack(onVisible);
  return () => {
    document.removeEventListener("visibilitychange", onVisible);
    stop();
  };
}
