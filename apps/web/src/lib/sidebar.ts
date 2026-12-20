// The sidebar's tree of a project, pure and tested (`sidebar.test.ts`): its branches, the one with the newest work
// first, each with its chats (subagents under the chat that started them, `lib/family.ts`), the settled ones apart,
// and archived branches in a group of their own. "Needs you" and "working" roll up from a chat to its branch, so a
// folded branch still says so.
import type { Block, BranchLane } from "../bindings";
import { buildFamily, needsYouInFamily, rootOf, spent, type Family } from "./family";
import { isArchived } from "./graph";

export type BranchNode = {
  branch: string;
  lane?: BranchLane;
  /** Its chats of their own (not subagents), not settled, newest first. */
  chats: Block[];
  /** Its settled chats, newest first. */
  settled: Block[];
  /** A chat here, or one of its subagents, needs the user. */
  needs: boolean;
  /** An agent works here. */
  working: boolean;
  /** When something last happened here (ms). */
  at: number;
};

export type ProjectTree = { family: Family<Block>; branches: BranchNode[]; archived: BranchNode[] };

const ts = (b: Block) => b.updated_at || b.created_at;

/** A chat that says "needs you": its own question, a subagent's, or its family's pause. */
export function needsYou(family: Family<Block>, b: Block): boolean {
  return b.status === "needs_approval" || (!family.parent.has(b.id) && needsYouInFamily(family, b));
}

export function projectTree(o: {
  lanes: readonly BranchLane[];
  chats: readonly Block[];
  settled: ReadonlySet<string>;
  defaultBranch?: string;
  /** The branch the page is about: listed even with nothing on it. */
  current?: string;
}): ProjectTree {
  const family = buildFamily(o.chats);
  const lanes = new Map(o.lanes.map((l) => [l.branch, l]));
  const names = new Set<string>();
  // The Hub's own branches (not those only origin has), every branch with a chat, the default and the page's.
  for (const l of o.lanes) if (l.on_hub !== false) names.add(l.branch);
  for (const c of o.chats) names.add(c.branch);
  if (o.defaultBranch) names.add(o.defaultBranch);
  if (o.current) names.add(o.current);

  const nodes = [...names].map((branch): BranchNode => {
    const lane = lanes.get(branch);
    const here = o.chats.filter((c) => c.branch === branch);
    const tops = here.filter((c) => !family.parent.has(c.id)).sort((a, b) => ts(b) - ts(a));
    const live = here.filter((c) => !o.settled.has(rootOf(family, c).id) && !spent(c));
    return {
      branch,
      lane,
      chats: tops.filter((c) => !o.settled.has(c.id)),
      settled: tops.filter((c) => o.settled.has(c.id)),
      needs: live.some((c) => needsYou(family, c)),
      working: live.some((c) => c.status === "running"),
      at: Math.max(lane?.last_activity_at ?? 0, lane?.tip?.committed_at ?? 0, ...here.map(ts)),
    };
  });
  const order = (a: BranchNode, b: BranchNode) => b.at - a.at || a.branch.localeCompare(b.branch);
  const away = (n: BranchNode) => !!n.lane && isArchived(n.lane) && n.branch !== o.current;
  return { family, branches: nodes.filter((n) => !away(n)).sort(order), archived: nodes.filter(away).sort(order) };
}

/** Whether a branch starts unfolded: the page is on it, or it has chats that aren't settled. The user's choice wins. */
export function unfolded(n: BranchNode, o: { current?: string; chosen?: boolean }): boolean {
  if (o.chosen !== undefined) return o.chosen;
  return n.branch === o.current || n.chats.length > 0;
}
