// The folder of a project's artifacts as a tree, and what a file is shown as. Pure, tested.
import type { Artifact, ArtifactKind } from "../../bindings";

export const MAX_FILE_BYTES = 25 * 1024 * 1024;
export const UPLOADS_DIR = "uploads";
export const PLANS_DIR = "plans";

export const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const dirName = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));
export const joinPath = (dir: string, name: string) => (dir ? `${dir}/${name}` : name);
export const isUnder = (path: string, dir: string) => !dir || path === dir || path.startsWith(`${dir}/`);
/** `a/b/c` → `a`, `a/b`. */
export const ancestors = (path: string) => path.split("/").slice(0, -1).map((_, i, parts) => parts.slice(0, i + 1).join("/"));

/** Same rules as `ArtifactKind::of` on the Hub, for files it doesn't know yet. Without the first bytes, unknown names are "other". */
export function kindOf(path: string): ArtifactKind {
  const lower = path.toLowerCase();
  if (lower.endsWith(".excalidraw") || lower.endsWith(".excalidraw.json")) return "whiteboard";
  const name = baseName(lower);
  const ext = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1) : "";
  switch (ext) {
    case "md":
    case "markdown":
    case "mdx":
      return lower.startsWith(`${PLANS_DIR}/`) ? "plan" : "markdown";
    case "html":
    case "htm":
      return "html";
    case "mmd":
    case "mermaid":
      return "mermaid";
    case "pdf":
      return "pdf";
    case "csv":
    case "tsv":
      return "table";
  }
  if (/^(png|jpe?g|gif|webp|svg|avif|bmp|ico)$/.test(ext)) return "image";
  if (/^(mp4|webm|mov|m4v)$/.test(ext)) return "video";
  if (/^(mp3|wav|ogg|m4a|flac)$/.test(ext)) return "audio";
  if (/^(txt|json|ya?ml|toml|log|xml|ini|sh|py|rs|tsx?|jsx?|css|sql|go|java|c|h|cpp|rb|ipynb)$/.test(ext)) return "text";
  return "other";
}

/** Kinds whose content the UI reads as text (and may edit). */
export const TEXT_KINDS: ReadonlySet<ArtifactKind> = new Set(["plan", "markdown", "whiteboard", "mermaid", "table", "text"]);

export const KIND_LABEL: Record<ArtifactKind, string> = {
  plan: "Plan",
  markdown: "Document",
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

/** The filters of the Recent list: a few groups instead of twelve kinds. */
export const KIND_GROUPS: { id: string; label: string; kinds: ArtifactKind[] }[] = [
  { id: "plans", label: "Plans", kinds: ["plan"] },
  { id: "docs", label: "Documents", kinds: ["markdown", "text"] },
  { id: "pages", label: "Pages", kinds: ["html"] },
  { id: "diagrams", label: "Diagrams", kinds: ["whiteboard", "mermaid"] },
  { id: "media", label: "Images and media", kinds: ["image", "video", "audio", "pdf"] },
  { id: "tables", label: "Tables", kinds: ["table"] },
  { id: "other", label: "Other", kinds: ["other"] },
];

const UNITS = ["B", "kB", "MB", "GB"];
export function formatSize(n: number): string {
  let i = 0;
  while (n >= 1000 && i < UNITS.length - 1) {
    n /= 1000;
    i++;
  }
  return `${i === 0 || n >= 100 ? Math.round(n) : n.toFixed(1)} ${UNITS[i]}`;
}

export type Folder = {
  name: string;
  path: string;
  dirs: Folder[];
  files: Artifact[];
  /** Everything below, folders included. */
  size: number;
  count: number;
  updated: number;
};

const compare = (a: string, b: string) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }) || (a < b ? -1 : a > b ? 1 : 0);

/** `folders`: empty ones the user made, which exist only here until a file is put in them. */
export function buildTree(files: readonly Artifact[], folders: readonly string[] = []): Folder {
  const root: Folder = { name: "", path: "", dirs: [], files: [], size: 0, count: 0, updated: 0 };
  const index = new Map<string, Folder>([["", root]]);
  const folder = (path: string): Folder => {
    let f = index.get(path);
    if (f) return f;
    const parent = folder(dirName(path));
    f = { name: baseName(path), path, dirs: [], files: [], size: 0, count: 0, updated: 0 };
    parent.dirs.push(f);
    index.set(path, f);
    return f;
  };
  for (const path of folders) folder(path);
  for (const a of files) {
    folder(dirName(a.path)).files.push(a);
    for (let d: string | null = dirName(a.path); d !== null; d = d ? dirName(d) : null) {
      const f = index.get(d)!;
      f.size += a.size;
      f.count += 1;
      f.updated = Math.max(f.updated, a.updated_at);
    }
  }
  const sort = (f: Folder) => {
    f.dirs.sort((a, b) => compare(a.name, b.name));
    f.files.sort((a, b) => compare(baseName(a.path), baseName(b.path)));
    f.dirs.forEach(sort);
  };
  sort(root);
  return root;
}

export function findFolder(root: Folder, path: string): Folder | null {
  if (!path) return root;
  let f: Folder | undefined = root;
  for (const part of path.split("/")) {
    f = f.dirs.find((d) => d.name === part);
    if (!f) return null;
  }
  return f;
}

export type Row = { path: string; name: string; depth: number } & ({ folder: Folder; open: boolean } | { folder?: undefined; file: Artifact });

/** The rows on screen: open folders show what is in them. */
export function flatten(root: Folder, open: ReadonlySet<string> | "all"): Row[] {
  const rows: Row[] = [];
  const walk = (f: Folder, depth: number) => {
    for (const d of f.dirs) {
      const isOpen = open === "all" || open.has(d.path);
      rows.push({ path: d.path, name: d.name, depth, folder: d, open: isOpen });
      if (isOpen) walk(d, depth + 1);
    }
    for (const a of f.files) rows.push({ path: a.path, name: baseName(a.path), depth, file: a });
  };
  walk(root, 0);
  return rows;
}

/** Names and titles that contain every word of `query`. */
export function matches(a: Artifact, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const hay = `${a.path} ${a.title ?? ""}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

/** `uploads/report.pdf` → `uploads/report (2).pdf` while that is taken. */
export function uniqueName(path: string, taken: ReadonlySet<string>): string {
  if (!taken.has(path)) return path;
  const dir = dirName(path);
  const name = baseName(path);
  const dot = name.lastIndexOf(".");
  const [stem, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
  const plain = stem.replace(/ \(\d+\)$/, "");
  for (let n = 2; ; n++) {
    const next = joinPath(dir, `${plain} (${n})${ext}`);
    if (!taken.has(next)) return next;
  }
}

/** Why a name can't be used, like the Hub's `normalize_path`: `null` if it can. */
export function nameProblem(name: string): string | null {
  const clean = name.trim();
  if (!clean) return "Give it a name";
  if (clean.startsWith("/")) return "Names start inside the folder";
  const parts = clean.split("/");
  if (parts.some((p) => p === ".." || p === ".git")) return "“..” and “.git” can't be used";
  if (/[\\:*?"<>|]/.test(clean) || [...clean].some((c) => c.charCodeAt(0) < 32)) return 'These can\'t be used: \\ : * ? " < > |';
  return null;
}

/** `a//b/./c/` → `a/b/c`. */
export const cleanPath = (path: string) =>
  path
    .split("/")
    .map((p) => p.trim())
    .filter((p) => p && p !== ".")
    .join("/");

/**
 * A link or image in a file at `from` that points into the folder: its path there, or `null` for
 * anything that leaves it (other sites, absolute paths, `..` past the top). The `#part` and `?query` are dropped.
 */
export function resolveLink(from: string, href: string): string | null {
  if (!href || /^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("//") || href.startsWith("/") || href.startsWith("#")) return null;
  let target = href.replace(/[?#].*$/, "");
  try {
    target = decodeURIComponent(target);
  } catch {
    // Left as written.
  }
  const parts = dirName(from) ? dirName(from).split("/") : [];
  for (const p of target.split("/")) {
    if (p === "" || p === ".") continue;
    if (p === "..") {
      if (!parts.length) return null;
      parts.pop();
    } else parts.push(p);
  }
  return parts.length ? parts.join("/") : null;
}

/** Each part of a path for a URL. */
export const encodePath = (path: string) => path.split("/").map(encodeURIComponent).join("/");

/** A whiteboard drawn from a Mermaid file is saved next to it. */
export const whiteboardFor = (path: string) => `${path.replace(/\.(mmd|mermaid)$/i, "")}.excalidraw`;
