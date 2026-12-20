// The sidebar's tree of a project, pure and tested (`sidebar.test.ts`): its branches, the one with the newest work
// first, each with its chats, the settled ones apart, and archived branches in a group of their own.
//
// The rules:
// * A subagent is listed under the chat that started it (`lib/family.ts`), wherever its own branch is, while it works and
//   after; a finished one-shot goes, as on the timeline (`shownBelow`). So a branch only subagents work on (one a subagent
//   made) has no row of its own: it is reached through them. It gets one only as the default branch, or while a page
//   other than its subagent's chat (Code, Terminal, App) is on it.
// * Archived branches are in the Archived group, also while the page is on one (the group opens then). A branch the
//   Hub has no lane for (deleted) goes there too, unless an agent is at work on it (a chat just made on a new branch).
// * "N settled" under a branch lists exactly its own settled chats; their subagents go with them.
// * "Needs you" and "working" roll up from a chat and the subagents under it to the branch it is listed on, so a folded
//   branch still says so. A settled family says nothing.
import type { Block, BlockStatus, BranchLane } from "../bindings";
import { buildFamily, descendants, needsYouInFamily, shownBelow, type Family } from "./family";
import { isArchived } from "./graph";

export type BranchNode = {
  branch: string;
  lane?: BranchLane;
  /** Its chats of their own (not subagents), not settled, newest first. */
  chats: Block[];
  /** Its settled chats (not subagents), newest first. */
  settled: Block[];
  /** A chat here, or one of its subagents (wherever they work), needs the user. */
  needs: boolean;
  /** An agent works here, or a subagent of a chat here does. */
  working: boolean;
  /** When something last happened here (ms). */
  at: number;
  /** Every chat listed under it: its own, settled or not, and the subagents below them. */
  listed: ReadonlySet<string>;
};

export type ProjectTree = { family: Family<Block>; branches: BranchNode[]; archived: BranchNode[] };

const ts = (b: Block) => b.updated_at || b.created_at;
const BUSY: ReadonlySet<BlockStatus> = new Set(["running", "queued_for_lease", "needs_approval"]);

/** A chat that says "needs you": its own question, a subagent's, or its family's pause. */
export function needsYou(family: Family<Block>, b: Block): boolean {
  return b.status === "needs_approval" || (!family.parent.has(b.id) && needsYouInFamily(family, b));
}

export function projectTree(o: {
  /** The Hub's lanes; `undefined` while the graph isn't loaded (then no branch counts as gone). */
  lanes: readonly BranchLane[] | undefined;
  chats: readonly Block[];
  settled: ReadonlySet<string>;
  defaultBranch?: string;
  /** The branch the page is about: listed even with nothing on it. */
  current?: string;
  /** The chat the page shows, if it shows one. */
  currentChat?: string | null;
}): ProjectTree {
  const family = buildFamily(o.chats);
  const lanes = new Map((o.lanes ?? []).map((l) => [l.branch, l]));
  const tops = o.chats.filter((c) => !family.parent.has(c.id));
  const onBranch = new Map<string, Block[]>();
  for (const c of o.chats) onBranch.set(c.branch, [...(onBranch.get(c.branch) ?? []), c]);
  const ownChats = new Set(tops.map((c) => c.branch));

  const names = new Set<string>();
  // The Hub's own branches (not those only origin has), every branch with a chat of its own, the default and the page's.
  for (const l of o.lanes ?? []) if (l.on_hub !== false) names.add(l.branch);
  for (const c of tops) names.add(c.branch);
  if (o.defaultBranch) names.add(o.defaultBranch);
  if (o.current) names.add(o.current);
  // Only subagents work there: they are under their parents. The page on one of them is on that chat, not the branch.
  const subagentsOnly = (branch: string) => !ownChats.has(branch) && !!onBranch.get(branch)?.length;
  const listed = (branch: string) =>
    !subagentsOnly(branch) || branch === o.defaultBranch || (branch === o.current && !onBranch.get(branch)!.some((c) => c.id === o.currentChat));

  const nodes = [...names].filter(listed).map((branch): BranchNode => {
    const lane = lanes.get(branch);
    const own = tops.filter((c) => c.branch === branch).sort((a, b) => ts(b) - ts(a));
    const live = own.filter((c) => !o.settled.has(c.id));
    const below = live.flatMap((c) => shownBelow(family, c.id).map((d) => d.block));
    return {
      branch,
      lane,
      chats: live,
      settled: own.filter((c) => o.settled.has(c.id)),
      needs: live.some((c) => needsYou(family, c)),
      working: [...live, ...below].some((c) => c.status === "running"),
      at: Math.max(lane?.last_activity_at ?? 0, lane?.tip?.committed_at ?? 0, ...own.map(ts), ...below.map(ts)),
      listed: new Set(own.flatMap((c) => [c.id, ...descendants(family, c.id).map((d) => d.block.id)])),
    };
  });
  const order = (a: BranchNode, b: BranchNode) => b.at - a.at || a.branch.localeCompare(b.branch);
  const gone = (n: BranchNode) =>
    !!o.lanes && !n.lane && n.branch !== o.current && n.branch !== o.defaultBranch && ![...n.chats, ...n.settled].some((c) => BUSY.has(c.status));
  const away = (n: BranchNode) => (!!n.lane && isArchived(n.lane)) || gone(n);
  return { family, branches: nodes.filter((n) => !away(n)).sort(order), archived: nodes.filter(away).sort(order) };
}

/**
 * Whether a branch starts unfolded: the page is on it or on a chat listed under it (a subagent working on another
 * branch, say), or it has chats that aren't settled. The user's choice wins.
 */
export function unfolded(n: BranchNode, o: { current?: string; currentChat?: string | null; chosen?: boolean }): boolean {
  if (o.chosen !== undefined) return o.chosen;
  return n.branch === o.current || (!!o.currentChat && n.listed.has(o.currentChat)) || n.chats.length > 0;
}
