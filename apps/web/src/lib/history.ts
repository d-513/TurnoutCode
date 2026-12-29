// Back and forward through the app's own history (hash addresses), for the buttons in the top bar.
//
// Browsers don't say whether there is a step back or forward (the Navigation API that would is missing in WebKit,
// so in the desktop app and Safari). So every history entry the app makes is stamped with its place
// (`history.state.turnout`), and the furthest place is kept for the tab (sessionStorage): an entry without a stamp
// is a new step after the current one, a stamped one is a step back or forward to it. Replacing an address goes
// through `replaceHash`, which keeps the stamp.
import { useSyncExternalStore } from "react";

const KEY = "turnout.history.end";

type Stamp = { turnout: number };

const stampOf = (state: unknown): number | null =>
  state && typeof state === "object" && typeof (state as Stamp).turnout === "number" ? (state as Stamp).turnout : null;

let at = 0;
let end = 0;
const listeners = new Set<() => void>();
let snapshot = { back: false, forward: false };

function publish() {
  const next = { back: at > 0, forward: at < end };
  if (next.back === snapshot.back && next.forward === snapshot.forward) return;
  snapshot = next;
  for (const l of listeners) l();
}

function saveEnd() {
  try {
    sessionStorage.setItem(KEY, String(end));
  } catch {
    /* storage unavailable */
  }
}

function stamp(n: number) {
  history.replaceState({ ...(history.state && typeof history.state === "object" ? history.state : {}), turnout: n }, "", location.href);
}

/** Where we are after the address changed: a step we know (back, forward) or a new one after the current. */
export function onAddressChange() {
  const known = stampOf(history.state);
  if (known !== null) {
    at = known;
    if (at > end) end = at;
  } else {
    at += 1;
    end = at;
    stamp(at);
  }
  saveEnd();
  publish();
}

function readEnd(): number {
  try {
    return Number(sessionStorage.getItem(KEY));
  } catch {
    return NaN;
  }
}

let started = false;
/** Start following the history: once, before the first render. */
export function startHistory() {
  if (started || typeof window === "undefined") return;
  started = true;
  const known = stampOf(history.state);
  // After iOS kills and relaunches a suspended PWA, history.length can be 1 even if state survived:
  // never show a phantom Back button when there is no prior entry to go back to.
  if (known === null || history.length <= 1) {
    at = 0;
    end = 0;
    stamp(0);
  } else {
    at = known;
    const saved = readEnd();
    end = Number.isFinite(saved) && saved >= at ? saved : at;
  }
  saveEnd();
  snapshot = { back: at > 0, forward: at < end };
  window.addEventListener("hashchange", onAddressChange);
}

/** The same page at another address, without a step in the history (Back skips it). */
export function replaceHash(hash: string) {
  if (location.hash === hash) return;
  history.replaceState({ ...(history.state && typeof history.state === "object" ? history.state : {}), turnout: at }, "", hash);
  window.dispatchEvent(new HashChangeEvent("hashchange"));
}

export const goBack = () => {
  if (snapshot.back) history.back();
};
export const goForward = () => {
  if (snapshot.forward) history.forward();
};

function subscribe(cb: () => void) {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

/** Whether there is a step back and forward. */
export function useHistorySteps(): { back: boolean; forward: boolean } {
  return useSyncExternalStore(subscribe, () => snapshot);
}

/** Alt+←/→ (Cmd+[ and Cmd+] on a Mac) and a mouse's back and forward buttons; WebKit in the desktop app has neither. */
export function historyKeys(): () => void {
  const onKey = (e: KeyboardEvent) => {
    const t = e.target instanceof HTMLElement ? e.target : null;
    const typing = !!t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName) || !!t.closest(".xterm,.cm-editor"));
    const back = (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && e.key === "ArrowLeft") || (e.metaKey && !e.altKey && !e.ctrlKey && e.key === "[");
    const forward = (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && e.key === "ArrowRight") || (e.metaKey && !e.altKey && !e.ctrlKey && e.key === "]");
    // Alt+arrows move by words in a text field: leave them there.
    if (typing && e.altKey) return;
    if (!back && !forward) return;
    e.preventDefault();
    if (back) goBack();
    else goForward();
  };
  // Buttons 3 and 4 are the mouse's back and forward. Taken on mouseup (and their default refused on mousedown),
  // so the browser doesn't go a step too.
  const onDown = (e: MouseEvent) => {
    if (e.button === 3 || e.button === 4) e.preventDefault();
  };
  const onUp = (e: MouseEvent) => {
    if (e.button !== 3 && e.button !== 4) return;
    e.preventDefault();
    if (e.button === 3) goBack();
    else goForward();
  };
  window.addEventListener("keydown", onKey);
  window.addEventListener("mousedown", onDown);
  window.addEventListener("mouseup", onUp);
  return () => {
    window.removeEventListener("keydown", onKey);
    window.removeEventListener("mousedown", onDown);
    window.removeEventListener("mouseup", onUp);
  };
}

/** For tests: forget everything. */
export function resetHistoryForTests() {
  started = false;
  at = 0;
  end = 0;
  snapshot = { back: false, forward: false };
  window.removeEventListener("hashchange", onAddressChange);
}
