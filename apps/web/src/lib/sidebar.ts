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
import type { Block, BlockStatus, BranchLane, Node } from "../bindings";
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

export type ProjectTree = { family: Family<Block>; pinned: Block[]; branches: BranchNode[]; archived: BranchNode[] };

const ts = (b: Block) => b.updated_at || b.created_at;
const pinnedOrder = (a: Block, b: Block) => (b.pinned_at ?? 0) - (a.pinned_at ?? 0) || ts(b) - ts(a);
const chatOrder = (a: Block, b: Block) =>
  Number(b.pinned_at != null) - Number(a.pinned_at != null) || (b.pinned_at ?? 0) - (a.pinned_at ?? 0) || ts(b) - ts(a);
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
  const pinned = tops.filter((c) => c.pinned_at != null && !o.settled.has(c.id)).sort(pinnedOrder);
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
    const own = tops.filter((c) => c.branch === branch).sort(chatOrder);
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
  return { family, pinned, branches: nodes.filter((n) => !away(n)).sort(order), archived: nodes.filter(away).sort(order) };
}

/**
 * Whether a branch starts unfolded: the page is on it or on a chat listed under it (a subagent working on another
 * branch, say), or it has chats that aren't settled. The user's choice wins.
 */
export function unfolded(n: BranchNode, o: { current?: string; currentChat?: string | null; chosen?: boolean }): boolean {
  if (o.chosen !== undefined) return o.chosen;
  return n.branch === o.current || (!!o.currentChat && n.listed.has(o.currentChat)) || n.chats.length > 0;
}

// --- Grouping & filtering views ------------------------------------------------------------

export type SidebarGroupBy = "branch" | "flat" | "status" | "agent" | "node";
export type SidebarFilter = "all" | "active" | "needs_you";
export type SidebarView = { groupBy: SidebarGroupBy; filter: SidebarFilter };

export const DEFAULT_SIDEBAR_VIEW: SidebarView = { groupBy: "branch", filter: "all" };

const GROUP_VALUES: readonly SidebarGroupBy[] = ["branch", "flat", "status", "agent", "node"];
const FILTER_VALUES: readonly SidebarFilter[] = ["all", "active", "needs_you"];

export function parseSidebarView(raw: string | null): SidebarView {
  if (!raw) return DEFAULT_SIDEBAR_VIEW;
  try {
    const v = JSON.parse(raw) as Partial<SidebarView>;
    return {
      groupBy: GROUP_VALUES.includes(v.groupBy as SidebarGroupBy) ? (v.groupBy as SidebarGroupBy) : "branch",
      filter: FILTER_VALUES.includes(v.filter as SidebarFilter) ? (v.filter as SidebarFilter) : "all",
    };
  } catch {
    return DEFAULT_SIDEBAR_VIEW;
  }
}

export function isDefaultSidebarView(v: SidebarView): boolean {
  return v.groupBy === "branch" && v.filter === "all";
}

export const GROUP_LABEL: Record<SidebarGroupBy, string> = {
  branch: "Branch",
  flat: "Flat",
  status: "Status",
  agent: "Agent",
  node: "Node",
};

export const FILTER_LABEL: Record<SidebarFilter, string> = {
  all: "All chats",
  active: "Active",
  needs_you: "Needs you",
};

/** Compact label next to the section title when non-default (`null` in the default Branch / All view). */
export function sidebarViewSummary(v: SidebarView): string | null {
  const parts: string[] = [];
  if (v.groupBy === "flat") parts.push("Flat");
  else if (v.groupBy !== "branch") parts.push(`By ${GROUP_LABEL[v.groupBy].toLowerCase()}`);
  if (v.filter !== "all") parts.push(FILTER_LABEL[v.filter]);
  return parts.length ? parts.join(" · ") : null;
}

/** Whether a chat (or one of its shown subagents) is currently working. */
export function isWorking(family: Family<Block>, b: Block): boolean {
  return b.status === "running" || b.status === "queued_for_lease" || shownBelow(family, b.id).some((d) => d.block.status === "running");
}

/** Whether a live chat matches the sidebar filter. */
export function matchesFilter(family: Family<Block>, b: Block, filter: SidebarFilter): boolean {
  if (filter === "all") return true;
  if (filter === "needs_you") return needsYou(family, b);
  return needsYou(family, b) || isWorking(family, b) || b.status === "failed";
}

/** Branches filtered by `filter` (returns `tree.branches` untouched when `filter === "all"`). */
export function filterBranchNodes(tree: ProjectTree, filter: SidebarFilter): BranchNode[] {
  if (filter === "all") return tree.branches;
  const out: BranchNode[] = [];
  for (const n of tree.branches) {
    const chats = n.chats.filter((c) => matchesFilter(tree.family, c, filter));
    if (!chats.length) continue;
    out.push({ ...n, chats, settled: [] });
  }
  return out;
}

export type ChatGroup = {
  id: string;
  label: string;
  kind: "status" | "agent" | "node";
  /** Status bucket, harness kind, or `"host" | "sandbox" | "any"` for icon rendering. */
  key: string;
  chats: Block[];
  needs: boolean;
  working: boolean;
  at: number;
};

/** Flat list of all unarchived top-level chats across branches, pinned first then newest first. */
export function flatChats(tree: ProjectTree, filter: SidebarFilter): { chats: Block[]; settled: Block[] } {
  const chats = tree.branches
    .flatMap((n) => n.chats)
    .filter((c) => matchesFilter(tree.family, c, filter))
    .sort(chatOrder);
  const settled = filter === "all" ? tree.branches.flatMap((n) => n.settled).sort((a, b) => ts(b) - ts(a)) : [];
  return { chats, settled };
}

const STATUS_BUCKETS: readonly { id: string; label: string; key: string }[] = [
  { id: "needs", label: "Needs you", key: "needs_approval" },
  { id: "working", label: "Working", key: "running" },
  { id: "failed", label: "Failed", key: "failed" },
  { id: "ready", label: "Ready", key: "completed" },
];

/** Non-branch groupings (`status`, `agent`, `node`), preserving subagent families and hiding archived branches. */
export function groupedChats(
  tree: ProjectTree,
  groupBy: Exclude<SidebarGroupBy, "branch" | "flat">,
  filter: SidebarFilter,
  nodes: readonly Node[] = [],
): { groups: ChatGroup[]; settled: Block[] } {
  const { chats, settled } = flatChats(tree, filter);
  if (groupBy === "status") {
    const map = new Map<string, Block[]>(STATUS_BUCKETS.map((b) => [b.id, []]));
    for (const c of chats) {
      const bucket = needsYou(tree.family, c)
        ? "needs"
        : isWorking(tree.family, c)
          ? "working"
          : c.status === "failed"
            ? "failed"
            : "ready";
      map.get(bucket)!.push(c);
    }
    const groups: ChatGroup[] = [];
    for (const b of STATUS_BUCKETS) {
      const list = map.get(b.id)!;
      if (!list.length) continue;
      groups.push({
        id: `status:${b.id}`,
        label: b.label,
        kind: "status",
        key: b.key,
        chats: list,
        needs: b.id === "needs",
        working: b.id === "working",
        at: Math.max(...list.map(ts)),
      });
    }
    return { groups, settled };
  }

  if (groupBy === "agent") {
    const map = new Map<string, Block[]>();
    for (const c of chats) map.set(c.harness, [...(map.get(c.harness) ?? []), c]);
    const groups: ChatGroup[] = [...map.entries()]
      .map(([harness, list]) => ({
        id: `agent:${harness}`,
        label: harness,
        kind: "agent" as const,
        key: harness,
        chats: list,
        needs: list.some((c) => needsYou(tree.family, c)),
        working: list.some((c) => isWorking(tree.family, c)),
        at: Math.max(...list.map(ts)),
      }))
      .sort((a, b) => b.at - a.at || a.key.localeCompare(b.key));
    return { groups, settled };
  }

  // groupBy === "node"
  const nodeById = new Map(nodes.map((n) => [n.id, n]));
  const leaseHolder = new Map<string, string>();
  for (const n of tree.branches) {
    if (n.lane?.lease?.holder_node_id) leaseHolder.set(n.branch, n.lane.lease.holder_node_id);
  }
  const map = new Map<string, { label: string; key: string; list: Block[] }>();
  for (const c of chats) {
    const nid = c.target_node_id ?? leaseHolder.get(c.branch) ?? null;
    const node = nid ? nodeById.get(nid) : undefined;
    const id = node ? node.id : "__unassigned__";
    const entry = map.get(id) ?? {
      label: node ? node.name : "Unassigned",
      key: node ? (node.isolation_tier === "sandboxed" ? "sandbox" : "host") : "any",
      list: [],
    };
    entry.list.push(c);
    map.set(id, entry);
  }
  const groups: ChatGroup[] = [...map.entries()]
    .map(([id, { label, key, list }]) => ({
      id: `node:${id}`,
      label,
      kind: "node" as const,
      key,
      chats: list,
      needs: list.some((c) => needsYou(tree.family, c)),
      working: list.some((c) => isWorking(tree.family, c)),
      at: Math.max(...list.map(ts)),
    }))
    .sort((a, b) => Number(a.key === "any") - Number(b.key === "any") || b.at - a.at || a.label.localeCompare(b.label));
  return { groups, settled };
}
