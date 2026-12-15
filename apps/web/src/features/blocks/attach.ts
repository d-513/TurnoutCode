// Files that go with a message: names for uploads, what a path is, the rows of the artifact picker. Pure + tested.
import type { Artifact, ArtifactKind } from "../../bindings";

/** `artifacts::MAX_FILE_BYTES` */
export const MAX_FILE_BYTES = 25 * 1024 * 1024;
/** `artifacts::UPLOADS_DIR`: where files from the user's computer go. */
export const UPLOADS_DIR = "uploads";
const PLANS_DIR = "plans";

export const fileName = (path: string) => path.slice(path.lastIndexOf("/") + 1);

export const megabytes = (n: number) => `${Math.round(n / 1_048_576)} MB`;

/** One name the Hub takes (`artifacts::normalize_path`): no folders, nothing some file system refuses. */
export function cleanName(name: string): string {
  const clean = name.replace(/[\\/:*?"<>|\u0000-\u001f\u007f-\u009f]/g, "-").trim();
  return clean === "" || clean === "." || clean === ".." || clean.toLowerCase() === ".git" ? "file" : clean;
}

/**
 * `uploads/<name>`, or `uploads/<stem> (2).<ext>` when that is taken. `taken` holds lower-case paths (some file systems
 * don't tell `A.png` from `a.png`) and gets the result.
 */
export function uploadPath(name: string, taken: Set<string>): string {
  const clean = cleanName(name);
  const dot = clean.lastIndexOf(".");
  const [stem, ext] = dot > 0 ? [clean.slice(0, dot), clean.slice(dot)] : [clean, ""];
  let path = `${UPLOADS_DIR}/${clean}`;
  for (let i = 2; taken.has(path.toLowerCase()); i++) path = `${UPLOADS_DIR}/${stem} (${i})${ext}`;
  taken.add(path.toLowerCase());
  return path;
}

/** Browsers call every pasted picture `image.png`: give it the time instead. */
export function pastedName(file: File, now = new Date()): string {
  if (!/^image\.\w+$/.test(file.name)) return file.name;
  const p = (n: number) => String(n).padStart(2, "0");
  const ext = file.name.slice(file.name.lastIndexOf("."));
  return `pasted ${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())} ${p(now.getHours())}.${p(now.getMinutes())}.${p(now.getSeconds())}${ext}`;
}

/** `ArtifactKind::of` without the file's first bytes: for paths the list doesn't know yet. */
export function kindOf(path: string): ArtifactKind {
  const lower = path.toLowerCase();
  if (lower.endsWith(".excalidraw") || lower.endsWith(".excalidraw.json")) return "whiteboard";
  const dot = lower.lastIndexOf(".");
  const ext = dot > lower.lastIndexOf("/") ? lower.slice(dot + 1) : "";
  for (const [kind, exts] of EXTENSIONS) if (exts.includes(ext)) return kind === "markdown" && lower.startsWith(`${PLANS_DIR}/`) ? "plan" : kind;
  return "other";
}

const EXTENSIONS: [ArtifactKind, string[]][] = [
  ["markdown", ["md", "markdown", "mdx"]],
  ["html", ["html", "htm"]],
  ["mermaid", ["mmd", "mermaid"]],
  ["image", ["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico"]],
  ["pdf", ["pdf"]],
  ["video", ["mp4", "webm", "mov", "m4v"]],
  ["audio", ["mp3", "wav", "ogg", "m4a", "flac"]],
  ["table", ["csv", "tsv"]],
  [
    "text",
    ["txt", "json", "yaml", "yml", "toml", "log", "xml", "ini", "sh", "py", "rs", "ts", "tsx", "js", "jsx", "css", "sql", "go", "java", "c", "h", "cpp", "rb", "ipynb"],
  ],
];

export const KIND_LABEL: Record<ArtifactKind, string> = {
  plan: "Plan",
  markdown: "Markdown",
  html: "Page",
  whiteboard: "Whiteboard",
  mermaid: "Diagram",
  image: "Image",
  pdf: "PDF",
  video: "Video",
  audio: "Audio",
  table: "Table",
  text: "Text",
  other: "File",
};

/** Kinds whose first lines say what they are about. */
export const READABLE: ArtifactKind[] = ["plan", "markdown", "text", "mermaid", "table"];

/**
 * What a text file is about: its title (front matter `title:`, else the first heading) and the first lines after it,
 * without Markdown marks.
 */
export function preview(text: string, lines = 3): { title: string | null; lines: string[] } {
  let body = text.replace(/^﻿/, "");
  let title: string | null = null;
  const front = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?/.exec(body);
  if (front) {
    title = /^title:\s*["']?(.*?)["']?\s*$/m.exec(front[1])?.[1] || null;
    body = body.slice(front[0].length);
  }
  const out: string[] = [];
  let fenced = false;
  for (const raw of body.split(/\r?\n/)) {
    if (/^\s*```/.test(raw)) {
      fenced = !fenced;
      continue;
    }
    const heading = !fenced && /^\s{0,3}#{1,6}\s+(.*)$/.exec(raw);
    if (heading && !out.length && (!title || heading[1].trim() === title)) {
      title = heading[1].trim();
      continue;
    }
    const line = (heading ? heading[1] : raw)
      .replace(/^\s*(?:>\s*)*(?:[-*+]|\d+[.)])?\s*(?:\[[ xX]\]\s+)?/, "")
      .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
      .replace(/(\*\*|__|~~|`)/g, "")
      .trim();
    if (!line) continue;
    out.push(line);
    if (out.length === lines) break;
  }
  return { title, lines: out };
}

// --- the picker ---------------------------------------------------------------------------

const { compare } = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

export const byRecent = (files: Artifact[]) => files.slice().sort((a, b) => b.updated_at - a.updated_at || compare(a.path, b.path));

/** Every word in the path or the title; the most recent first. */
export function search(files: Artifact[], query: string): Artifact[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  return byRecent(files.filter((f) => words.every((w) => `${f.path} ${f.title ?? ""}`.toLowerCase().includes(w))));
}

export type PickRow = { depth: number; name: string; path: string } & ({ file: Artifact } | { file?: undefined; open: boolean; count: number });

/** The folder tree as rows, folders first. `open`: folders whose contents are shown. */
export function treeRows(files: Artifact[], open: ReadonlySet<string>): PickRow[] {
  type Dir = { dirs: Map<string, Dir>; files: Artifact[]; count: number };
  const root: Dir = { dirs: new Map(), files: [], count: 0 };
  for (const f of files) {
    let dir = root;
    for (const part of f.path.split("/").slice(0, -1)) {
      dir.count++;
      let next = dir.dirs.get(part);
      if (!next) dir.dirs.set(part, (next = { dirs: new Map(), files: [], count: 0 }));
      dir = next;
    }
    dir.count++;
    dir.files.push(f);
  }
  const rows: PickRow[] = [];
  const walk = (dir: Dir, at: string, depth: number) => {
    for (const [name, sub] of [...dir.dirs].sort(([a], [b]) => compare(a, b))) {
      const path = at ? `${at}/${name}` : name;
      rows.push({ depth, name, path, open: open.has(path), count: sub.count });
      if (open.has(path)) walk(sub, path, depth + 1);
    }
    for (const f of dir.files.slice().sort((a, b) => compare(a.path, b.path))) rows.push({ depth, name: fileName(f.path), path: f.path, file: f });
  };
  walk(root, "", 0);
  return rows;
}

/** Every folder of these files, for a tree that starts open. */
export function folders(files: Artifact[]): Set<string> {
  const out = new Set<string>();
  for (const f of files) {
    const parts = f.path.split("/");
    for (let i = 1; i < parts.length; i++) out.add(parts.slice(0, i).join("/"));
  }
  return out;
}
