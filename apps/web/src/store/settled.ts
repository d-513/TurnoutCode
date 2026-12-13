// Settled chats: a client-side "done, hide from the sidebar" flag per chat (block id).
// Persisted in localStorage (`turnout.settled.v1`, JSON array of ids) with an in-memory listener
// set so every mounted component (sidebar, session header, branch graph) updates immediately.
// SHARED CONTRACT (Team 1 sidebar + Team 2 graph) — additive changes only.
import { useCallback, useSyncExternalStore } from "react";

const KEY = "turnout.settled.v1";

function read(): Set<string> {
  try {
    const raw = localStorage.getItem(KEY);
    const arr: unknown = raw ? JSON.parse(raw) : [];
    return new Set(Array.isArray(arr) ? arr.filter((x): x is string => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}

// Immutable snapshot: replaced (never mutated) on every change so useSyncExternalStore sees a new ref.
let snapshot: Set<string> = read();
const listeners = new Set<() => void>();

function commit(next: Set<string>) {
  snapshot = next;
  try {
    if (next.size) localStorage.setItem(KEY, JSON.stringify([...next]));
    else localStorage.removeItem(KEY);
  } catch {
    /* storage unavailable — keep in-memory state */
  }
  listeners.forEach((l) => l());
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

// Other tabs / windows (PWA + desktop sharing an origin).
if (typeof window !== "undefined") {
  window.addEventListener("storage", (e) => {
    if (e.key !== KEY && e.key !== null) return;
    snapshot = read();
    listeners.forEach((l) => l());
  });
}

export function getSettledIds(): Set<string> {
  return snapshot;
}

export function isSettled(id: string): boolean {
  return snapshot.has(id);
}

export function settleChat(id: string): void {
  if (snapshot.has(id)) return;
  const next = new Set(snapshot);
  next.add(id);
  commit(next);
}

export function unsettleChat(id: string): void {
  if (!snapshot.has(id)) return;
  const next = new Set(snapshot);
  next.delete(id);
  commit(next);
}

export function toggleSettled(id: string): void {
  if (snapshot.has(id)) unsettleChat(id);
  else settleChat(id);
}

/** Clears every settled flag (tests, "reset"). */
export function clearSettled(): void {
  commit(new Set());
}

export function useSettled(): {
  settled: Set<string>;
  isSettled: (id: string) => boolean;
  settle: (id: string) => void;
  unsettle: (id: string) => void;
  toggle: (id: string) => void;
} {
  const settled = useSyncExternalStore(subscribe, getSettledIds, getSettledIds);
  const has = useCallback((id: string) => settled.has(id), [settled]);
  return { settled, isSettled: has, settle: settleChat, unsettle: unsettleChat, toggle: toggleSettled };
}
