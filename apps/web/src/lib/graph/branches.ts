// What a branch is at the moment: being worked on or quiet, and whether it gets a line of its own. Being merged is
// a fact about a branch (see `mergesOf`), never an end: it goes on, and is only put away when the user archives it.
import type { Block, BlockDependency, BranchLane, BranchMerge } from "../../bindings";

const DAY = 86_400_000;

/** No activity for this long: the branch stops at its last activity instead of running to Now. */
export const CURRENT_MS = 3 * DAY;
/** Uncommitted work and open pull requests keep a branch at Now for longer. */
export const OPEN_MS = 14 * DAY;
/** Branches without chats get a lane only this long after their last commit, newest first. */
export const RECENT_MS = 7 * DAY;
export const MAX_CHATLESS = 6;

/** `current` reaches Now. `idle` stopped at its last activity. */
export type LaneState = "spine" | "current" | "idle";

/** Its work is in another branch and nothing new came since. Information: the branch is still a branch. */
export const isMerged = (lane: BranchLane) => !!lane.merged_into || lane.pr?.state === "merged";

/** Put away by the user: no line on the timeline, not offered in pickers, its chats under "Archived". */
export const isArchived = (lane: BranchLane) => lane.archived_at != null;

/**
 * The ONE rule for archived branches: they are hidden from every default view (timeline lines, pickers, the project's
 * branch list, the sidebar's chats) and shown only where the user asks for them (the branch panel's Archived filter,
 * the sidebar's Archived group, a link or the page they are on). This is the names a picker offers: archived ones are
 * left out, except those in `keep` (the branch the page is on, what is chosen already), which must stay selectable.
 */
export function pickable(names: readonly string[], lanes: readonly BranchLane[] | undefined, keep: readonly (string | null | undefined)[] = []): string[] {
  const away = new Set(lanes?.filter(isArchived).map((l) => l.branch));
  for (const k of keep) if (k) away.delete(k);
  return names.filter((b) => !away.has(b));
}

/** The lanes that default views draw or list: not archived. */
export const unarchived = (lanes: readonly BranchLane[]): BranchLane[] => lanes.filter((l) => !isArchived(l));

/** Every time the branch went into another one, oldest first (each is a curve on the timeline). Squash merges
 *  that Turnout only noticed (`merged_into` without a record) count too. */
export function mergesOf(lane: BranchLane): BranchMerge[] {
  const all = [...(lane.merges ?? [])];
  const m = lane.merged_into;
  if (m && !all.some((x) => x.base === m.base && x.commit === m.commit)) all.push(m);
  return all.sort((a, b) => a.merged_at - b.merged_at);
}

const WAITING = new Set<Block["status"]>(["planned", "blocked", "queued_for_lease"]);
/** Gone from Turnout and origin, only its chats are left. A branch whose first chat never started isn't there either. */
export const isDeleted = (l: BranchLane) => l.on_hub === false && !l.on_origin && l.blocks.some((b) => !WAITING.has(b.status));

const LIVE = new Set<Block["status"]>(["running", "queued_for_lease", "needs_approval"]);
export const isLive = (b: Block) => LIVE.has(b.status);

/** A merge into this branch that isn't finished: what comes in, the chat whose Reconcile step finishes it, and
 *  whether that waits for the user (the chat asks, or nobody works on it). */
export function reconciling(lane: BranchLane): { source: string; chat: Block | undefined; needsYou: boolean } | null {
  const r = lane.reconcile;
  if (!r) return null;
  const chat = lane.blocks.find((b) => b.id === r.block_id);
  return { source: r.source, chat, needsYou: !chat || chat.status === "needs_approval" || !isLive(chat) };
}

/** Newest sign of life. */
export function lastActivity(lane: BranchLane): number {
  let t = Math.max(lane.last_activity_at ?? 0, lane.tip?.committed_at ?? 0, lane.created_at ?? 0, lane.dirty?.synced_at ?? 0);
  for (const b of lane.blocks) t = Math.max(t, b.created_at, b.updated_at);
  return t;
}

export function firstActivity(lane: BranchLane): number {
  const seen = [lane.created_at ?? 0, ...lane.blocks.map((b) => b.created_at)].filter((t) => t > 0);
  return seen.length ? Math.min(...seen) : lane.tip?.committed_at || lastActivity(lane);
}

export function laneState(lane: BranchLane, o: { defaultBranch?: string; settled?: ReadonlySet<string>; now: number }): LaneState {
  if (lane.branch === o.defaultBranch) return "spine";
  if (isDeleted(lane)) return "idle";
  if (lane.blocks.some(isLive)) return "current";
  const last = lastActivity(lane);
  const age = last ? o.now - last : 0;
  const openPr = lane.pr?.state === "open" || lane.pr?.state === "draft";
  if (lane.dirty || (openPr && lane.blocks.length)) return age < OPEN_MS ? "current" : "idle";
  if (!lane.blocks.length && !lane.created_at && last) return "idle"; // someone else's branch
  if (lane.blocks.length && lane.blocks.every((b) => o.settled?.has(b.id))) return "idle";
  return age < CURRENT_MS ? "current" : "idle";
}

/** Split branches into those with a lane and those that are only a mark. Archived ones are neither, unless one is
 *  asked for (`pinned`: the user looks at it). */
export function splitBranches(
  lanes: BranchLane[],
  o: { defaultBranch?: string; pinned?: ReadonlySet<string>; now: number },
): { shown: BranchLane[]; quiet: BranchLane[] } {
  const shown = new Set<BranchLane>();
  const recent: BranchLane[] = [];
  const away = new Set(lanes.filter((l) => isArchived(l) && !o.pinned?.has(l.branch)));
  for (const l of lanes) {
    if (away.has(l)) continue;
    const last = lastActivity(l);
    if (l.branch === o.defaultBranch || o.pinned?.has(l.branch) || l.blocks.length || l.dirty || !last) shown.add(l);
    else if (l.created_at && o.now - last < OPEN_MS) shown.add(l);
    else if (!isMerged(l) && o.now - last < RECENT_MS) recent.push(l);
  }
  recent.sort((a, b) => lastActivity(b) - lastActivity(a) || a.branch.localeCompare(b.branch));
  for (const l of recent.slice(0, MAX_CHATLESS)) shown.add(l);
  return { shown: lanes.filter((l) => shown.has(l)), quiet: lanes.filter((l) => !shown.has(l) && !away.has(l)) };
}

/** Topological order over the DAG, ties broken by creation time. */
export function topoBlocks(blocks: Block[], deps: BlockDependency[]): Block[] {
  const cmp = (a: Block, b: Block) => a.created_at - b.created_at || a.id.localeCompare(b.id);
  const byId = new Map(blocks.map((b) => [b.id, b]));
  const links = deps.filter((d) => byId.has(d.parent_block_id) && byId.has(d.child_block_id));
  if (!links.length) return [...blocks].sort(cmp);
  const indeg = new Map<string, number>(blocks.map((b) => [b.id, 0]));
  const children = new Map<string, string[]>();
  for (const d of links) {
    indeg.set(d.child_block_id, indeg.get(d.child_block_id)! + 1);
    children.set(d.parent_block_id, [...(children.get(d.parent_block_id) ?? []), d.child_block_id]);
  }
  const ready = blocks.filter((b) => indeg.get(b.id) === 0).sort(cmp);
  const out: Block[] = [];
  for (let i = 0; i < ready.length; i++) {
    const b = ready[i];
    out.push(b);
    for (const c of children.get(b.id) ?? []) {
      const n = indeg.get(c)! - 1;
      indeg.set(c, n);
      if (n > 0) continue;
      const block = byId.get(c)!;
      const at = ready.findIndex((r, j) => j > i && cmp(block, r) < 0);
      ready.splice(at < 0 ? ready.length : at, 0, block);
    }
  }
  if (out.length < blocks.length) {
    const placed = new Set(out);
    out.push(...blocks.filter((b) => !placed.has(b)).sort(cmp));
  }
  return out;
}
