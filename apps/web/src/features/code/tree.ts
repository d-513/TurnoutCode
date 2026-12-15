// Pure helpers behind the file lists: folder tree, flattening for virtual rows, fuzzy matching.
import type { CodeEntry, FileEdit, FileStatus } from "../../bindings";
import type { Tone } from "../../lib/format";

export const CHANGE: Record<FileStatus, { letter: string; label: string; tone: Tone }> = {
  added: { letter: "U", label: "Untracked", tone: "ok" },
  modified: { letter: "M", label: "Modified", tone: "warn" },
  deleted: { letter: "D", label: "Deleted", tone: "err" },
  renamed: { letter: "R", label: "Renamed", tone: "warn" },
  env: { letter: "E", label: "Not in Git", tone: "muted" },
};

/** `env` files are synced but not part of Git, so they don't count as work to commit. */
export const isUncommitted = (e: CodeEntry) => !!e.change && e.change !== "env";

export const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const dirName = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));
export const joinPath = (dir: string, name: string) => (dir ? `${dir}/${name}` : name);
/** `path` is `dir` or something in it. */
export const isUnder = (path: string, dir: string) => path === dir || path.startsWith(`${dir}/`);
/** Where `path` is after `from` (it, or a folder above it) was renamed. */
export const moved = (path: string, from: string, to: string) => (isUnder(path, from) ? to + path.slice(from.length) : path);

export type Dir = { name: string; path: string; dirs: Map<string, Dir>; files: CodeEntry[]; changes: number; sorted?: { dirs: Dir[]; files: CodeEntry[] } };

/** `folders`: made by hand and still empty, so no file implies them. */
export function buildTree(entries: CodeEntry[], folders: readonly string[] = []): Dir {
  const root: Dir = { name: "", path: "", dirs: new Map(), files: [], changes: 0 };
  const into = (parts: string[], n: number): Dir => {
    let dir = root;
    dir.changes += n;
    for (const name of parts) {
      let next = dir.dirs.get(name);
      if (!next) {
        next = { name, path: joinPath(dir.path, name), dirs: new Map(), files: [], changes: 0 };
        dir.dirs.set(name, next);
      }
      next.changes += n;
      dir = next;
    }
    return dir;
  };
  for (const e of entries) into(e.path.split("/").slice(0, -1), isUncommitted(e) ? 1 : 0).files.push(e);
  for (const f of folders) into(f.split("/"), 0);
  return root;
}

const { compare } = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

/** Only folders that are looked at get sorted. */
function sorted(dir: Dir) {
  return (dir.sorted ??= {
    dirs: [...dir.dirs.values()].sort((a, b) => compare(a.name, b.name)),
    files: dir.files.slice().sort((a, b) => compare(baseName(a.path), baseName(b.path))),
  });
}

/** `parent`: index of the folder's row, -1 at the top. */
export type TreeRow = { path: string; name: string; depth: number; parent: number } & ({ dir: Dir; open: boolean } | { dir?: undefined; entry: CodeEntry });

/** Visible rows: folders first; a folder holding only one folder shares its row (`src/main/java`). */
export function flatten(root: Dir, open: ReadonlySet<string>): TreeRow[] {
  const rows: TreeRow[] = [];
  const walk = (dir: Dir, depth: number, parent: number) => {
    const { dirs, files } = sorted(dir);
    for (let d of dirs) {
      let name = d.name;
      while (d.dirs.size === 1 && !d.files.length) {
        d = d.dirs.values().next().value!;
        name += `/${d.name}`;
      }
      const isOpen = open.has(d.path);
      rows.push({ path: d.path, name, depth, parent, dir: d, open: isOpen });
      if (isOpen) walk(d, depth + 1, rows.length - 1);
    }
    for (const entry of files) rows.push({ path: entry.path, name: baseName(entry.path), depth, parent, entry });
  };
  walk(root, 0, -1);
  return rows;
}

/** Folders to keep at the top of the list when it is scrolled to `top` pixels: those around the first row below them. */
export function stickyFolders(rows: TreeRow[], top: number, rowHeight: number, max = 6): number[] {
  const out: number[] = [];
  while (out.length < max) {
    const y = top + out.length * rowHeight;
    let i = Math.floor(y / rowHeight);
    if (!rows[i]) break;
    // An open folder that is being pushed out already stays itself.
    if (!(rows[i].depth === out.length && rows[i].dir && (rows[i] as { open: boolean }).open && y > i * rowHeight)) {
      while (i >= 0 && rows[i].depth > out.length) i = rows[i].parent;
      if (i < 0 || !rows[i].dir || i * rowHeight >= y) break;
    }
    out.push(i);
  }
  return out;
}

/** Every folder above `path`. */
export function ancestors(path: string): string[] {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, i) => parts.slice(0, i + 1).join("/"));
}

/** The list as it will be once `edits` are saved, until the Hub's own list arrives. */
export function applyEdits(entries: CodeEntry[], edits: FileEdit[]): CodeEntry[] {
  const byPath = new Map(entries.map((e) => [e.path, e]));
  const remove = (path: string) => {
    for (const e of [...byPath.values()]) {
      if (!isUnder(e.path, path)) continue;
      // Deleted files stay listed while the commit has them.
      if (e.change === "added" || e.change === "env") byPath.delete(e.path);
      else byPath.set(e.path, { ...e, change: "deleted" });
    }
  };
  for (const edit of edits) {
    if (edit.op === "write") {
      const was = byPath.get(edit.path);
      const change = !was || was.change === "added" ? "added" : was.change === "env" ? "env" : "modified";
      byPath.set(edit.path, { path: edit.path, size: edit.text.length, change });
    } else if (edit.op === "delete") {
      remove(edit.path);
    } else {
      const files = [...byPath.values()].filter((e) => isUnder(e.path, edit.from) && e.change !== "deleted");
      remove(edit.from);
      for (const e of files) byPath.set(moved(e.path, edit.from, edit.to), { ...e, path: moved(e.path, edit.from, edit.to), change: e.change === "env" ? "env" : "added" });
    }
  }
  return [...byPath.values()].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
}

/** Why `path` can't be the name of something new, or null. */
export function nameProblem(path: string, entries: CodeEntry[], renaming?: string): string | null {
  const parts = path.split("/");
  if (parts.some((p) => !p.trim() || p === "." || p === "..")) return "That isn't a valid name";
  if (parts.some((p) => p.toLowerCase() === ".git")) return "Git keeps its own files there";
  if (path === renaming) return null;
  const live = entries.filter((e) => e.change !== "deleted");
  if (live.some((e) => isUnder(e.path, path) && !(renaming && isUnder(e.path, renaming)))) return `“${baseName(path)}” is already here`;
  const file = ancestors(path).find((a) => live.some((e) => e.path === a));
  return file ? `“${baseName(file)}” is a file, not a folder` : null;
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

/** Best matches first. `recent` files win among the good ones, and are all there is without a query. */
export function searchFiles(entries: CodeEntry[], query: string, recent: readonly string[] = [], limit = 200): Match[] {
  const rank = new Map(recent.map((p, i) => [p, i]));
  const out: Match[] = [];
  if (!query.trim()) {
    const byPath = new Map(entries.map((e) => [e.path, e]));
    for (const p of recent) if (byPath.has(p)) out.push({ entry: byPath.get(p)!, score: 0, hits: [] });
    for (const entry of entries) {
      if (out.length >= limit) break;
      if (!rank.has(entry.path)) out.push({ entry, score: 0, hits: [] });
    }
    return out;
  }
  for (const entry of entries) {
    const m = fuzzyMatch(query, entry.path);
    if (m) out.push({ entry, hits: m.hits, score: m.score + (rank.has(entry.path) ? 60 - Math.min(40, rank.get(entry.path)!) : 0) });
  }
  return out.sort((a, b) => b.score - a.score || (a.entry.path < b.entry.path ? -1 : 1)).slice(0, limit);
}
