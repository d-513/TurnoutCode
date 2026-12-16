// What is open on a branch, as pure data: tabs, and the text of files being edited. `workspace.ts`
// adds the Hub, timers and storage.
import type { CodeFile, FileEdit, SavedFile } from "../../bindings";
import { baseName, isUnder, moved } from "./tree";

/** Which files: the branch as the agents have it, or as on origin. */
export type Ref = "local" | "origin";

export type Doc =
  | { kind: "file"; ref: Ref; path: string }
  /** What isn't committed in the file. */
  | { kind: "diff"; path: string }
  /** Everything that isn't committed, and committing it. */
  | { kind: "changes" }
  /** What a commit changed. */
  | { kind: "commit"; sha: string };

/** Saved tabs come from storage that older pages wrote too. */
export const isDoc = (d: unknown): d is Doc => {
  const o = d as Partial<Record<"kind" | "ref" | "path", unknown>> | null;
  if (o?.kind === "changes") return true;
  if (o?.kind === "commit") return typeof (o as { sha?: unknown }).sha === "string";
  if (typeof o?.path !== "string") return false;
  return o.kind === "diff" || (o.kind === "file" && (o.ref === "local" || o.ref === "origin"));
};

export const docId = (d: Doc): string =>
  d.kind === "changes" ? "changes" : d.kind === "commit" ? `commit:${d.sha}` : d.kind === "diff" ? `diff:${d.path}` : `file:${d.ref}:${d.path}`;
export const docPath = (d: Doc | undefined): string | undefined => (d && (d.kind === "file" || d.kind === "diff") ? d.path : undefined);

/** `preview`: opened by a single click, replaced by the next one. `used` orders by last use. */
export type Tab = { id: string; doc: Doc; preview: boolean; used: number };
export type Tabs = { tabs: Tab[]; active: string | null };

const lastUse = (tabs: Tab[]) => tabs.reduce((n, t) => Math.max(n, t.used), 0);
export const activeTab = (s: Tabs) => s.tabs.find((t) => t.id === s.active);

export function activate(s: Tabs, id: string): Tabs {
  if (!s.tabs.some((t) => t.id === id)) return s;
  const used = lastUse(s.tabs) + 1;
  return { active: id, tabs: s.tabs.map((t) => (t.id === id ? { ...t, used } : t)) };
}

export function openDoc(s: Tabs, doc: Doc, keep = false): Tabs {
  const id = docId(doc);
  const used = lastUse(s.tabs) + 1;
  if (s.tabs.some((t) => t.id === id)) {
    return { active: id, tabs: s.tabs.map((t) => (t.id === id ? { ...t, used, preview: t.preview && !keep } : t)) };
  }
  const tab: Tab = { id, doc, preview: !keep, used };
  const old = keep ? -1 : s.tabs.findIndex((t) => t.preview);
  if (old >= 0) return { active: id, tabs: s.tabs.map((t, i) => (i === old ? tab : t)) };
  const at = s.tabs.findIndex((t) => t.id === s.active);
  const tabs = s.tabs.slice();
  tabs.splice(at < 0 ? tabs.length : at + 1, 0, tab);
  return { active: id, tabs };
}

export const keepTab = (s: Tabs, id: string): Tabs =>
  s.tabs.some((t) => t.id === id && t.preview) ? { ...s, tabs: s.tabs.map((t) => (t.id === id ? { ...t, preview: false } : t)) } : s;

/** Closing the active tab goes back to the one used before it. */
export function closeTabs(s: Tabs, gone: (t: Tab) => boolean): Tabs {
  const tabs = s.tabs.filter((t) => !gone(t));
  if (tabs.length === s.tabs.length) return s;
  const active = tabs.some((t) => t.id === s.active) ? s.active : (tabs.reduce<Tab | null>((a, t) => (!a || t.used > a.used ? t : a), null)?.id ?? null);
  return { tabs, active };
}

export function moveTab(s: Tabs, id: string, to: number): Tabs {
  const from = s.tabs.findIndex((t) => t.id === id);
  if (from < 0 || from === to) return s;
  const tabs = s.tabs.slice();
  const [tab] = tabs.splice(from, 1);
  tabs.splice(to, 0, tab);
  return { ...s, tabs };
}

export function renameTabs(s: Tabs, from: string, to: string): Tabs {
  let active = s.active;
  const tabs = s.tabs.map((t) => {
    const path = docPath(t.doc);
    if (!path || !isUnder(path, from) || (t.doc.kind === "file" && t.doc.ref !== "local")) return t;
    const doc = { ...t.doc, path: moved(path, from, to) } as Doc;
    const id = docId(doc);
    if (t.id === active) active = id;
    return { ...t, doc, id };
  });
  return { tabs, active };
}

/** `app.ts`, and with two of them open also the folder that tells them apart. */
export function tabHint(tabs: Tab[], tab: Tab): string {
  const path = docPath(tab.doc);
  if (!path) return "";
  const name = baseName(path);
  const same = tabs.map((t) => docPath(t.doc)).filter((p): p is string => !!p && p !== path && baseName(p) === name);
  if (!same.length) return "";
  const mine = path.split("/").slice(0, -1).reverse();
  let n = 1;
  while (n < mine.length && same.some((p) => p.split("/").slice(0, -1).reverse().slice(0, n).join("/") === mine.slice(0, n).join("/"))) n++;
  return mine.slice(0, n).reverse().join("/") || "./";
}

// --- text ---------------------------------------------------------------------------------

export type Buffer = {
  /** Hash of the content the edit started from; `null`: the file is new. */
  base: string | null;
  /** That content, with `\n` line ends. `null`: a draft from before a reload, not compared yet. */
  saved: string | null;
  text: string;
  eol: "\n" | "\r\n";
  /** Somebody else changed the file since `base`. `text: null`: it is gone. */
  theirs?: { text: string | null; hash: string | null };
};
export type Buffers = Record<string, Buffer>;

export const isDirty = (b: Buffer | undefined) => !!b && b.saved !== b.text;
export const dirtyPaths = (bs: Buffers) => Object.keys(bs).filter((p) => isDirty(bs[p]));

/** Line ends are kept as they were; a file that mixes them gets the kind it has more of. */
export function readText(raw: string): { text: string; eol: Buffer["eol"] } {
  if (!raw.includes("\r")) return { text: raw, eol: "\n" };
  const crlf = raw.split("\r\n").length - 1;
  const lf = raw.split("\n").length - 1 - crlf;
  return { text: raw.replace(/\r\n?/g, "\n"), eol: crlf >= lf ? "\r\n" : "\n" };
}
const writeText = (b: Buffer) => (b.eol === "\n" ? b.text : b.text.replace(/\n/g, "\r\n"));

/** The Hub's version of a file arrived. `null`: it doesn't exist (any more). */
export function loaded(b: Buffer | undefined, file: Pick<CodeFile, "text" | "hash"> | null): Buffer | undefined {
  const hash = file?.hash ?? null;
  const { text, eol } = readText(file?.text ?? "");
  if (!b || !isDirty(b)) return file ? (b && b.base === hash && b.text === text ? b : { base: hash, saved: text, text, eol }) : undefined;
  if (file && text === b.text) return { base: hash, saved: text, text, eol };
  if (hash === b.base) return { base: hash, saved: file ? text : b.saved, text: b.text, eol: file ? eol : b.eol };
  if (b.theirs && b.theirs.hash === hash) return b;
  return { ...b, theirs: { text: file ? text : null, hash } };
}

/** What has to be written. Conflicts wait for the user. */
export const writes = (bs: Buffers): Extract<FileEdit, { op: "write" }>[] =>
  Object.entries(bs)
    .filter(([, b]) => isDirty(b) && !b.theirs)
    .map(([path, b]) => ({ op: "write", path, text: writeText(b), base: b.base }));

/** `sent` was written; whatever was typed meanwhile stays unsaved. */
export function wrote(bs: Buffers, sent: { path: string; text: string }[], saved: SavedFile[]): Buffers {
  const next = { ...bs };
  for (const s of saved) {
    const b = next[s.path];
    const text = sent.find((w) => w.path === s.path)?.text;
    if (b && text !== undefined) next[s.path] = { ...b, base: s.hash, saved: readText(text).text, theirs: undefined };
  }
  return next;
}

/** Settle a conflict. Taking theirs is a normal edit of the text, so it can be undone. */
export function settle(b: Buffer, keep: "mine" | "theirs"): Buffer {
  if (!b.theirs) return b;
  const { text, hash } = b.theirs;
  return { ...b, base: hash, saved: hash === null ? null : text, text: keep === "mine" ? b.text : (text ?? ""), theirs: undefined };
}

export function renameBuffers(bs: Buffers, from: string, to: string): Buffers {
  return Object.fromEntries(Object.entries(bs).map(([p, b]) => [moved(p, from, to), b]));
}
