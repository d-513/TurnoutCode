// Branch timeline layout — a horizontal, scrollable git-network canvas. OWNER: W5 (Team 2).
//
//   sticky header │ 2d ago      3h ago        12m ago        Now      ← time ruler
//   ──────────────┼────────────────────────────────────────────────────────────────
//   main          │ ●─[Fix flaky]────[Explain auth]─────────────────────(+)
//   feat/auth     │      ╰──────[Add JWT]──[Tests]──────────────────────(+)   fork: Bézier S-curve
//   feat/ui       │                 ╰──[Navbar]──╮                             merge-back curve
//                 │                              ╰─▶ (into parent)
//
// * X = chronological time across every chat in the project (oldest left, newest right).
//   Spacing is *ranked and clamped*: consecutive chats are at least `MIN_GAP` apart and the
//   gap grows logarithmically with elapsed time up to `MAX_GAP`, so seconds-apart chats
//   don't overlap and days-apart chats don't leave miles of empty canvas. Chats on the same
//   track never overlap (`laneRight` + `NODE_GAP`).
// * Y = one horizontal track per branch, depth-first branch-tree order (`orderLanes`); the
//   default branch is track 0 and its rail spans the whole canvas.
// * A branch's rail starts where it forks off its parent (a horizontal-tangent cubic Bézier)
//   and runs right to the shared `Now` column where its HEAD tip (`+`) sits — unless it was
//   merged (here or through its PR), in which case it curves into the branch it merged into.
// * Coordinates are canvas-local: x = 0 is the left edge of the scrollable canvas (right of
//   the sticky branch header column), y = 0 is the top of the track area (below the ruler).
// Pure + unit-tested; rendered by features/graph/BranchGraph.tsx.
import type { Block, BlockDependency, BranchGraph, BranchLane } from "../bindings";
import { visualWeight, type VisualWeight } from "./format";

/** Height of one branch track. */
export const TRACK_H = 76;
/** Time ruler height (sticky, above the tracks). */
export const RULER_H = 34;
/** Space above the first track / below the last. */
export const TOP_PAD = 8;
export const TAIL_H = 28;
/** Sticky branch header column width (desktop). */
export const HEADER_W = 236;
/** Left canvas padding before the earliest rail start. */
export const PAD_L = 28;
/** Right canvas padding after the `Now` column. */
export const PAD_R = 120;
/** Minimum / maximum horizontal gap between chronologically consecutive chats. */
export const MIN_GAP = 26;
export const MAX_GAP = 210;
/** Breathing room between two chats on the same track. */
export const NODE_GAP = 18;
/** Horizontal run of a fork / merge S-curve. */
export const FORK_W = 52;
/** Distance between a fork curve landing and the branch's first chat. */
export const LEAD = 22;
/** Distance from the last chat to the `Now` column. */
export const NOW_GAP = 56;
/** Active chat card size per visual weight (width) and height. */
export const NODE_W: Record<VisualWeight, number> = { micro_dot: 152, pill: 176, card: 212 };
export const NODE_H = 42;
/** Settled chats collapse to a quiet dot on the rail. */
export const SETTLED_W = 14;
/** Floating composer card. */
export const COMPOSER_W = 640;
export const COMPOSER_H = 128;

/** Rail colour index for the n-th lane: main is always rail 0, others cycle 1..5. */
export const railFor = (order: number) => (order === 0 ? 0 : ((order - 1) % 5) + 1);
/** Centre y of track `i` (canvas-local). */
export const trackY = (i: number) => TOP_PAD + i * TRACK_H + TRACK_H / 2;

export interface LaneLayout {
  lane: BranchLane;
  /** Depth-first order index == track index. */
  index: number;
  depth: number;
  /** Parent lane index, if the parent branch is in the graph. */
  parent: number | null;
  /** Track index (same as `index`; one track per branch). */
  column: number;
  /** Rail colour index — use `railVar(rail)`. */
  rail: number;
  /** Track top / centre line. */
  top: number;
  y: number;
  /** Horizontal extent of the rail (fork landing → Now tip / merge start). */
  spanStart: number;
  spanEnd: number;
  /** HEAD tip (`+`) x, or null when the branch merged back. */
  tipX: number | null;
  /** Chats filtered out (`hideSettled` / `collapseDots`). */
  hiddenDots: number;
  settledCount: number;
  /** True when the lane was synthesised (e.g. an empty project's default branch). */
  synthetic: boolean;
}

export interface NodeLayout {
  block: Block;
  weight: VisualWeight;
  settled: boolean;
  lane: number;
  /** Left edge (where the node meets the rail) and rail y. */
  x: number;
  y: number;
  /** Footprint on the rail. */
  w: number;
  h: number;
}

export interface ComposerLayout {
  lane: number;
  /** Card box (canvas-local). */
  x: number;
  top: number;
  w: number;
  h: number;
  /** Track index the new chat lands on (a ghost track when previewing a fork). */
  column: number;
  rail: number;
  /** Dashed preview fork out of the anchor rail when starting on a new branch. */
  forkPath: string | null;
  /** Ghost track rail (fork landing → tip) when previewing a fork. */
  ghost: { y: number; x1: number; x2: number; name: string } | null;
}

export interface EdgeLayout {
  dep: BlockDependency;
  path: string;
}
export interface ForkLayout {
  from: number;
  to: number;
  path: string;
}
export type MergeLayout = ForkLayout;

export interface TickLayout {
  x: number;
  label: string;
  now?: boolean;
}

export interface GraphLayout {
  lanes: LaneLayout[];
  nodes: NodeLayout[];
  edges: EdgeLayout[];
  forks: ForkLayout[];
  merges: MergeLayout[];
  ticks: TickLayout[];
  composer: ComposerLayout | null;
  /** x of the shared HEAD column. */
  nowX: number;
  /** Canvas size (excluding the sticky header column and ruler). */
  width: number;
  height: number;
}

export interface LayoutOptions {
  /** Project default branch: always first, always track 0, synthesised if absent. */
  defaultBranch?: string;
  /** Ids of settled chats (rendered as quiet dots). */
  settled?: ReadonlySet<string>;
  /** Drop settled chats from the canvas entirely (counted in `hiddenDots`). */
  hideSettled?: boolean;
  /** Drop unconnected, unsettled micro-dot chats (counted in `hiddenDots`). */
  collapseDots?: boolean;
  /** Floating composer anchored to `branch`; `fork` previews a new branch forking off it. */
  composer?: { branch: string; fork?: string | null } | null;
  /** Clock for the ruler labels (tests). */
  now?: number;
}

/** Its work is in another branch and nothing new came since. */
export const isMerged = (lane: BranchLane) => !!lane.merged_into || lane.pr?.state === "merged";

/** Depth-first lane order: each branch directly below its parent branch; default branch first. */
export function orderLanes(lanes: BranchLane[], defaultBranch?: string): { lane: BranchLane; depth: number }[] {
  const names = new Set(lanes.map((l) => l.branch));
  const first = (l: BranchLane) => Math.min(...l.blocks.map((b) => b.created_at), Number.MAX_SAFE_INTEGER);
  const byParent = new Map<string | null, BranchLane[]>();
  for (const l of lanes) {
    const p = l.parent_branch && names.has(l.parent_branch) && l.parent_branch !== l.branch ? l.parent_branch : null;
    byParent.set(p, [...(byParent.get(p) ?? []), l]);
  }
  for (const [parent, list] of byParent) {
    list.sort(
      (a, b) =>
        (parent === null ? Number(b.branch === defaultBranch) - Number(a.branch === defaultBranch) : 0) ||
        first(a) - first(b) ||
        a.branch.localeCompare(b.branch),
    );
  }
  const out: { lane: BranchLane; depth: number }[] = [];
  const seen = new Set<string>();
  const visit = (l: BranchLane, depth: number) => {
    if (seen.has(l.branch)) return;
    seen.add(l.branch);
    out.push({ lane: l, depth });
    for (const c of byParent.get(l.branch) ?? []) visit(c, depth + 1);
  };
  for (const root of byParent.get(null) ?? []) visit(root, 0);
  for (const l of lanes) visit(l, 0); // cycles / orphans
  return out;
}

/** Topological order over the DAG, ties broken by creation time. */
export function topoBlocks(blocks: Block[], deps: BlockDependency[]): Block[] {
  const ids = new Set(blocks.map((b) => b.id));
  const indeg = new Map<string, number>(blocks.map((b) => [b.id, 0]));
  const children = new Map<string, string[]>();
  for (const d of deps) {
    if (!ids.has(d.parent_block_id) || !ids.has(d.child_block_id)) continue;
    indeg.set(d.child_block_id, (indeg.get(d.child_block_id) ?? 0) + 1);
    children.set(d.parent_block_id, [...(children.get(d.parent_block_id) ?? []), d.child_block_id]);
  }
  const byId = new Map(blocks.map((b) => [b.id, b]));
  const cmp = (a: Block, b: Block) => a.created_at - b.created_at || a.id.localeCompare(b.id);
  const ready = blocks.filter((b) => indeg.get(b.id) === 0).sort(cmp);
  const out: Block[] = [];
  while (ready.length) {
    const b = ready.shift()!;
    out.push(b);
    for (const c of children.get(b.id) ?? []) {
      const n = (indeg.get(c) ?? 0) - 1;
      indeg.set(c, n);
      if (n === 0) {
        ready.push(byId.get(c)!);
        ready.sort(cmp);
      }
    }
  }
  if (out.length < blocks.length) {
    const placed = new Set(out.map((b) => b.id));
    out.push(...blocks.filter((b) => !placed.has(b.id)).sort(cmp));
  }
  return out;
}

/** Horizontal S-curve between two rail points (tangent is horizontal at both ends). */
export function railCurve(x1: number, y1: number, x2: number, y2: number): string {
  const k = Math.max(12, (x2 - x1) * 0.55);
  return `M${x1},${y1} C${x1 + k},${y1} ${x2 - k},${y2} ${x2},${y2}`;
}

/** Ranked/clamped time gap: logarithmic in elapsed time, never closer than `MIN_GAP`. */
export function timeGap(dtMs: number): number {
  const minutes = Math.max(0, dtMs) / 60_000;
  return Math.min(MAX_GAP, MIN_GAP + 20 * Math.log2(1 + minutes));
}

/** Short ruler label: `Now`, `12m ago`, `3h ago`, `2d ago`, `5w ago`. */
export function rulerLabel(ms: number, now: number): string {
  const s = Math.max(0, (now - ms) / 1000);
  if (s < 60) return "Now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  if (s < 86_400 * 14) return `${Math.floor(s / 86_400)}d ago`;
  return `${Math.floor(s / (86_400 * 7))}w ago`;
}

const emptyLane = (branch: string): BranchLane => ({
  branch,
  parent_branch: null,
  blocks: [],
  lease: null,
  pr: null,
  behind_origin: 0,
  ahead_origin: 0,
});

const TICK_MIN_DX = 88;

export function layoutGraph(graph: BranchGraph, opts: LayoutOptions = {}): GraphLayout {
  const { defaultBranch, collapseDots, hideSettled } = opts;
  const settledSet = opts.settled ?? new Set<string>();
  const now = opts.now ?? Date.now();
  const source =
    defaultBranch && !graph.lanes.some((l) => l.branch === defaultBranch) ? [emptyLane(defaultBranch), ...graph.lanes] : graph.lanes;
  const synthetic = new Set(source === graph.lanes ? [] : [defaultBranch]);
  const ordered = orderLanes(source, defaultBranch);
  const laneIndex = new Map(ordered.map((o, i) => [o.lane.branch, i]));
  const deps = graph.dependencies;
  const inDeps = new Set(deps.flatMap((d) => [d.parent_block_id, d.child_block_id]));

  const parentOf = ordered.map((o) => {
    const p = o.lane.parent_branch;
    const pi = p && p !== o.lane.branch ? laneIndex.get(p) : undefined;
    return pi !== undefined && pi < laneIndex.get(o.lane.branch)! ? pi : null;
  });

  // --- visible chats -------------------------------------------------------------------
  const hidden = new Map<number, number>();
  const settledCount = new Map<number, number>();
  const pending: { block: Block; lane: number; weight: VisualWeight; settled: boolean }[] = [];
  ordered.forEach((o, li) => {
    for (const b of topoBlocks(o.lane.blocks, deps)) {
      const settled = settledSet.has(b.id);
      if (settled) settledCount.set(li, (settledCount.get(li) ?? 0) + 1);
      const weight = visualWeight(b, deps);
      const hide = (settled && hideSettled) || (!settled && collapseDots && weight === "micro_dot" && !inDeps.has(b.id));
      if (hide) {
        hidden.set(li, (hidden.get(li) ?? 0) + 1);
        continue;
      }
      pending.push({ block: { ...b, branch: o.lane.branch }, lane: li, weight, settled });
    }
  });
  // Chronological, DAG parents before children when timestamps tie.
  const topoRank = new Map(topoBlocks(pending.map((p) => p.block), deps).map((b, i) => [b.id, i]));
  pending.sort((a, b) => a.block.created_at - b.block.created_at || topoRank.get(a.block.id)! - topoRank.get(b.block.id)!);

  // --- x positions (ranked + clamped chronology, no same-track overlap) -----------------
  const nodes: NodeLayout[] = [];
  const laneRight = new Map<number, number>();
  const laneFirst = new Map<number, number>();
  let prevX = 0;
  let prevT: number | null = null;
  for (const p of pending) {
    const w = p.settled ? SETTLED_W : NODE_W[p.weight];
    let x = prevT === null ? 0 : prevX + timeGap(p.block.created_at - prevT);
    const right = laneRight.get(p.lane);
    if (right !== undefined) x = Math.max(x, right + NODE_GAP);
    nodes.push({ block: p.block, weight: p.weight, settled: p.settled, lane: p.lane, x, y: trackY(p.lane), w, h: p.settled ? SETTLED_W : NODE_H });
    laneRight.set(p.lane, x + w);
    if (!laneFirst.has(p.lane)) laneFirst.set(p.lane, x);
    prevX = x;
    prevT = p.block.created_at;
  }

  // --- merges, Now column, rail starts -------------------------------------------------
  const mergeTarget = ordered.map((o, li) => {
    if (!isMerged(o.lane) || !laneRight.has(li)) return null;
    const into = o.lane.merged_into ? laneIndex.get(o.lane.merged_into.base) : undefined;
    const target = into ?? parentOf[li];
    return target === li ? null : target;
  });
  const merged = mergeTarget.map((t) => t !== null);
  const lastRight = Math.max(0, ...laneRight.values());
  let nowX = lastRight + NOW_GAP;
  ordered.forEach((_, li) => {
    if (merged[li]) nowX = Math.max(nowX, laneRight.get(li)! + LEAD + FORK_W + 32);
  });

  // Children first (reverse DFS order): a rail starts before its first chat and before any
  // child's fork; empty leaf branches fork just before Now.
  const start: number[] = new Array(ordered.length).fill(0);
  for (let li = ordered.length - 1; li >= 0; li--) {
    const candidates: number[] = [];
    const f = laneFirst.get(li);
    if (f !== undefined) candidates.push(f - LEAD);
    ordered.forEach((_, ci) => {
      if (parentOf[ci] === li) candidates.push(start[ci] - FORK_W - 8);
    });
    start[li] = candidates.length ? Math.min(...candidates) : nowX - FORK_W - 2 * LEAD;
  }
  // Roots (the default branch and orphans) run from the very left.
  const minStart = Math.min(0, ...start.map((s, li) => (parentOf[li] === null ? s : s - FORK_W)));
  const shift = PAD_L - minStart;
  for (const n of nodes) n.x += shift;
  for (let i = 0; i < start.length; i++) start[i] += shift;
  nowX += shift;
  ordered.forEach((_, li) => {
    if (parentOf[li] === null) start[li] = PAD_L;
  });

  const lanes: LaneLayout[] = ordered.map((o, li) => {
    const end = merged[li] ? laneRight.get(li)! + shift + LEAD : nowX;
    return {
      lane: o.lane,
      index: li,
      depth: o.depth,
      parent: parentOf[li],
      column: li,
      rail: railFor(li),
      top: TOP_PAD + li * TRACK_H,
      y: trackY(li),
      spanStart: start[li],
      spanEnd: end,
      tipX: merged[li] ? null : nowX,
      hiddenDots: hidden.get(li) ?? 0,
      settledCount: settledCount.get(li) ?? 0,
      synthetic: synthetic.has(o.lane.branch),
    };
  });

  // --- connectors ----------------------------------------------------------------------
  const forks: ForkLayout[] = [];
  const merges: MergeLayout[] = [];
  for (const l of lanes) {
    if (l.parent === null) continue;
    const p = lanes[l.parent];
    forks.push({ from: p.index, to: l.index, path: railCurve(l.spanStart - FORK_W, p.y, l.spanStart, l.y) });
  }
  for (const l of lanes) {
    const to = mergeTarget[l.index];
    if (to !== null) merges.push({ from: l.index, to, path: railCurve(l.spanEnd, l.y, l.spanEnd + FORK_W, lanes[to].y) });
  }

  const placed = new Map(nodes.map((n) => [n.block.id, n]));
  const edges: EdgeLayout[] = [];
  for (const d of deps) {
    const p = placed.get(d.parent_block_id);
    const c = placed.get(d.child_block_id);
    if (!p || !c) continue;
    if (p.lane === c.lane) {
      // Same track: arc over the cards so the connector doesn't vanish into the rail.
      const x1 = p.x + p.w / 2;
      const x2 = c.x + c.w / 2;
      const y = p.y - p.h / 2;
      const y2 = c.y - c.h / 2;
      const lift = Math.min(TRACK_H / 2 - 4, 14 + Math.abs(x2 - x1) / 18);
      edges.push({ dep: d, path: `M${x1},${y} C${x1},${y - lift} ${x2},${y2 - lift} ${x2},${y2}` });
    } else if (c.x >= p.x + p.w + 12) {
      edges.push({ dep: d, path: railCurve(p.x + p.w, p.y, c.x, c.y) });
    } else {
      // Overlapping in time: leave from the bottom/top edge and enter the child vertically.
      const down = c.y > p.y;
      const x1 = p.x + p.w / 2;
      const y1 = p.y + (down ? p.h / 2 : -p.h / 2);
      const x2 = c.x + c.w / 2;
      const y2 = c.y + (down ? -c.h / 2 : c.h / 2);
      const k = (y2 - y1) * 0.55;
      edges.push({ dep: d, path: `M${x1},${y1} C${x1},${y1 + k} ${x2},${y2 - k} ${x2},${y2}` });
    }
  }

  // --- composer ------------------------------------------------------------------------
  let composer: ComposerLayout | null = null;
  const tracksBottom = TOP_PAD + lanes.length * TRACK_H;
  let height = tracksBottom + TAIL_H;
  let width = nowX + PAD_R;
  const anchorIdx = opts.composer ? (laneIndex.get(opts.composer.branch) ?? 0) : -1;
  if (opts.composer && lanes[anchorIdx]) {
    const li = anchorIdx;
    const anchor = lanes[li];
    const fork = opts.composer.fork?.trim();
    const isFork = !!fork && fork !== anchor.lane.branch && !laneIndex.has(fork);
    const ghostIdx = lanes.length;
    const ghostY = trackY(ghostIdx);
    const target = isFork ? ghostY : anchor.y;
    const top = Math.max(4, target - COMPOSER_H / 2);
    composer = {
      lane: li,
      x: nowX + 30,
      top,
      w: COMPOSER_W,
      h: COMPOSER_H,
      column: isFork ? ghostIdx : li,
      rail: isFork ? railFor(ghostIdx) : anchor.rail,
      forkPath: isFork ? railCurve(nowX - FORK_W - 2 * LEAD, anchor.y, nowX - 2 * LEAD, ghostY) : null,
      ghost: isFork ? { y: ghostY, x1: nowX - 2 * LEAD, x2: nowX, name: fork! } : null,
    };
    height = Math.max(height, (isFork ? tracksBottom + TRACK_H : 0) + TAIL_H, top + COMPOSER_H + 16);
    width = Math.max(width, composer.x + COMPOSER_W + 40);
  }

  // --- ruler ---------------------------------------------------------------------------
  const ticks: TickLayout[] = [];
  let lastLabel = "";
  let lastX = -Infinity;
  for (const n of [...nodes].sort((a, b) => a.x - b.x)) {
    const label = rulerLabel(n.block.created_at, now);
    if (label === lastLabel || n.x - lastX < TICK_MIN_DX || nowX - n.x < TICK_MIN_DX / 1.5 || label === "Now") continue;
    ticks.push({ x: n.x, label });
    lastLabel = label;
    lastX = n.x;
  }
  ticks.push({ x: nowX, label: "Now", now: true });

  return { lanes, nodes, edges, forks, merges, ticks, composer, nowX, width, height };
}
