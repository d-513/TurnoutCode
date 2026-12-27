// What a tool call was about, read from the agent's raw ACP payload: one line to show collapsed (verb, target, facts),
// the files it changed as real diffs, the file it read, what a command printed. Pure + unit-tested.
import type { DiffRow } from "../features/code/parsePatch";
import type { ItemOf, TimelineItem } from "./timeline";

/** ACP tool kinds, in the words used to count them. */
export type ToolSort = "read" | "edit" | "delete" | "move" | "search" | "execute" | "fetch" | "think" | "other";

/** One change to a file: ACP `diff` content. `old: null` is a new file. `line`: where it begins, if the agent said. */
export type FileEdit = { path: string; old: string | null; new: string; line?: number };

export type ToolLine = {
  sort: ToolSort;
  /** Past tense, or the present while it runs: "Read" / "Reading". Empty when the title says it all. */
  verb: string;
  /** What it was done to: a path, a command, a pattern. */
  target: string;
  /** A fact after it, e.g. "lines 1–40". */
  detail?: string;
  edits: FileEdit[];
  added: number;
  deleted: number;
  /** A command's exit code, if the agent said. */
  exit?: number;
};

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

const SORTS: Record<string, ToolSort> = {
  read: "read",
  edit: "edit",
  delete: "delete",
  move: "move",
  search: "search",
  execute: "execute",
  fetch: "fetch",
  think: "think",
};

/** The first word of an agent's title, in the past and the present. */
const VERBS: Record<string, [string, string]> = {
  read: ["Read", "Reading"],
  edit: ["Edited", "Editing"],
  write: ["Wrote", "Writing"],
  create: ["Created", "Creating"],
  delete: ["Deleted", "Deleting"],
  move: ["Moved", "Moving"],
  fetch: ["Fetched", "Fetching"],
  search: ["Searched", "Searching"],
  find: ["Searched", "Searching"],
  list: ["Listed", "Listing"],
  run: ["Ran", "Running"],
};
/** For a title without its verb, by kind. */
const KIND_VERBS: Partial<Record<ToolSort, [string, string]>> = {
  read: VERBS.read,
  edit: VERBS.edit,
  delete: VERBS.delete,
  move: VERBS.move,
  execute: VERBS.run,
  fetch: VERBS.fetch,
  search: VERBS.search,
};

export function toolSort(it: ItemOf<"tool">): ToolSort {
  return SORTS[it.toolKind ?? ""] ?? "other";
}

/** `diff` content of a call: the files it changed. */
export function toolEdits(raw: unknown): FileEdit[] {
  if (!isObject(raw) || !Array.isArray(raw.content)) return [];
  const locations = (Array.isArray(raw.locations) ? raw.locations : []).filter(isObject);
  const diffs = raw.content.filter((c): c is Record<string, unknown> => isObject(c) && c.type === "diff");
  return diffs.map((d, i) => {
    const path = String(d.path ?? "");
    // Agents name where each piece begins in `locations`, in the same order.
    const at = locations.filter((l) => l.path === path);
    const line = at.length === diffs.filter((x) => x.path === path).length ? at[diffs.slice(0, i).filter((x) => x.path === path).length]?.line : undefined;
    return {
      path,
      old: typeof d.oldText === "string" ? d.oldText : null,
      new: typeof d.newText === "string" ? d.newText : "",
      line: typeof line === "number" && line > 0 ? line : undefined,
    };
  });
}

/** A path as short as the agent's title has it, else without what all of them share. */
export function shortPath(path: string, hint: string, all: string[] = [path]): string {
  if (hint && (path === hint || path.endsWith(`/${hint}`))) return hint;
  if (all.length > 1) {
    let common = all[0].slice(0, all[0].lastIndexOf("/") + 1);
    for (const p of all) while (common && !p.startsWith(common)) common = common.slice(0, common.lastIndexOf("/", common.length - 2) + 1);
    return path.slice(common.length) || path;
  }
  return path;
}

/** The one line a call shows when it is closed. `running`: it is still going. */
export function describeTool(it: ItemOf<"tool">, running = false): ToolLine {
  const p = it.payload;
  const raw = isObject(p.raw) ? p.raw : {};
  const sort = toolSort(it);
  const title = (p.title || it.live?.input || "").trim();
  const edits = toolEdits(raw);
  let added = 0;
  let deleted = 0;
  for (const e of edits) {
    for (const r of diffLines(e.old ?? "", e.new)) {
      if (r.kind === "add") added++;
      else if (r.kind === "del") deleted++;
    }
  }
  const exit = typeof raw.exitCode === "number" ? raw.exitCode : undefined;
  const tense = running ? 1 : 0;

  if (sort === "execute") {
    const input = isObject(raw.rawInput) && typeof raw.rawInput.command === "string" ? raw.rawInput.command : "";
    return { sort, verb: VERBS.run[tense], target: firstLine(title || input), edits, added, deleted, exit };
  }
  // "Read src/a.rs (1 - 40)": the verb is ours, the rest is what it was done to.
  const m = /^(\w+)\s+(.+)$/s.exec(title);
  const own = m ? VERBS[m[1].toLowerCase()] : undefined;
  let verb = own?.[tense] ?? "";
  let target = own ? m![2] : title;
  let detail: string | undefined;
  // A title that is only a path ("src/a.rs") says nothing of what was done to it.
  if (!own && KIND_VERBS[sort] && /^[\w./~-]+$/.test(title) && title.includes("/")) verb = KIND_VERBS[sort]![tense];
  const range = /\s*\((\d+) - (\d+)\)$/.exec(target) ?? /\s*\(from line (\d+)\)$/.exec(target);
  if (sort === "read" && range) {
    detail = range[2] ? `lines ${range[1]}–${range[2]}` : `from line ${range[1]}`;
    target = target.slice(0, range.index);
  }
  if (edits.length) {
    const paths = [...new Set(edits.map((e) => e.path))];
    if (!target || paths.length > 1) target = paths.length > 1 ? `${paths.length} files` : shortPath(paths[0], target);
    // A file that did not exist: Claude's Write before it knows, every agent's creation.
    if (edits.every((e) => e.old === null) && (!own || m![1].toLowerCase() === "write")) verb = running ? "Creating" : "Created";
    else if (!own) verb = VERBS.edit[tense];
  }
  return { sort, verb, target: firstLine(tidy(target)), detail, edits, added, deleted, exit };
}

/** The project's artifacts live in a folder beside the branch's; by their own name they are found. */
const tidy = (path: string) => path.replace(/^\/\S*\/\.artifacts\//, "artifacts/");

const firstLine = (s: string) => {
  const i = s.indexOf("\n");
  return i < 0 ? s : `${s.slice(0, i)} …`;
};

// --- many calls in a row ----------------------------------------------------------------

type SummaryKey = "read" | "write" | "edit" | "delete" | "move" | "search" | "execute" | "fetch" | "think" | "other";

const COUNTED: Record<SummaryKey, (n: number) => string> = {
  read: (n) => `read ${n === 1 ? "1 file" : `${n} files`}`,
  write: (n) => `wrote ${n === 1 ? "1 file" : `${n} files`}`,
  edit: (n) => `edited ${n === 1 ? "1 file" : `${n} files`}`,
  delete: (n) => `deleted ${n === 1 ? "1 file" : `${n} files`}`,
  move: (n) => `moved ${n === 1 ? "1 file" : `${n} files`}`,
  search: (n) => `searched ${n === 1 ? "once" : `${n} times`}`,
  execute: (n) => `ran ${n === 1 ? "1 command" : `${n} commands`}`,
  fetch: (n) => `fetched ${n === 1 ? "1 page" : `${n} pages`}`,
  think: (n) => `thought ${n === 1 ? "once" : `${n} times`}`,
  other: (n) => `used ${n === 1 ? "1 tool" : `${n} tools`}`,
};

function summaryBucket(it: ItemOf<"tool">): { key: SummaryKey; files?: string[] } {
  const sort = toolSort(it);
  const edits = toolEdits(it.payload.raw);
  const title = (it.payload.title || it.live?.input || "").trim();
  if (sort === "edit" || edits.length > 0) {
    const isCreate = edits.length > 0 ? edits.every((e) => e.old === null) : /^(write|create)\b/i.test(title);
    const files = edits.length > 0 ? [...new Set(edits.map((e) => e.path).filter(Boolean))] : undefined;
    return { key: isCreate ? "write" : "edit", files };
  }
  return { key: sort };
}

/** "Read 5 files, edited 3 files, ran 2 commands": what a run of calls did, in the order it first did each. */
export function summarize(items: ItemOf<"tool">[]): string {
  const order: SummaryKey[] = [];
  const counts = new Map<SummaryKey, number>();
  const paths = new Map<SummaryKey, Set<string>>();
  for (const it of items) {
    const { key, files } = summaryBucket(it);
    if (!counts.has(key) && !paths.has(key)) order.push(key);
    if (files && files.length > 0) {
      let set = paths.get(key);
      if (!set) {
        set = new Set<string>();
        paths.set(key, set);
      }
      for (const f of files) set.add(f);
    } else {
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  const parts = order.map((key) => {
    const n = (paths.get(key)?.size ?? 0) + (counts.get(key) ?? 0);
    return COUNTED[key](n);
  });
  const text = parts.join(", ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Total added and deleted lines across a group of tool calls. */
export function groupStats(items: ItemOf<"tool">[]): { added: number; deleted: number } {
  let added = 0;
  let deleted = 0;
  for (const it of items) {
    for (const e of toolEdits(it.payload.raw)) {
      for (const r of diffLines(e.old ?? "", e.new)) {
        if (r.kind === "add") added++;
        else if (r.kind === "del") deleted++;
      }
    }
  }
  return { added, deleted };
}

/**
 * Whether a call may be folded into a run with its neighbours: finished, succeeded, and not a Turnout note.
 * Failed calls, in-progress/pending/background calls, and non-zero exits stay visible on their own.
 */
export function foldable(it: TimelineItem): it is ItemOf<"tool"> {
  if (it.kind !== "tool" || it.payload.status !== "completed") return false;
  if (isObject(it.payload.raw) && typeof it.payload.raw.turnout === "string") return false;
  if (typeof (it.payload.raw as { exitCode?: unknown })?.exitCode === "number" && (it.payload.raw as { exitCode: number }).exitCode !== 0) return false;
  return true;
}

// --- diffs ------------------------------------------------------------------------------

/** Beyond this many cells the comparison is not worth it: everything old goes, everything new comes. */
const MAX_CELLS = 4_000_000;

const splitLines = (s: string) => (s === "" ? [] : s.replace(/\n$/, "").split("\n"));

/** Line by line: what stayed, went and came (longest common subsequence, common ends first). */
export function diffLines(oldText: string, newText: string): { kind: "ctx" | "add" | "del"; text: string }[] {
  const a = splitLines(oldText);
  const b = splitLines(newText);
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const head = a.slice(0, start).map((text) => ({ kind: "ctx" as const, text }));
  const tail = a.slice(endA).map((text) => ({ kind: "ctx" as const, text }));
  const x = a.slice(start, endA);
  const y = b.slice(start, endB);
  const middle: { kind: "ctx" | "add" | "del"; text: string }[] = [];
  if (x.length * y.length > MAX_CELLS) {
    middle.push(...x.map((text) => ({ kind: "del" as const, text })), ...y.map((text) => ({ kind: "add" as const, text })));
  } else {
    // lcs[i][j]: length of the common subsequence of x[i..] and y[j..].
    const w = y.length + 1;
    const lcs = new Uint32Array((x.length + 1) * w);
    for (let i = x.length - 1; i >= 0; i--)
      for (let j = y.length - 1; j >= 0; j--) lcs[i * w + j] = x[i] === y[j] ? lcs[(i + 1) * w + j + 1] + 1 : Math.max(lcs[(i + 1) * w + j], lcs[i * w + j + 1]);
    let i = 0;
    let j = 0;
    while (i < x.length || j < y.length) {
      if (i < x.length && j < y.length && x[i] === y[j]) {
        middle.push({ kind: "ctx", text: x[i] });
        i++;
        j++;
      } else if (i < x.length && (j === y.length || lcs[(i + 1) * w + j] >= lcs[i * w + j + 1])) {
        // Removed lines before added ones, as Git shows them.
        middle.push({ kind: "del", text: x[i++] });
      } else middle.push({ kind: "add", text: y[j++] });
    }
  }
  return [...head, ...middle, ...tail];
}

/** Unchanged lines kept around each change. */
const CONTEXT = 3;

/**
 * An edit as numbered rows for `Patch`'s painter: long unchanged stretches fold into a `hunk` row that says how many
 * lines it skips. Numbers only when the agent said where the edit begins, or the file is new.
 */
export function editRows(e: FileEdit): DiffRow[] {
  const lines = diffLines(e.old ?? "", e.new);
  // A new file begins at its first line.
  const numbered = e.line !== undefined || e.old === null;
  let a = e.line ?? 1;
  let b = e.line ?? 1;
  const rows: DiffRow[] = lines.map((l) => {
    const row: DiffRow = { kind: l.kind, text: l.text };
    if (numbered) {
      if (l.kind !== "add") row.old = a++;
      if (l.kind !== "del") row.new = b++;
    }
    return row;
  });
  const near = rows.map(() => false);
  rows.forEach((r, i) => {
    if (r.kind === "ctx") return;
    for (let k = Math.max(0, i - CONTEXT); k <= Math.min(rows.length - 1, i + CONTEXT); k++) near[k] = true;
  });
  const changed = rows.some((r) => r.kind !== "ctx");
  const out: DiffRow[] = [];
  for (let i = 0; i < rows.length; ) {
    if (near[i] || !changed) {
      out.push(rows[i++]);
      continue;
    }
    let j = i;
    while (j < rows.length && !near[j]) j++;
    // Folding one or two lines saves nothing.
    if (j - i <= 2) out.push(...rows.slice(i, j));
    else out.push({ kind: "hunk", text: `${j - i} unchanged lines` });
    i = j;
  }
  return out;
}

// --- reads ------------------------------------------------------------------------------

/**
 * The text of a file the agent read: without the code fence and the line numbers agents put in front (`12\tcode`),
 * which become the gutter. Null when the call holds no text.
 */
export function readContent(raw: unknown): { rows: DiffRow[]; more?: string } | null {
  const text = contentText(raw);
  if (text === null) return null;
  const lines = text.split("\n");
  const numbered = lines.length > 0 && lines.every((l, i) => /^\s*\d+[\t→]/.test(l) || (i === lines.length - 1 && /^\[.*\]$/.test(l)));
  let more: string | undefined;
  if (numbered && /^\[.*\]$/.test(lines.at(-1)!)) more = lines.pop()!.slice(1, -1);
  const rows = lines.map((l): DiffRow => {
    if (!numbered) return { kind: "ctx", text: l };
    const m = /^\s*(\d+)[\t→](.*)$/.exec(l)!;
    return { kind: "ctx", text: m[2], new: Number(m[1]) };
  });
  return { rows, more };
}

/** The text content of a call, without the fence agents wrap it in (which may be longer than three backticks). */
export function contentText(raw: unknown): string | null {
  if (!isObject(raw) || !Array.isArray(raw.content)) return null;
  const texts = raw.content
    .filter(isObject)
    .map((c) => (c.type === "content" && isObject(c.content) && typeof c.content.text === "string" ? c.content.text : ""))
    .filter(Boolean);
  if (!texts.length) return null;
  return unfence(texts.join("\n"));
}

export function unfence(text: string): string {
  const m = /^(`{3,})[^\n]*\n([\s\S]*?)\n?\1\s*$/.exec(text);
  return m ? m[2] : text;
}

// --- what a command printed ---------------------------------------------------------------

export type AnsiSpan = { text: string; tone?: "err" | "ok" | "warn" | "faint"; bold?: boolean };

/**
 * Terminal output as spans: red, green and yellow keep their meaning (in the app's own colours), bold and dim stay,
 * every other escape goes. A carriage return starts its line again, as a terminal would.
 */
export function ansi(text: string): AnsiSpan[] {
  const lines = text.split("\n").map((l) => {
    const parts = l.replace(/\r$/, "").split("\r");
    return parts[parts.length - 1];
  });
  const clean = lines.join("\n");
  const out: AnsiSpan[] = [];
  let tone: AnsiSpan["tone"];
  let bold = false;
  // SGR sequences are read; other CSI, OSC and lone escapes are dropped.
  const re = /\x1b\[([0-9;]*)m|\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][A-Za-z0-9]|\x1b./g;
  let last = 0;
  const push = (s: string) => {
    if (!s) return;
    const prev = out.at(-1);
    if (prev && prev.tone === tone && !!prev.bold === bold) prev.text += s;
    else out.push({ text: s, ...(tone ? { tone } : {}), ...(bold ? { bold } : {}) });
  };
  for (const m of clean.matchAll(re)) {
    push(clean.slice(last, m.index));
    last = m.index + m[0].length;
    if (m[1] === undefined) continue;
    const codes = m[1] === "" ? [0] : m[1].split(";").map(Number);
    for (let i = 0; i < codes.length; i++) {
      const c = codes[i];
      if (c === 0) {
        tone = undefined;
        bold = false;
      } else if (c === 1) bold = true;
      else if (c === 2) tone = "faint";
      else if (c === 22) bold = false;
      else if (c === 31 || c === 91) tone = "err";
      else if (c === 32 || c === 92) tone = "ok";
      else if (c === 33 || c === 93) tone = "warn";
      else if (c === 39 || (c >= 30 && c <= 37) || (c >= 90 && c <= 97)) tone = undefined;
      else if (c === 38 || c === 48) i += codes[i + 1] === 5 ? 2 : codes[i + 1] === 2 ? 4 : 0;
    }
  }
  push(clean.slice(last));
  return out;
}

/** What a command printed: its terminal output, else the text the agent reported. */
export function commandOutput(raw: unknown): string | null {
  if (!isObject(raw)) return null;
  if (typeof raw.rawOutput === "string" && raw.rawOutput.trim()) return raw.rawOutput.replace(/\s+$/, "");
  if (isObject(raw.rawOutput)) {
    const o = raw.rawOutput;
    const parts = [o.stdout, o.stderr, o.output, o.formatted_output, o.aggregated_output].filter((s): s is string => typeof s === "string" && !!s.trim());
    if (parts.length) return parts.join("\n").replace(/\s+$/, "");
  }
  const text = contentText(raw);
  return text?.trim() ? text.replace(/\s+$/, "") : null;
}
