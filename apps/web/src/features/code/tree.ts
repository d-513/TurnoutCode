// Pure helpers behind the file list: folder tree, flattening for virtual rows, fuzzy matching.
import type { CodeEntry, FileStatus } from "../../bindings";
import type { Tone } from "../../lib/format";

export const CHANGE: Record<FileStatus, { letter: string; label: string; tone: Tone }> = {
  added: { letter: "A", label: "Added", tone: "ok" },
  modified: { letter: "M", label: "Modified", tone: "warn" },
  deleted: { letter: "D", label: "Deleted", tone: "err" },
  renamed: { letter: "R", label: "Renamed", tone: "info" },
  env: { letter: "E", label: "Not in Git", tone: "muted" },
};

/** `env` files are synced but not part of Git, so they don't count as work to commit. */
export const isUncommitted = (e: CodeEntry) => !!e.change && e.change !== "env";

export const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const dirName = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));

export type Dir = { name: string; path: string; dirs: Map<string, Dir>; files: CodeEntry[]; changes: number };

export function buildTree(entries: CodeEntry[]): Dir {
  const root: Dir = { name: "", path: "", dirs: new Map(), files: [], changes: 0 };
  for (const e of entries) {
    const n = isUncommitted(e) ? 1 : 0;
    const parts = e.path.split("/");
    let dir = root;
    dir.changes += n;
    for (const name of parts.slice(0, -1)) {
      let next = dir.dirs.get(name);
      if (!next) {
        next = { name, path: dir.path ? `${dir.path}/${name}` : name, dirs: new Map(), files: [], changes: 0 };
        dir.dirs.set(name, next);
      }
      next.changes += n;
      dir = next;
    }
    dir.files.push(e);
  }
  return root;
}

export type TreeRow = { path: string; name: string; depth: number } & ({ dir: Dir; open: boolean } | { dir?: undefined; entry: CodeEntry });

/** Visible rows: folders first; a folder holding only one folder shares its row (`src/main/java`). */
export function flatten(root: Dir, open: ReadonlySet<string>): TreeRow[] {
  const rows: TreeRow[] = [];
  const walk = (dir: Dir, depth: number) => {
    for (let d of dir.dirs.values()) {
      let name = d.name;
      while (d.dirs.size === 1 && !d.files.length) {
        d = d.dirs.values().next().value!;
        name += `/${d.name}`;
      }
      const isOpen = open.has(d.path);
      rows.push({ path: d.path, name, depth, dir: d, open: isOpen });
      if (isOpen) walk(d, depth + 1);
    }
    for (const entry of dir.files) rows.push({ path: entry.path, name: baseName(entry.path), depth, entry });
  };
  walk(root, 0);
  return rows;
}

/** Every folder above `path`. */
export function ancestors(path: string): string[] {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, i) => parts.slice(0, i + 1).join("/"));
}

export type Match = { entry: CodeEntry; score: number; hits: number[] };

const range = (from: number, n: number) => Array.from({ length: n }, (_, i) => from + i);

/** Match letters in order; a run in the file name beats a run in the folder beats scattered letters. */
export function fuzzyMatch(query: string, path: string): { score: number; hits: number[] } | null {
  const q = query.toLowerCase().replace(/\s+/g, "");
  const p = path.toLowerCase();
  const base = p.lastIndexOf("/") + 1;
  const inBase = p.indexOf(q, base);
  if (inBase >= 0) return { score: 3000 - (inBase - base) * 4 - p.length, hits: range(inBase, q.length) };
  const inPath = p.lastIndexOf(q);
  if (inPath >= 0) return { score: 2000 - p.length, hits: range(inPath, q.length) };
  // From the end, so letters land in the file name when they can.
  const hits: number[] = [];
  let at = p.length;
  let gaps = 0;
  for (let i = q.length - 1; i >= 0; i--) {
    const next = at > 0 ? p.lastIndexOf(q[i], at - 1) : -1;
    if (next < 0) return null;
    if (hits.length && next !== at - 1) gaps++;
    hits.unshift(next);
    at = next;
  }
  return { score: 1000 - gaps * 40 - p.length, hits };
}

export function searchFiles(entries: CodeEntry[], query: string, limit = 200): Match[] {
  const out: Match[] = [];
  for (const entry of entries) {
    const m = fuzzyMatch(query, entry.path);
    if (m) out.push({ entry, ...m });
  }
  return out.sort((a, b) => b.score - a.score || (a.entry.path < b.entry.path ? -1 : 1)).slice(0, limit);
}
