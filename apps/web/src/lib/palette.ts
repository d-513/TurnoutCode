// The command palette's list (Ctrl+K / ⌘K, `components/Palette.tsx`): what is offered and in which order. Pure and
// tested (`palette.test.ts`).
//
// Empty query: what you visited lately (most recent first), then chats that need you, then chats at work, then the
// rest, newest first. A query: every word must be found in the title, detail or keywords, as a piece of text (best),
// as the first letters of words ("fl" → "feat/login") or as letters in order; recent things rise, settled chats sink a
// little, equal ones go newest first.
import type { BlockStatus } from "../bindings";
import type { Place } from "./places";

export type PaletteKind = "chat" | "branch" | "place" | "file" | "setting" | "action" | "project" | "dashboard";

export type PaletteItem = {
  /** Unique in the list. */
  id: string;
  kind: PaletteKind;
  title: string;
  /** Where it is: "webshop › feat/login". */
  detail?: string;
  /** Opening it goes here … */
  href?: string;
  /** … or does this. */
  run?: () => void;
  /** Other words it is found by, not shown. */
  keywords?: string;
  /** Chats. */
  status?: BlockStatus;
  pinned?: boolean;
  settled?: boolean;
  /** Places: which one, for its icon (`components/PlaceIcon.tsx`). */
  place?: Place;
  /** The branch its title starts with (branches, a branch's places): drawn as a branch name. */
  branch?: string;
  /** Last change, Unix ms; newer first among equals. */
  at?: number;
};

export const KIND_WORD: Record<PaletteKind, string> = {
  chat: "Chat",
  branch: "Branch",
  place: "Place",
  file: "File",
  setting: "Setting",
  action: "Action",
  project: "Project",
  dashboard: "Dashboard",
};

/** Half-open `[start, end)` ranges of a text. */
export type Range = [number, number];

const words = (q: string) => q.toLowerCase().split(/\s+/).filter(Boolean);

/** Where words start: the first letter, a letter after a non-letter, an upper-case letter after a lower-case one. */
function wordStarts(text: string): number[] {
  const out: number[] = [];
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (!/[\p{L}\p{N}]/u.test(c)) continue;
    const prev = text[i - 1];
    if (i === 0 || !/[\p{L}\p{N}]/u.test(prev) || (/\p{Lu}/u.test(c) && /\p{Ll}/u.test(prev))) out.push(i);
  }
  return out;
}

type Found = { tier: number; at: number[] };

/**
 * How `token` (lower case) is in `text`: 3 = a piece of it (+1 at a word start), 2 = first letters of its words, in a
 * row, 1 = its letters in order. `at` = the matched positions.
 */
function find(text: string, token: string): Found | null {
  const low = text.toLowerCase();
  const starts = wordStarts(text);
  const i = low.indexOf(token);
  if (i >= 0) {
    // Prefer an occurrence at a word start.
    const atStart = starts.find((s) => low.startsWith(token, s));
    const from = atStart ?? i;
    return { tier: atStart !== undefined ? 4 : 3, at: Array.from({ length: token.length }, (_, k) => from + k) };
  }
  // First letters: each letter of the token is the start of a word, words in order (not necessarily next to each other).
  if (token.length >= 2) {
    const at: number[] = [];
    let w = 0;
    for (const c of token) {
      while (w < starts.length && low[starts[w]] !== c) w++;
      if (w === starts.length) break;
      at.push(starts[w++]);
    }
    if (at.length === token.length) return { tier: 2, at };
  }
  const at: number[] = [];
  let j = 0;
  for (const c of token) {
    j = low.indexOf(c, j);
    if (j < 0) return null;
    at.push(j++);
  }
  // Letters scattered far apart match nearly anything: only close together.
  return at[at.length - 1] - at[0] < Math.max(6, token.length * 3) ? { tier: 1, at } : null;
}

/** Score of an item for a query (higher is better), or null when a word isn't in it. */
export function matchScore(item: PaletteItem, query: string): number | null {
  const tokens = words(query);
  if (!tokens.length) return 0;
  const fields = [item.title, item.detail ?? "", item.keywords ?? ""];
  // A word in the title counts fully, in the detail a little less, in the keywords less again.
  const weight = [1, 0.7, 0.5];
  let score = 0;
  for (const t of tokens) {
    let best = 0;
    fields.forEach((f, k) => {
      if (!f) return;
      const m = find(f, t);
      // Scattered letters count in the title only.
      if (m && (m.tier > 1 || k === 0)) best = Math.max(best, m.tier * weight[k]);
    });
    if (!best) return null;
    score += best;
  }
  const title = item.title.toLowerCase();
  const q = tokens.join(" ");
  if (title === q) score += 3;
  else if (title.startsWith(q)) score += 2;
  else if (tokens.length > 1 && title.includes(q)) score += 1;
  return score;
}

/** Position of the item in `recent` (ids or addresses, most recent first), else -1. */
export function recentIndex(item: PaletteItem, recent: readonly string[]): number {
  return recent.findIndex((r) => r === item.id || (item.href !== undefined && r === item.href));
}

const newer = (a: PaletteItem, b: PaletteItem) => (b.at ?? 0) - (a.at ?? 0);

/**
 * The list for `query`, best first, at most `limit`. With an empty query only things visited lately come before the
 * chats; files only when visited (they are thousands); settled chats come last.
 */
export function rankPalette(items: readonly PaletteItem[], query: string, recent: readonly string[], limit = 50): PaletteItem[] {
  if (!words(query).length) {
    const first: { item: PaletteItem; r: number }[] = [];
    const taken = new Set<number>();
    const rest: PaletteItem[] = [];
    for (const item of items) {
      const r = recentIndex(item, recent);
      // One item per visited address (a project and its Timeline are the same page).
      if (r >= 0 && !taken.has(r)) {
        taken.add(r);
        first.push({ item, r });
      } else if (item.kind !== "file") rest.push(item);
    }
    first.sort((a, b) => a.r - b.r);
    const rank = (i: PaletteItem) =>
      i.settled ? 5 : i.kind !== "chat" ? 4 : i.status === "needs_approval" ? 0 : i.status === "running" ? 1 : i.pinned ? 2 : 3;
    rest.sort((a, b) => rank(a) - rank(b) || newer(a, b));
    return [...first.map((f) => f.item), ...rest].slice(0, limit);
  }
  const scored: { item: PaletteItem; score: number }[] = [];
  for (const item of items) {
    let score = matchScore(item, query);
    if (score === null) continue;
    const r = recentIndex(item, recent);
    if (r >= 0) score += Math.max(1, 3 - r * 0.1);
    if (item.pinned) score += 0.5;
    if (item.settled) score -= 1;
    scored.push({ item, score });
  }
  scored.sort((a, b) => b.score - a.score || newer(a.item, b.item));
  return scored.slice(0, limit).map((s) => s.item);
}

/** What of `title` matches `query` as text or first letters, to draw in medium weight: merged, sorted ranges. */
export function highlight(title: string, query: string): Range[] {
  const at = new Set<number>();
  // Scattered letters are not marked: they are often a word found in the detail instead.
  for (const t of words(query)) {
    const m = find(title, t);
    if (m && m.tier >= 2) for (const i of m.at) at.add(i);
  }
  const sorted = [...at].sort((a, b) => a - b);
  const out: Range[] = [];
  for (const i of sorted) {
    const last = out[out.length - 1];
    if (last && last[1] === i) last[1] = i + 1;
    else out.push([i, i + 1]);
  }
  return out;
}
