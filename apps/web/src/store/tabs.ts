// The open tabs of each project (`lib/tabs.ts` has the rules), kept in localStorage per project
// (`turnout.tabs.<project>`: the tabs, their order and the active one) so a reload brings them back.
import { useSyncExternalStore } from "react";
import { EMPTY_STRIP, parseStrip, type Strip } from "../lib/tabs";

const PREFIX = "turnout.tabs.";
const strips = new Map<string, Strip>();
const listeners = new Set<() => void>();
/** Set by `handOverTab`: the next place opened takes the active tab's place. */
let handing = false;

export function getStrip(projectId: string): Strip {
  let s = strips.get(projectId);
  if (!s) {
    try {
      s = parseStrip(localStorage.getItem(PREFIX + projectId));
    } catch {
      s = EMPTY_STRIP;
    }
    strips.set(projectId, s);
  }
  return s;
}

export function setStrip(projectId: string, next: Strip) {
  if (getStrip(projectId) === next) return;
  strips.set(projectId, next);
  try {
    if (next.tabs.length) localStorage.setItem(PREFIX + projectId, JSON.stringify(next));
    else localStorage.removeItem(PREFIX + projectId);
  } catch {
    /* storage unavailable: kept in memory */
  }
  listeners.forEach((l) => l());
}

export function updateStrip(projectId: string, f: (s: Strip) => Strip) {
  setStrip(projectId, f(getStrip(projectId)));
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

export function useStrip(projectId: string | undefined): Strip {
  return useSyncExternalStore(subscribe, () => (projectId ? getStrip(projectId) : EMPTY_STRIP));
}

/** The page is about to become another place in the same tab: a new chat that was just sent, a screen put beside its chat. */
export function handOverTab() {
  handing = true;
}

/** Whether a hand-over was asked for since the last place opened (and forget it). */
export function takeHandOver(): boolean {
  const h = handing;
  handing = false;
  return h;
}

/** For tests. */
export function resetTabs() {
  strips.clear();
  handing = false;
  listeners.forEach((l) => l());
}
