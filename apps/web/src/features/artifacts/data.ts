// What the UI knows of each project's artifacts: the list (reloaded when the Hub announces a newer version),
// file contents by hash, the URL that serves files sandboxed, and the changes the user makes.
import { hubUrl } from "../../api/hub";
import { useEffect, useMemo, useState } from "react";
import type { Artifact, ArtifactList, ArtifactViewUrl, ProjectId } from "../../bindings";
import { api, errorMessage, HubError } from "../../api/client";
import { useApp } from "../../store/app";
import { createStore, useStore } from "../../store/store";
import { ancestors, encodePath, formatSize, isUnder, joinPath, MAX_FILE_BYTES, uniqueName } from "./files";

type Entry = {
  list: ArtifactList | null;
  error: string | null;
  /** Empty folders the user made: they exist only here until a file is put in them. */
  folders: string[];
};
const EMPTY: Entry = { list: null, error: null, folders: [] };

const projects = createStore<Record<ProjectId, Entry>>({});
const patch = (id: ProjectId, f: (e: Entry) => Partial<Entry>) => projects.set((s) => ({ ...s, [id]: { ...(s[id] ?? EMPTY), ...f(s[id] ?? EMPTY) } }));

/** One request at a time per project, then one more if something changed meanwhile. */
const loading = new Map<ProjectId, { again: boolean; done: Promise<void> }>();
export function loadArtifacts(id: ProjectId): Promise<void> {
  const busy = loading.get(id);
  if (busy) {
    busy.again = true;
    return busy.done;
  }
  const run = { again: false, done: Promise.resolve() };
  run.done = (async () => {
    try {
      do {
        run.again = false;
        const list = await api.listArtifacts(id);
        patch(id, (e) => ({ list, error: null, folders: e.folders.filter((f) => !list.files.some((a) => isUnder(a.path, f))) }));
      } while (run.again);
    } catch (e) {
      patch(id, () => ({ error: errorMessage(e) }));
    } finally {
      loading.delete(id);
    }
  })();
  loading.set(id, run);
  return run.done;
}

/** The project's artifacts, kept up to date while something shows them. */
export function useArtifacts(id: ProjectId): Entry {
  const entry = useStore(projects, (s) => s[id] ?? EMPTY);
  const announced = useApp((s) => s.artifactRevs[id] ?? 0);
  const connected = useApp((s) => s.connection === "open");
  const have = entry.list?.version ?? -1;
  useEffect(() => {
    if (have < announced || have < 0) void loadArtifacts(id);
  }, [id, announced, have]);
  // Announcements made while the stream was down were missed.
  useEffect(() => {
    if (connected && have >= 0) void loadArtifacts(id);
  }, [id, connected]);
  return entry;
}

/** What is known of the project's artifacts, without loading them (something else that shows them does). */
export const useKnownArtifacts = (id: ProjectId): Artifact[] | undefined => useStore(projects, (s) => s[id]?.list?.files);

export function useArtifact(id: ProjectId, path: string | null | undefined): Artifact | undefined {
  return useStore(projects, (s) => (path ? s[id]?.list?.files.find((a) => a.path === path) : undefined));
}

function putInList(id: ProjectId, a: Artifact) {
  patch(id, (e) =>
    e.list
      ? {
          list: { ...e.list, files: [...e.list.files.filter((f) => f.path !== a.path), a].sort((x, y) => (x.path < y.path ? -1 : 1)) },
          folders: e.folders.filter((f) => !isUnder(a.path, f)),
        }
      : {},
  );
}

// --- contents ------------------------------------------------------------------------------

/** Texts by hash: a file that didn't change is never fetched twice. */
const texts = new Map<string, string>();
const remember = (hash: string, text: string) => {
  texts.delete(hash);
  texts.set(hash, text);
  if (texts.size > 60) texts.delete(texts.keys().next().value!);
};

export type Loaded = { text?: string; error?: string };

/** The text of a file, again whenever it changes. */
export function useArtifactText(id: ProjectId, a: Pick<Artifact, "path" | "hash"> | undefined): Loaded & { retry: () => void } {
  const [state, setState] = useState<Loaded & { hash?: string }>({});
  const [attempt, setAttempt] = useState(0);
  const hash = a?.hash;
  const path = a?.path;
  useEffect(() => {
    if (!hash || !path) return;
    const known = texts.get(hash);
    if (known !== undefined) return setState({ text: known, hash });
    let live = true;
    api
      .artifactFile(id, path)
      .then((b) => b.text())
      .then(
        (text) => {
          remember(hash, text);
          if (live) setState({ text, hash });
        },
        (e) => live && setState({ error: errorMessage(e), hash }),
      );
    return () => {
      live = false;
    };
  }, [id, path, hash, attempt]);
  // While the new version loads, the old one stays.
  const text = hash && texts.has(hash) ? texts.get(hash) : state.text;
  return { text, error: state.hash === hash ? state.error : undefined, retry: () => setAttempt((n) => n + 1) };
}

// --- the URL for frames and new tabs ----------------------------------------------------------

const views = createStore<Record<ProjectId, ArtifactViewUrl>>({});
const asking = new Set<ProjectId>();

/** Where `path` is served without a login, sandboxed: for frames, images, media and new tabs. `null` until known. */
export function useViewUrl(id: ProjectId): ((path: string, version?: string) => string) | null {
  const view = useStore(views, (s) => s[id]);
  const [now, setNow] = useState(() => Date.now());
  const fresh = !!view && view.expires_at - now > 60_000;
  useEffect(() => {
    if (fresh || asking.has(id)) return;
    asking.add(id);
    api
      .artifactViewUrl(id)
      .then((v) => views.set((s) => ({ ...s, [id]: v })))
      .catch(() => {})
      .finally(() => asking.delete(id));
  }, [id, fresh]);
  // Ask again a minute before it runs out.
  useEffect(() => {
    if (!view) return;
    const t = setTimeout(() => setNow(Date.now()), Math.max(1000, view.expires_at - Date.now() - 60_000));
    return () => clearTimeout(t);
  }, [view]);
  return useMemo(() => {
    if (!view) return null;
    const base = hubUrl(view.url).replace(/\/+$/, "");
    // `v` makes a changed file load again instead of coming from the cache.
    return (path: string, version?: string) => `${base}/${encodePath(path)}${version ? `?v=${version.slice(-12)}` : ""}`;
  }, [view]);
}

// --- changes ---------------------------------------------------------------------------------

/** The file changed since `base` was read. */
export const isStale = (e: unknown) => e instanceof HubError && e.status === 409;

/** Write a file. `base`: the hash it was edited from (refused if it changed meanwhile); `null`: create or overwrite. */
export async function writeArtifact(id: ProjectId, path: string, body: string | Blob, base: string | null): Promise<Artifact> {
  const a = await api.putArtifact(id, path, body, base);
  if (typeof body === "string") remember(a.hash, body);
  putInList(id, a);
  return a;
}

/** Files from the user's computer, put into `dir` under names that are still free. Returns where they went. */
export async function uploadFiles(id: ProjectId, dir: string, files: File[]): Promise<{ paths: string[]; refused: string[] }> {
  const taken = new Set(projects.get()[id]?.list?.files.map((a) => a.path) ?? []);
  const paths: string[] = [];
  const refused: string[] = [];
  for (const f of files) {
    if (f.size > MAX_FILE_BYTES) {
      refused.push(`${f.name} is over ${formatSize(MAX_FILE_BYTES)}`);
      continue;
    }
    const path = uniqueName(joinPath(dir, f.name), taken);
    taken.add(path);
    try {
      await writeArtifact(id, path, f, null);
      paths.push(path);
    } catch (e) {
      refused.push(`${f.name}: ${errorMessage(e)}`);
    }
  }
  return { paths, refused };
}

export async function deleteArtifact(id: ProjectId, path: string, folder: boolean) {
  const e = projects.get()[id];
  const stored = e?.list?.files.some((a) => isUnder(a.path, path));
  if (stored) await api.deleteArtifact(id, path);
  patch(id, (x) => ({
    list: x.list && { ...x.list, files: x.list.files.filter((a) => (folder ? !isUnder(a.path, path) : a.path !== path)) },
    folders: x.folders.filter((f) => !isUnder(f, path)),
  }));
}

/** A file, or a folder with everything in it. */
export async function moveArtifact(id: ProjectId, from: string, to: string) {
  if (from === to || isUnder(to, from)) return;
  const stored = projects.get()[id]?.list?.files.some((a) => isUnder(a.path, from));
  const list = stored ? await api.moveArtifact(id, from, to) : undefined;
  patch(id, (e) => ({
    ...(list ? { list } : {}),
    folders: e.folders.map((f) => (isUnder(f, from) ? to + f.slice(from.length) : f)).filter((f) => !list?.files.some((a) => isUnder(a.path, f))),
  }));
}

export function addFolder(id: ProjectId, path: string) {
  patch(id, (e) => ({ folders: [...new Set([...e.folders, path])] }));
}

/** Saves a file to the user's computer. */
export async function downloadArtifact(id: ProjectId, path: string) {
  const blob = await api.artifactFile(id, path);
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = path.slice(path.lastIndexOf("/") + 1);
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

// --- which folders are open ------------------------------------------------------------------

const OPEN_KEY = (id: ProjectId) => `turnout.artifacts.open:${id}`;
const open = createStore<Record<ProjectId, ReadonlySet<string>>>({});

function openOf(id: ProjectId): ReadonlySet<string> {
  const known = open.get()[id];
  if (known) return known;
  let saved: string[] | null = null;
  try {
    saved = JSON.parse(localStorage.getItem(OPEN_KEY(id)) ?? "null");
  } catch {
    // Starts closed.
  }
  // At first the folders agents write to most are open.
  return new Set(Array.isArray(saved) ? saved : ["plans"]);
}

export function useOpenFolders(id: ProjectId): [ReadonlySet<string>, (path: string, to?: boolean) => void, (paths: string[]) => void] {
  const set = useStore(open, (s) => s[id]) ?? openOf(id);
  const save = (next: Set<string>) => {
    open.set((s) => ({ ...s, [id]: next }));
    try {
      localStorage.setItem(OPEN_KEY(id), JSON.stringify([...next]));
    } catch {
      // Not kept.
    }
  };
  const toggle = (path: string, to?: boolean) => {
    const next = new Set(openOf(id));
    if (to ?? !next.has(path)) next.add(path);
    else next.delete(path);
    save(next);
  };
  const reveal = (paths: string[]) => {
    const before = openOf(id);
    const add = paths.flatMap(ancestors).filter((p) => !before.has(p));
    if (add.length) save(new Set([...before, ...add]));
  };
  return [set, toggle, reveal];
}

/** Tests start from nothing. */
export function resetArtifacts() {
  projects.set({});
  views.set({});
  open.set({});
  texts.clear();
  loading.clear();
  asking.clear();
}

/** For code outside React that needs the list as it is now. */
export const artifactsNow = (id: ProjectId) => projects.get()[id]?.list ?? null;
