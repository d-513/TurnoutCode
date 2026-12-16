// Chats that started other chats. A subagent is an ordinary chat whose `started_by` names another chat and is not
// `detached`; a detached chat is a top-level chat that only remembers who wrote its first message. Pure and tested.
import type { Block, BlockStatus } from "../bindings";

/** What these functions need of a chat. */
export type Member = Pick<Block, "id" | "status" | "branch" | "created_at" | "started_by" | "family_paused">;

/** The chat that started this one as its subagent; `null` for top-level chats, detached ones too. */
export const parentOf = (b: Pick<Block, "started_by">): string | null => (b.started_by && !b.started_by.detached ? b.started_by.chat : null);

export interface Family<T extends Member = Member> {
  /** Direct subagents, oldest first. Only parents that are among the chats count. */
  children: Map<string, T[]>;
  /** Of every subagent whose parent is among the chats. */
  parent: Map<string, T>;
}

export function buildFamily<T extends Member>(chats: readonly T[]): Family<T> {
  const byId = new Map(chats.map((c) => [c.id, c]));
  const children = new Map<string, T[]>();
  const parent = new Map<string, T>();
  for (const c of chats) {
    const p = parentOf(c);
    const up = p ? byId.get(p) : undefined;
    // A chat is never its own ancestor, whatever the data says.
    if (!up || up.id === c.id || ancestry(byId, up.id).has(c.id)) continue;
    parent.set(c.id, up);
    children.set(up.id, [...(children.get(up.id) ?? []), c]);
  }
  for (const list of children.values()) list.sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
  return { children, parent };
}

/** `id` and the chats above it, as far as the data goes. */
function ancestry<T extends Member>(byId: Map<string, T>, id: string): Set<string> {
  const seen = new Set<string>();
  for (let c = byId.get(id); c && !seen.has(c.id); ) {
    seen.add(c.id);
    const p = parentOf(c);
    c = p ? byId.get(p) : undefined;
  }
  return seen;
}

/** Everything below `id`, parents before their subagents, with how far below. */
export function descendants<T extends Member>(f: Family<T>, id: string): { block: T; depth: number }[] {
  const out: { block: T; depth: number }[] = [];
  const walk = (of: string, depth: number) => {
    for (const c of f.children.get(of) ?? []) {
      out.push({ block: c, depth });
      walk(c.id, depth + 1);
    }
  };
  walk(id, 1);
  return out;
}

/** The chat at the top of the family of `id`. */
export function rootOf<T extends Member>(f: Family<T>, c: T): T {
  let top = c;
  for (let up = f.parent.get(top.id); up; up = f.parent.get(top.id)) top = up;
  return top;
}

const WORKING: ReadonlySet<BlockStatus> = new Set(["running", "queued_for_lease"]);

export interface Summary {
  total: number;
  /** Working now: the moving bar. */
  running: number;
  needsYou: number;
  failed: number;
}

export function summarise(blocks: readonly Pick<Block, "status">[]): Summary {
  return {
    total: blocks.length,
    running: blocks.filter((b) => WORKING.has(b.status)).length,
    needsYou: blocks.filter((b) => b.status === "needs_approval").length,
    failed: blocks.filter((b) => b.status === "failed").length,
  };
}

/** All subagents below a chat, however deep. */
export const familySummary = <T extends Member>(f: Family<T>, id: string): Summary => summarise(descendants(f, id).map((d) => d.block));

/** "3 subagents running", "3 subagents, 1 running", "1 subagent"; nothing for none. */
export function subagentWords(s: Summary): string {
  if (!s.total) return "";
  const all = `${s.total} subagent${s.total === 1 ? "" : "s"}`;
  if (!s.running) return all;
  return s.running === s.total ? `${all} running` : `${all}, ${s.running} running`;
}

/** The short form for a list that already says "Subagents". */
export function stateWords(s: Summary): string {
  if (s.needsYou) return `${s.needsYou} need${s.needsYou === 1 ? "s" : ""} you`;
  if (s.running) return `${s.running} running`;
  if (s.failed) return `${s.failed} failed`;
  return "";
}

/**
 * Whether a chat or anything below it needs the user: a subagent's question is the parent's, because the parent is
 * what the user opened. So is the pause of a family that used up its turns.
 */
export function needsYouInFamily<T extends Member>(f: Family<T>, c: T): boolean {
  return c.status === "needs_approval" || c.family_paused || familySummary(f, c.id).needsYou > 0;
}

/**
 * Subagents on the branch of the chat above them are folded into that chat on the timeline: they have no sheet of
 * their own. Maps each of them to the chat that carries them (the nearest one above that is not folded itself).
 */
export function foldedInto<T extends Member>(f: Family<T>): Map<string, T> {
  const folded = new Map<string, T>();
  const carrier = (c: T): T | null => {
    const up = f.parent.get(c.id);
    if (!up || up.branch !== c.branch) return null;
    return carrier(up) ?? up;
  };
  for (const list of f.children.values()) {
    for (const c of list) {
      const to = carrier(c);
      if (to) folded.set(c.id, to);
    }
  }
  return folded;
}

/** The chats in the order of a list: top-level ones as given, each followed by everything below it. */
export function nest<T extends Member>(chats: readonly T[], f: Family<T> = buildFamily(chats)): { block: T; depth: number }[] {
  const out: { block: T; depth: number }[] = [];
  for (const c of chats) {
    if (f.parent.has(c.id)) continue;
    out.push({ block: c, depth: 0 }, ...descendants(f, c.id));
  }
  return out;
}
