// Addresses visited lately, most recent first (at most 30), for the command palette's "Recent" (`components/Palette.tsx`).
// Kept in localStorage (`turnout.recent`). Parts of an address that only say what to do once (`attach`) are dropped.
import { useSyncExternalStore } from "react";

const KEY = "turnout.recent";
const MAX = 30;
/** Query parameters that are not where you are. */
const VOLATILE = ["attach"];

let list: string[] | null = null;
const listeners = new Set<() => void>();

function read(): string[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string").slice(0, MAX) : [];
  } catch {
    return [];
  }
}

export function getRecent(): string[] {
  return (list ??= read());
}

/** The address as kept: without volatile query parameters. */
export function cleanAddress(hash: string): string {
  const [path, search] = hash.split("?", 2);
  if (search === undefined) return path;
  const q = new URLSearchParams(search);
  for (const k of VOLATILE) q.delete(k);
  const s = q.toString();
  return s ? `${path}?${s}` : path;
}

export function recordVisit(hash: string) {
  const at = cleanAddress(hash);
  if (!at || at === "#" || at === "#/") return;
  const was = getRecent();
  if (was[0] === at) return;
  list = [at, ...was.filter((h) => h !== at)].slice(0, MAX);
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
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

export function useRecent(): string[] {
  return useSyncExternalStore(subscribe, getRecent, getRecent);
}

/** For tests. */
export function resetRecent() {
  list = null;
  listeners.forEach((l) => l());
}
