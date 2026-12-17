// The last answer of each Hub GET this device saw, kept in IndexedDB, so the UI has something
// true-as-of-then to show when the Hub can't be reached. Written by `client.ts` after every
// successful GET, read by `offline.ts`. Cleared on sign-out. OWNER: W5.
//
// A chat's events arrive in pages (`after_seq`): they are kept as one list per chat.
import type { SessionEvent } from "../bindings";

export type Saved = { value: unknown; at: number };

interface Backend {
  get(key: string): Promise<Saved | undefined>;
  put(key: string, saved: Saved): Promise<void>;
  clear(): Promise<void>;
}

function memory(): Backend {
  const m = new Map<string, Saved>();
  return {
    get: async (k) => m.get(k),
    put: async (k, v) => void m.set(k, v),
    clear: async () => m.clear(),
  };
}

const DB = "turnout-offline";
const STORE = "answers";

function indexed(): Backend {
  let opened: Promise<IDBDatabase> | null = null;
  const db = () =>
    (opened ??= new Promise<IDBDatabase>((resolve, reject) => {
      const req = indexedDB.open(DB, 1);
      req.onupgradeneeded = () => req.result.createObjectStore(STORE);
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    }));
  const run = <T,>(mode: IDBTransactionMode, f: (s: IDBObjectStore) => IDBRequest<T>) =>
    db().then(
      (d) =>
        new Promise<T>((resolve, reject) => {
          const r = f(d.transaction(STORE, mode).objectStore(STORE));
          r.onsuccess = () => resolve(r.result);
          r.onerror = () => reject(r.error);
        }),
    );
  return {
    get: (k) => run<Saved | undefined>("readonly", (s) => s.get(k) as IDBRequest<Saved | undefined>),
    put: (k, v) => run("readwrite", (s) => s.put(v, k)).then(() => {}),
    clear: () => run("readwrite", (s) => s.clear()).then(() => {}),
  };
}

let backend: Backend = typeof indexedDB === "undefined" ? memory() : indexed();

const EVENTS = /^(\/blocks\/[^/?]+\/events)(?:\?|$)/;

/** Where an answer is kept: the path with its query, except a chat's events (one list). */
export function keyOf(path: string): string {
  return EVENTS.exec(path)?.[1] ?? path;
}

/** Events kept so far plus a newly loaded page, by id, in seq order. */
export function mergeEventPages(kept: SessionEvent[] | undefined, page: SessionEvent[]): SessionEvent[] {
  const byId = new Map((kept ?? []).map((e) => [e.id, e]));
  for (const e of page) byId.set(e.id, e);
  return [...byId.values()].sort((a, b) => a.seq - b.seq);
}

/** Never kept: answers that only make sense live. */
const LIVE = ["/health", "/voice", "/branch-sync", "/nodes/links"];

/** Saves run one after the other: pages of one chat's events are merged into what is kept. */
let queue: Promise<void> = Promise.resolve();

export function save(path: string, value: unknown): Promise<void> {
  if (LIVE.some((p) => path.includes(p))) return Promise.resolve();
  queue = queue.then(() => write(path, value));
  return queue;
}

async function write(path: string, value: unknown): Promise<void> {
  const key = keyOf(path);
  try {
    if (EVENTS.test(path)) {
      const kept = (await backend.get(key))?.value as SessionEvent[] | undefined;
      // A page without `after_seq` is the whole conversation: it replaces what was kept.
      const whole = !path.includes("after_seq=");
      value = whole ? value : mergeEventPages(kept, value as SessionEvent[]);
    }
    await backend.put(key, { value, at: Date.now() });
  } catch {
    /* full or unavailable: it is only a copy */
  }
}

export async function saved(path: string): Promise<Saved | undefined> {
  try {
    const s = await backend.get(keyOf(path));
    if (!s || !EVENTS.test(path)) return s;
    // `after_seq=N`: only what came after.
    const after = Number(new URLSearchParams(path.split("?")[1] ?? "").get("after_seq") ?? 0);
    return { ...s, value: (s.value as SessionEvent[]).filter((e) => e.seq > after) };
  } catch {
    return undefined;
  }
}

export function forgetAll(): Promise<void> {
  return backend.clear().catch(() => {});
}

/** Tests: a fresh in-memory store. */
export function resetSnapshots() {
  backend = memory();
}
