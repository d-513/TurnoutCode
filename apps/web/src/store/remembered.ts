// Where you were: per project, each branch's last place, chat and Code file (`lib/places.ts` has the rules), kept in
// localStorage (`turnout.places.<project>`), and the last place inside a project (`turnout.places.last`), which
// Settings and Nodes offer to go back to.
import { useSyncExternalStore } from "react";
import { EMPTY_MEMORY, parseMemory, type ProjectMemory } from "../lib/places";

const PREFIX = "turnout.places.";
const LAST = "turnout.places.last";
const mems = new Map<string, ProjectMemory>();
const listeners = new Set<() => void>();
let last: string | null | undefined;

export function getMemory(projectId: string): ProjectMemory {
  let m = mems.get(projectId);
  if (!m) {
    try {
      m = parseMemory(localStorage.getItem(PREFIX + projectId));
    } catch {
      m = EMPTY_MEMORY;
    }
    mems.set(projectId, m);
  }
  return m;
}

export function updateMemory(projectId: string, f: (m: ProjectMemory) => ProjectMemory) {
  const was = getMemory(projectId);
  const next = f(was);
  if (next === was) return;
  mems.set(projectId, next);
  try {
    localStorage.setItem(PREFIX + projectId, JSON.stringify(next));
  } catch {
    /* kept in memory */
  }
  listeners.forEach((l) => l());
}

/** The address you were at last inside a project (for "back to" on Settings and Nodes). */
export function lastInside(): string | null {
  if (last === undefined) {
    try {
      last = localStorage.getItem(LAST);
    } catch {
      last = null;
    }
  }
  return last;
}

export function setLastInside(hash: string) {
  if (lastInside() === hash) return;
  last = hash;
  try {
    localStorage.setItem(LAST, hash);
  } catch {
    /* kept in memory */
  }
  listeners.forEach((l) => l());
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

export function useMemory(projectId: string | undefined): ProjectMemory {
  return useSyncExternalStore(subscribe, () => (projectId ? getMemory(projectId) : EMPTY_MEMORY));
}

export function useLastInside(): string | null {
  return useSyncExternalStore(subscribe, lastInside);
}

/** For tests. */
export function resetRemembered() {
  mems.clear();
  last = undefined;
  listeners.forEach((l) => l());
}
