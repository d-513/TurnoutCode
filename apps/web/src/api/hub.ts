// Where the Hub is and whether it answers. The one place that knows; `client.ts` asks it before
// every request and tells it how each went. OWNER: W5.
//
// * Address: the page's own origin in a browser (the Hub serves the UI) and with the Vite dev
//   server; in the desktop app's bundled UI (`tauri://localhost`) the Hub this computer is set
//   up for, cross-origin (`hub_address`, Settings → This computer).
// * Link: `online` after any answer, `offline` after a request could not reach it. While offline a
//   quiet ping retries in the background (3 s, slowing to 30 s); when it answers, everybody who
//   asked with `onHubBack` reloads, no page reload.
import { useSyncExternalStore } from "react";
import { createStore } from "../store/store";
import { hubAddress, isTauri } from "../lib/tauri";

export type HubState = "unknown" | "online" | "offline";

/** Why a control is greyed while the Hub can't be reached. */
export const NEEDS_HUB = "Needs the Hub, which can't be reached right now.";
export type HubLink = {
  state: HubState;
  /** Last time the Hub answered (this device, survives reloads); `null`: never. */
  seen: number | null;
  /** Base URL of the Hub without a trailing slash; `""` = this page's origin. */
  base: string;
};

const SEEN_KEY = "turnout.hub.seen";
const MIN_RETRY = 3_000;
const MAX_RETRY = 30_000;

function storedSeen(): number | null {
  try {
    const v = Number(localStorage.getItem(SEEN_KEY));
    return Number.isFinite(v) && v > 0 ? v : null;
  } catch {
    return null;
  }
}

export const hubLink = createStore<HubLink>({ state: "unknown", seen: storedSeen(), base: "" });

export function useHubLink(): HubLink {
  return useSyncExternalStore(hubLink.subscribe, hubLink.get, hubLink.get);
}

/** `true` while the Hub is known to be unreachable. */
export const hubOffline = () => hubLink.get().state === "offline";

let pretend: boolean | null = null;

/** The desktop app's bundled UI, which can read this computer's folders and chats (`offline.ts`). */
export const onThisComputer = () => isTauri() && bundled();

/** The UI runs from files in the desktop app, not from the Hub. */
export function bundled(loc: Pick<Location, "protocol" | "hostname"> = location): boolean {
  return pretend ?? (loc.protocol === "tauri:" || loc.hostname === "tauri.localhost");
}

/** Tests: behave as the desktop app's bundled UI (`null`: look at the page's address). */
export function pretendBundled(on: boolean | null) {
  pretend = on;
}

/** Full URL of a Hub path (`/api/v1/…`). */
export function hubUrl(path: string): string {
  return `${hubLink.get().base}${path}`;
}

let ready: Promise<void> | null = null;

/** Find out where the Hub is. Idempotent; requests wait for it. */
export function locateHub(): Promise<void> {
  ready ??= (async () => {
    if (!isTauri() || !bundled()) return;
    const base = await hubAddress().catch(() => "http://127.0.0.1:7878");
    hubLink.set((l) => ({ ...l, base: base.replace(/\/+$/, "") }));
  })();
  return ready;
}

/** The address changed (Settings → This computer, sign-in): ask again and try it. */
export function relocateHub(): Promise<void> {
  ready = null;
  return locateHub().then(() => void ping());
}

const backListeners = new Set<() => void>();
/** Called each time the Hub answers again after being offline. Returns unsubscribe. */
export function onHubBack(l: () => void): () => void {
  backListeners.add(l);
  return () => backListeners.delete(l);
}

export function markOnline() {
  const now = Date.now();
  const was = hubLink.get().state;
  try {
    localStorage.setItem(SEEN_KEY, String(now));
  } catch {
    /* private mode */
  }
  hubLink.set((l) => (l.state === "online" && now - (l.seen ?? 0) < 5_000 ? l : { ...l, state: "online", seen: now }));
  stopRetrying();
  if (was === "offline") backListeners.forEach((l) => l());
}

export function markOffline() {
  if (hubLink.get().state !== "offline") hubLink.set((l) => ({ ...l, state: "offline" }));
  retrySoon();
}

let timer: ReturnType<typeof setTimeout> | null = null;
let delay = MIN_RETRY;

function retrySoon() {
  if (timer) return;
  timer = setTimeout(() => {
    timer = null;
    void ping().then((ok) => {
      if (ok) return;
      delay = Math.min(MAX_RETRY, delay * 2);
      retrySoon();
    });
  }, delay);
}

function stopRetrying() {
  if (timer) clearTimeout(timer);
  timer = null;
  delay = MIN_RETRY;
}

/** Ask the Hub's health route now. Any HTTP answer counts as reachable. */
export async function ping(): Promise<boolean> {
  await locateHub();
  try {
    await fetch(hubUrl("/api/v1/health"), { cache: "no-store" });
    markOnline();
    return true;
  } catch {
    if (hubLink.get().state !== "offline") hubLink.set((l) => ({ ...l, state: "offline" }));
    return false;
  }
}

/** "Try now" in the offline note. */
export function retryNow() {
  stopRetrying();
  void ping().then((ok) => !ok && retrySoon());
}

// Re-probe immediately when a mobile device regains connectivity or resumes from background while offline.
if (typeof window !== "undefined") {
  window.addEventListener("online", () => {
    if (hubOffline()) retryNow();
  });
}
if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible" && hubOffline()) retryNow();
  });
}

/** A fetch that never reached a server (refused, no route, DNS, CORS), as opposed to an HTTP error. */
export function unreachable(e: unknown): boolean {
  return e instanceof TypeError;
}

/** Tests. */
export function resetHubLink(state: HubState = "unknown") {
  stopRetrying();
  pretend = null;
  ready = null;
  hubLink.set({ state, seen: null, base: "" });
}
