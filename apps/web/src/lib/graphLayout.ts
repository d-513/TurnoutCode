// Branch-graph layout: lanes (rows) × blocks positioned so DAG children sit right of parents.
// Pure + unit-tested; rendered by features/graph/BranchGraph.tsx. OWNER: W5.
import type { Block, BlockDependency, BranchGraph, BranchLane } from "../bindings";
import { visualWeight, type VisualWeight } from "./format";

export const LANE_H = 76;
export const PAD_X = 28;
export const GAP = 22;
export const SIZE: Record<VisualWeight, { w: number; h: number }> = {
  micro_dot: { w: 14, h: 14 },
  pill: { w: 168, h: 30 },
  card: { w: 232, h: 58 },
};

export interface LaneLayout {
  lane: BranchLane;
  index: number;
  depth: number;
  y: number; // center line
  startX: number;
  endX: number;
  hiddenDots: number;
}
export interface NodeLayout {
  block: Block;
  weight: VisualWeight;
  lane: number;
  x: number;
  y: number; // top
  w: number;
  h: number;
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
export interface GraphLayout {
  lanes: LaneLayout[];
  nodes: NodeLayout[];
  edges: EdgeLayout[];
  forks: ForkLayout[];
  width: number;
  height: number;
}

/** Depth-first lane order: each branch directly below its parent branch. */
export function orderLanes(lanes: BranchLane[]): { lane: BranchLane; depth: number }[] {
  const names = new Set(lanes.map((l) => l.branch));
  const first = (l: BranchLane) => Math.min(...l.blocks.map((b) => b.created_at), Number.MAX_SAFE_INTEGER);
  const byParent = new Map<string | null, BranchLane[]>();
  for (const l of lanes) {
    const p = l.parent_branch && names.has(l.parent_branch) && l.parent_branch !== l.branch ? l.parent_branch : null;
    byParent.set(p, [...(byParent.get(p) ?? []), l]);
  }
  for (const list of byParent.values()) list.sort((a, b) => first(a) - first(b) || a.branch.localeCompare(b.branch));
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

export function layoutGraph(graph: BranchGraph, opts: { collapseDots?: boolean } = {}): GraphLayout {
  const ordered = orderLanes(graph.lanes);
  const laneIndex = new Map(ordered.map((o, i) => [o.lane.branch, i]));
  const deps = graph.dependencies;
  const inDeps = new Set(deps.flatMap((d) => [d.parent_block_id, d.child_block_id]));

  const all = graph.lanes.flatMap((l) => l.blocks.map((b) => ({ ...b, branch: l.branch })));
  const hidden = new Map<number, number>();
  const visible = all.filter((b) => {
    const hide = opts.collapseDots && visualWeight(b, deps) === "micro_dot" && !inDeps.has(b.id);
    if (hide) {
      const li = laneIndex.get(b.branch)!;
      hidden.set(li, (hidden.get(li) ?? 0) + 1);
    }
    return !hide;
  });

  const cursor = new Map<number, number>();
  const placed = new Map<string, NodeLayout>();
  const parentsOf = new Map<string, string[]>();
  for (const d of deps) parentsOf.set(d.child_block_id, [...(parentsOf.get(d.child_block_id) ?? []), d.parent_block_id]);

  // A child lane starts a little right of where its parent lane currently is.
  const nodes: NodeLayout[] = [];
  for (const b of topoBlocks(visible, deps)) {
    const li = laneIndex.get(b.branch)!;
    const weight = visualWeight(b, deps);
    const { w, h } = SIZE[weight];
    let x = cursor.get(li) ?? PAD_X;
    for (const pid of parentsOf.get(b.id) ?? []) {
      const p = placed.get(pid);
      if (p) x = Math.max(x, p.x + p.w + GAP * 2);
    }
    const parentLane = ordered[li].lane.parent_branch;
    if (!cursor.has(li) && parentLane && laneIndex.has(parentLane)) {
      const pc = cursor.get(laneIndex.get(parentLane)!);
      if (pc !== undefined) x = Math.max(x, pc + GAP);
    }
    const y = li * LANE_H + LANE_H / 2 - h / 2;
    const n: NodeLayout = { block: b, weight, lane: li, x, y, w, h };
    placed.set(b.id, n);
    nodes.push(n);
    cursor.set(li, x + w + GAP);
  }

  const width = Math.max(PAD_X * 2 + 240, ...[...cursor.values()].map((c) => c + PAD_X));
  const lanes: LaneLayout[] = ordered.map((o, i) => {
    const mine = nodes.filter((n) => n.lane === i);
    const startX = mine.length ? Math.min(...mine.map((n) => n.x)) - GAP : PAD_X;
    return {
      lane: o.lane,
      index: i,
      depth: o.depth,
      y: i * LANE_H + LANE_H / 2,
      startX: Math.max(8, startX),
      endX: width - 8,
      hiddenDots: hidden.get(i) ?? 0,
    };
  });

  const edges: EdgeLayout[] = [];
  for (const d of deps) {
    const p = placed.get(d.parent_block_id);
    const c = placed.get(d.child_block_id);
    if (!p || !c) continue;
    const x1 = p.x + p.w;
    const y1 = p.y + p.h / 2;
    const x2 = c.x;
    const y2 = c.y + c.h / 2;
    const dx = Math.max(24, (x2 - x1) / 2);
    edges.push({ dep: d, path: `M${x1},${y1} C${x1 + dx},${y1} ${x2 - dx},${y2} ${x2},${y2}` });
  }

  const forks: ForkLayout[] = [];
  for (const l of lanes) {
    const pb = l.lane.parent_branch;
    if (!pb || !laneIndex.has(pb)) continue;
    const from = laneIndex.get(pb)!;
    const pl = lanes[from];
    const x2 = l.startX;
    const x1 = Math.max(pl.startX, x2 - 36);
    forks.push({
      from,
      to: l.index,
      path: `M${x1},${pl.y} C${x2},${pl.y} ${x1},${l.y} ${x2},${l.y}`,
    });
  }

  return { lanes, nodes, edges, forks, width, height: Math.max(LANE_H, ordered.length * LANE_H) };
}
