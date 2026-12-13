// Branch timeline layout. Pure and unit-tested; drawn by features/graph/BranchGraph.tsx.
//
//        3 older ·  ·                                              ← marks: branches nobody works on
//   main ─┬──[Fix flaky]───┬───●────────●──[Explain auth]──────(+)  ← spine, always track 0
//         ╰─ feat/auth ────●──●─╯       │
//         feat/ui starts later, so it reuses the track: ╰─ feat/ui ──[Navbar]─ ─ ─(+)
//
// * X is time. `Scale` is a monotone, invertible map from timestamps to pixels: gaps grow with the
//   logarithm of the elapsed time, and a gap is widened where chat cards would otherwise overlap.
// * A branch owns a horizontal track only from its fork to its merge, or to its last activity.
//   Only branches being worked on now reach the `Now` column. Tracks are reused (`packTracks`), and a
//   branch keeps the track it had in the previous layout whenever that is still possible.
// * The vertical size of a track is not part of the layout: it depends on the visible stretch of time.
//   `laneLevels` decides which branches are readable and which are quiet signals, `trackHeights`
//   turns that into row heights (0 for tracks with nothing in view).
import type { Block, BlockDependency, BranchGraph, BranchLane } from "../bindings";
import { visualWeight, type VisualWeight } from "./format";

const DAY = 86_400_000;

/** Time ruler height (sticky, above the tracks). */
export const RULER_H = 32;
/** Row heights: with chat cards in view, without, and for a quiet signal. */
export const ROW_CARDS = 82;
export const ROW_LABEL = 50;
export const ROW_QUIET = 30;
/** Band above the spine for the marks. */
export const MARK_BAND = 30;
export const TOP_PAD = 10;
export const TAIL_H = 36;
/** Canvas padding left of the oldest thing and right of `Now`. */
export const PAD_L = 28;
export const PAD_R = 132;
export const MIN_GAP = 22;
export const MAX_GAP = 168;
/** Breathing room between two chats, and between two branches, on one track. */
export const NODE_GAP = 18;
export const TRACK_GAP = 20;
/** Horizontal run of a fork / merge S-curve. */
export const FORK_W = 44;
/** Distance from where a branch starts to its first chat. */
export const LEAD = 22;
/** Distance from the last chat to `Now`; the stretch that shows uncommitted work. */
export const NOW_GAP = 64;
/** A branch that was just created still needs room for its name. */
export const NEW_LANE_W = 128;
export const NODE_W: Record<VisualWeight, number> = { micro_dot: 152, pill: 176, card: 212 };
export const NODE_H = 42;
export const SETTLED_W = 14;
export const COMPOSER_W = 640;
export const COMPOSER_H = 128;

/** No activity for this long: the branch stops at its last activity instead of running to Now. */
export const CURRENT_MS = 3 * DAY;
/** Uncommitted work and open pull requests keep a branch at Now for longer. */
export const OPEN_MS = 14 * DAY;
/** Branches without chats get a lane only this long after their last commit, newest first. */
export const RECENT_MS = 7 * DAY;
export const MAX_CHATLESS = 6;

// Amber is left out: on the timeline it means uncommitted work or "needs you".
const TRACK_RAILS = [1, 2, 3, 5];
/** Rail colour of a track: the spine is neutral, the others cycle. */
export const railFor = (track: number) => (track === 0 ? 0 : TRACK_RAILS[(track - 1) % TRACK_RAILS.length]);

/** `current` reaches Now. `idle` stopped at its last activity, `merged` ended in another branch. */
export type LaneState = "spine" | "current" | "idle" | "merged";

export interface LaneLayout {
  lane: BranchLane;
  index: number;
  state: LaneState;
  track: number;
  /** Rail colour index: `railVar(rail)`. */
  rail: number;
  /** Lane the rail forks from (never null except for the spine). */
  parent: number | null;
  /** Lane it merged into. */
  mergeTo: number | null;
  spanStart: number;
  spanEnd: number;
  /** Where committed work ends. Up to `spanEnd` the rail is idle, or uncommitted when `lane.dirty`. */
  workEnd: number;
  /** Horizontal room the branch owns on its track, curves and name included. */
  left: number;
  right: number;
  settledCount: number;
}

export interface NodeLayout {
  block: Block;
  weight: VisualWeight;
  settled: boolean;
  lane: number;
  /** Left edge and width on the rail. */
  x: number;
  w: number;
}

/** Branches without a lane, at the time of their last commit. */
export interface MarkLayout {
  x: number;
  lanes: BranchLane[];
  from: number;
  to: number;
}

export interface TickLayout {
  x: number;
  /** Where the next stretch begins (the label sticks to the left edge until then). */
  end: number;
  label: string;
}
export interface HourLayout {
  x: number;
  label: string;
}

export interface GraphLayout {
  lanes: LaneLayout[];
  byBranch: Map<string, number>;
  nodes: NodeLayout[];
  deps: BlockDependency[];
  marks: MarkLayout[];
  ticks: TickLayout[];
  hours: HourLayout[];
  tracks: number;
  nowX: number;
  width: number;
  scale: Scale;
}

export interface LayoutOptions {
  defaultBranch?: string;
  settled?: ReadonlySet<string>;
  /** Leave settled chats out. */
  hideSettled?: boolean;
  /** Branches that must have a lane (selected, or being written to in the composer). */
  pinned?: ReadonlySet<string>;
  /** Branch that must reach Now, because a chat is about to start on it. */
  composing?: string | null;
  /** Tracks of the previous layout. */
  previous?: ReadonlyMap<string, number>;
  /** Width of the view. A short history is moved right, so Now is always in the same place. */
  minWidth?: number;
  now?: number;
}

// --- branches ---------------------------------------------------------------------------

/** Its work is in another branch and nothing new came since. */
export const isMerged = (lane: BranchLane) => !!lane.merged_into || lane.pr?.state === "merged";

const LIVE = new Set<Block["status"]>(["running", "queued_for_lease", "needs_approval"]);
export const isLive = (b: Block) => LIVE.has(b.status);

/** The chat that is merging something into this branch right now, if any. */
export const reconciling = (lane: BranchLane): Block | undefined => lane.blocks.find((b) => b.kind === "merge" && isLive(b));

/** Newest sign of life. Older Hubs don't send `last_activity_at`. */
export function lastActivity(lane: BranchLane): number {
  return Math.max(
    lane.last_activity_at ?? 0,
    lane.tip?.committed_at ?? 0,
    lane.created_at ?? 0,
    lane.dirty?.synced_at ?? 0,
    ...lane.blocks.map((b) => Math.max(b.created_at, b.updated_at)),
  );
}

function firstActivity(lane: BranchLane): number {
  const seen = [lane.created_at ?? 0, ...lane.blocks.map((b) => b.created_at)].filter((t) => t > 0);
  return seen.length ? Math.min(...seen) : lane.tip?.committed_at || lastActivity(lane);
}

export function laneState(lane: BranchLane, o: { defaultBranch?: string; settled?: ReadonlySet<string>; now: number }): LaneState {
  if (lane.branch === o.defaultBranch) return "spine";
  if (lane.blocks.some(isLive)) return "current";
  if (isMerged(lane)) return "merged";
  const last = lastActivity(lane);
  const age = last ? o.now - last : 0;
  const openPr = lane.pr?.state === "open" || lane.pr?.state === "draft";
  if (lane.dirty || (openPr && lane.blocks.length)) return age < OPEN_MS ? "current" : "idle";
  if (!lane.blocks.length && !lane.created_at && last) return "idle"; // someone else's branch
  if (lane.blocks.length && lane.blocks.every((b) => o.settled?.has(b.id))) return "idle";
  return age < CURRENT_MS ? "current" : "idle";
}

/** Split branches into those with a lane and those that are only a mark. */
export function splitBranches(
  lanes: BranchLane[],
  o: { defaultBranch?: string; pinned?: ReadonlySet<string>; now: number },
): { shown: BranchLane[]; quiet: BranchLane[] } {
  const shown = new Set<BranchLane>();
  const recent: BranchLane[] = [];
  for (const l of lanes) {
    const last = lastActivity(l);
    if (l.branch === o.defaultBranch || o.pinned?.has(l.branch) || l.blocks.length || l.dirty || !last) shown.add(l);
    else if (l.created_at && o.now - last < OPEN_MS) shown.add(l);
    else if (!isMerged(l) && o.now - last < RECENT_MS) recent.push(l);
  }
  recent.sort((a, b) => lastActivity(b) - lastActivity(a) || a.branch.localeCompare(b.branch));
  for (const l of recent.slice(0, MAX_CHATLESS)) shown.add(l);
  return { shown: lanes.filter((l) => shown.has(l)), quiet: lanes.filter((l) => !shown.has(l)) };
}

/** Topological order over the DAG, ties broken by creation time. */
export function topoBlocks(blocks: Block[], deps: BlockDependency[]): Block[] {
  const byId = new Map(blocks.map((b) => [b.id, b]));
  const indeg = new Map<string, number>(blocks.map((b) => [b.id, 0]));
  const children = new Map<string, string[]>();
  for (const d of deps) {
    if (!byId.has(d.parent_block_id) || !byId.has(d.child_block_id)) continue;
    indeg.set(d.child_block_id, indeg.get(d.child_block_id)! + 1);
    children.set(d.parent_block_id, [...(children.get(d.parent_block_id) ?? []), d.child_block_id]);
  }
  const cmp = (a: Block, b: Block) => a.created_at - b.created_at || a.id.localeCompare(b.id);
  const ready = blocks.filter((b) => indeg.get(b.id) === 0).sort(cmp);
  const out: Block[] = [];
  while (ready.length) {
    const b = ready.shift()!;
    out.push(b);
    for (const c of children.get(b.id) ?? []) {
      const n = indeg.get(c)! - 1;
      indeg.set(c, n);
      if (n > 0) continue;
      const block = byId.get(c)!;
      const at = ready.findIndex((r) => cmp(block, r) < 0);
      ready.splice(at < 0 ? ready.length : at, 0, block);
    }
  }
  if (out.length < blocks.length) {
    const placed = new Set(out);
    out.push(...blocks.filter((b) => !placed.has(b)).sort(cmp));
  }
  return out;
}

// --- time ↔ pixels ----------------------------------------------------------------------

/** Logarithmic in elapsed time, never closer than `MIN_GAP`. */
export function timeGap(dtMs: number): number {
  const minutes = Math.max(0, dtMs) / 60_000;
  return Math.min(MAX_GAP, MIN_GAP + 11 * Math.log2(1 + minutes));
}

export interface Scale {
  at: (t: number) => number;
  timeAt: (x: number) => number;
}

/** Piecewise-linear through `[time, x]` points sorted by both. */
export function makeScale(points: [number, number][]): Scale {
  const find = (v: number, k: 0 | 1) => {
    let lo = 0;
    let hi = points.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (points[mid][k] <= v) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  };
  const map = (v: number, from: 0 | 1, to: 0 | 1) => {
    if (v <= points[0][from]) return points[0][to];
    const i = find(v, from);
    const a = points[i];
    const b = points[i + 1];
    if (!b) return a[to];
    const d = b[from] - a[from];
    return d ? a[to] + ((b[to] - a[to]) * (v - a[from])) / d : b[to];
  };
  return { at: (t) => map(t, 0, 1), timeAt: (x) => map(x, 1, 0) };
}

// --- tracks -----------------------------------------------------------------------------

/**
 * Interval packing: the lowest track that is free for the whole interval. Items that still fit on the
 * track they had keep it, whatever happened around them. Track 0 belongs to the spine.
 */
export function packTracks(items: { key: string; left: number; right: number }[], previous?: ReadonlyMap<string, number>): Map<string, number> {
  const used: [number, number][][] = [];
  const out = new Map<string, number>();
  const fits = (t: number, l: number, r: number) => (used[t] ?? []).every(([a, b]) => r <= a || l >= b);
  const put = (key: string, t: number, l: number, r: number) => {
    (used[t] ??= []).push([l, r]);
    out.set(key, t);
  };
  const sorted = [...items].sort((a, b) => a.left - b.left || a.key.localeCompare(b.key));
  for (const i of sorted) {
    const t = previous?.get(i.key);
    if (t && fits(t, i.left, i.right)) put(i.key, t, i.left, i.right);
  }
  for (const i of sorted) {
    if (out.has(i.key)) continue;
    let t = 1;
    while (!fits(t, i.left, i.right)) t++;
    put(i.key, t, i.left, i.right);
  }
  return out;
}

/** Horizontal S-curve between two rail points (tangent is horizontal at both ends). */
export function railCurve(x1: number, y1: number, x2: number, y2: number): string {
  const k = Math.max(12, (x2 - x1) * 0.55);
  return `M${x1},${y1} C${x1 + k},${y1} ${x2 - k},${y2} ${x2},${y2}`;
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

/** Room a quiet branch needs for its name. */
const nameWidth = (branch: string) => Math.min(branch.length, 28) * 6.7 + 44;

type Event = { t: number; order: number; lane: number; kind: "start" | "chat" | "merge" | "mark"; block?: Block; rank: number };

export function layoutGraph(graph: BranchGraph, opts: LayoutOptions = {}): GraphLayout {
  const settledSet = opts.settled ?? new Set<string>();
  const deps = graph.dependencies;
  const def = opts.defaultBranch ?? graph.lanes.find((l) => !l.parent_branch)?.branch ?? graph.lanes[0]?.branch ?? "main";
  const all = graph.lanes.some((l) => l.branch === def) ? graph.lanes : [emptyLane(def), ...graph.lanes];
  const now = Math.max(opts.now ?? Date.now(), ...all.map(lastActivity));
  const { shown, quiet } = splitBranches(all, { defaultBranch: def, pinned: opts.pinned, now });
  const source = [...shown].sort((a, b) => Number(b.branch === def) - Number(a.branch === def));
  const index = new Map(source.map((l, i) => [l.branch, i]));
  const states = source.map((l) => (l.branch === opts.composing && l.branch !== def ? "current" : laneState(l, { defaultBranch: def, settled: settledSet, now })));

  // --- when each branch starts ----------------------------------------------------------
  const start = source.map((l) => firstActivity(l) || now);
  const parentName = source.map((l) => (l.parent_branch && l.parent_branch !== l.branch ? index.get(l.parent_branch) : undefined));
  // A parent exists at least since its first child forked.
  for (let i = 0; i < source.length; i++) {
    const seen = new Set([i]);
    for (let p = parentName[i]; p !== undefined && !seen.has(p); p = parentName[p]) {
      seen.add(p);
      start[p] = Math.min(start[p], start[i]);
    }
  }

  const depth = (i: number) => {
    const seen = new Set<number>();
    for (let p: number | undefined = i; p !== undefined && !seen.has(p); p = parentName[p]) seen.add(p);
    return seen.size;
  };

  // --- time → x ---------------------------------------------------------------------------
  const blocks = source.flatMap((l) => l.blocks.filter((b) => !(opts.hideSettled && settledSet.has(b.id))).map((b) => ({ ...b, branch: l.branch })));
  const rank = new Map(topoBlocks(blocks, deps).map((b, i) => [b.id, i]));
  const events: Event[] = [];
  source.forEach((l, i) => {
    if (i > 0) events.push({ t: start[i], order: 0, lane: i, kind: "start", rank: depth(i) });
    if (states[i] === "merged") events.push({ t: l.merged_into?.merged_at ?? lastActivity(l), order: 2, lane: i, kind: "merge", rank: 0 });
  });
  for (const b of blocks) events.push({ t: b.created_at, order: 1, lane: index.get(b.branch)!, kind: "chat", block: b, rank: rank.get(b.id)! });

  // Marks older than everything else get their own, tighter, stretch; the rest sit between the events.
  const firstT = Math.min(now, ...events.map((e) => e.t));
  const groups = groupMarks(quiet, now);
  for (const g of groups) if (g.to < firstT) events.push({ t: g.to, order: 0, lane: -1, kind: "mark", rank: 0 });
  events.sort((a, b) => a.t - b.t || a.order - b.order || a.rank - b.rank);

  const points: [number, number][] = [];
  const nodes: NodeLayout[] = [];
  const startX: number[] = source.map(() => PAD_L);
  const rightX: (number | undefined)[] = [];
  const mergeX: (number | undefined)[] = [];
  let x = PAD_L + FORK_W;
  let prev: Event | null = null;
  for (const e of events) {
    const dt = prev ? e.t - prev.t : 0;
    if (prev) x += e.kind === "mark" ? Math.min(64, timeGap(dt) / 2) : dt > 0 || e.kind === "chat" ? timeGap(dt) : 0;
    if (e.kind === "start") {
      // Room for the curve to leave the parent's rail after that one began.
      const p = parentName[e.lane];
      if (p) x = Math.max(x, startX[p] + FORK_W + 8);
      startX[e.lane] = x;
    }
    else if (e.kind === "chat") {
      const b = e.block!;
      const settled = settledSet.has(b.id);
      const weight = visualWeight(b, deps);
      const w = settled ? SETTLED_W : NODE_W[weight];
      x = Math.max(x, startX[e.lane] + LEAD, (rightX[e.lane] ?? -Infinity) + NODE_GAP);
      nodes.push({ block: b, weight, settled, lane: e.lane, x, w });
      rightX[e.lane] = x + w;
    } else if (e.kind === "merge") {
      x = Math.max(x, (rightX[e.lane] ?? startX[e.lane]) + LEAD);
      mergeX[e.lane] = x;
    }
    points.push([e.t, x]);
    prev = e;
  }
  let nowX = x + NOW_GAP;
  source.forEach((_, i) => {
    if (states[i] === "current" || states[i] === "spine") {
      nowX = Math.max(nowX, (rightX[i] ?? 0) + NOW_GAP, i > 0 ? startX[i] + NEW_LANE_W : 0);
    } else nowX = Math.max(nowX, (rightX[i] ?? 0) + NODE_GAP);
  });
  const spare = Math.max(0, (opts.minWidth ?? 0) - nowX - PAD_R);
  if (spare) {
    for (const n of nodes) n.x += spare;
    for (const p of points) p[1] += spare;
    for (const xs of [startX, rightX, mergeX]) xs.forEach((v, i) => v !== undefined && (xs[i] = v + spare));
    startX[0] = PAD_L;
    nowX += spare;
  }
  points.push([now, nowX]);
  const scale = makeScale(points);

  // --- spans ------------------------------------------------------------------------------
  const lanes: LaneLayout[] = source.map((l, i) => {
    const state = states[i];
    const from = startX[i];
    const last = scale.at(lastActivity(l) || now);
    const end =
      state === "spine" || state === "current"
        ? nowX
        : state === "merged"
          ? mergeX[i]!
          : Math.max(from + 40, (rightX[i] ?? 0) + (l.dirty ? 40 : 14), Math.min(last, nowX - 24));
    // Uncommitted work comes after the last commit and the last chat.
    const done = Math.max(from + 12, rightX[i] ?? 0, l.dirty || state === "idle" ? scale.at(l.tip?.committed_at ?? 0) : last);
    const workEnd = l.dirty ? Math.min(done, end - 36) : Math.min(done, end);
    return {
      lane: l,
      index: i,
      state,
      track: 0,
      rail: 0,
      parent: null,
      mergeTo: null,
      spanStart: from,
      spanEnd: end,
      workEnd: state === "merged" || state === "idle" ? (l.dirty ? workEnd : end) : workEnd,
      left: from - FORK_W,
      right: state === "current" ? Infinity : Math.max(end + (state === "merged" ? FORK_W : 12), from + nameWidth(l.branch)) + TRACK_GAP,
      settledCount: l.blocks.filter((b) => settledSet.has(b.id)).length,
    };
  });

  // A quiet branch that others started from is drawn at least until the last of them left it.
  for (const l of lanes) {
    const p = parentName[l.index];
    const from = l.spanStart - FORK_W;
    if (!p || lanes[p].state !== "idle" || lanes[p].spanEnd >= from) continue;
    lanes[p].spanEnd = from;
    lanes[p].right = Math.max(lanes[p].right, from + 12 + TRACK_GAP);
  }

  // --- tracks, forks, merges --------------------------------------------------------------
  const tracks = packTracks(
    lanes.slice(1).map((l) => ({ key: l.lane.branch, left: l.left, right: l.right })),
    opts.previous,
  );
  for (const l of lanes.slice(1)) {
    l.track = tracks.get(l.lane.branch)!;
    l.rail = railFor(l.track);
  }
  /** `i`, or whatever its line of parents and merges leads to that exists at `at`. */
  const aliveAt = (i: number | undefined, at: number, self: number): number => {
    const seen = new Set([self]);
    while (i !== undefined && i !== 0 && !seen.has(i)) {
      const l = lanes[i];
      if (l.spanStart <= at && at <= l.spanEnd) return i;
      seen.add(i);
      i = at > l.spanEnd && l.lane.merged_into ? index.get(l.lane.merged_into.base) : parentName[i];
    }
    return 0;
  };
  for (const l of lanes.slice(1)) {
    l.parent = aliveAt(parentName[l.index], l.spanStart - FORK_W, l.index);
    if (l.state === "merged") {
      const base = l.lane.merged_into?.base;
      l.mergeTo = aliveAt(base ? index.get(base) : parentName[l.index], l.spanEnd + FORK_W, l.index);
    }
  }

  // --- marks and ruler ----------------------------------------------------------------------
  const marks: MarkLayout[] = [];
  for (const g of groups) {
    const at = Math.min(scale.at(g.to), nowX - 20);
    const near = marks.at(-1);
    if (near && at - near.x < 26) {
      near.lanes.push(...g.lanes);
      near.to = g.to;
    } else marks.push({ x: at, lanes: [...g.lanes], from: g.from, to: g.to });
  }
  const width = nowX + PAD_R;
  const first = points[0][0];
  return {
    lanes,
    byBranch: index,
    nodes,
    deps: deps.filter((d) => rank.has(d.parent_block_id) && rank.has(d.child_block_id)),
    marks,
    ticks: dayTicks(first, now, scale, width),
    hours: hourTicks(now, scale, nowX),
    tracks: 1 + Math.max(0, ...tracks.values()),
    nowX,
    width,
    scale,
  };
}

/** Quiet branches by day, then by week, then by month, the longer ago they are. Oldest first. */
function groupMarks(quiet: BranchLane[], now: number): { lanes: BranchLane[]; from: number; to: number }[] {
  const groups = new Map<string, { lanes: BranchLane[]; from: number; to: number }>();
  for (const l of [...quiet].sort((a, b) => lastActivity(a) - lastActivity(b))) {
    const t = lastActivity(l);
    const age = now - t;
    const size = age < 21 * DAY ? DAY : age < 120 * DAY ? 7 * DAY : 30 * DAY;
    const key = `${size}:${Math.floor(t / size)}`;
    const g = groups.get(key);
    if (g) {
      g.lanes.push(l);
      g.to = t;
    } else groups.set(key, { lanes: [l], from: t, to: t });
  }
  return [...groups.values()].sort((a, b) => a.to - b.to);
}

// --- ruler --------------------------------------------------------------------------------

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const midnight = (t: number, plusDays = 0) => {
  const d = new Date(t);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + plusDays).getTime();
};

/** `Today`, `Yesterday`, `Wed 9 Dec`, `9 Dec 2025`; a range as `3 – 7 Dec` or `Oct – Nov 2025`. */
export function dayLabel(from: number, to: number, now: number): string {
  const a = new Date(from);
  const b = new Date(to);
  const year = b.getFullYear() === new Date(now).getFullYear() ? "" : ` ${b.getFullYear()}`;
  if (midnight(from) === midnight(to)) {
    if (midnight(from) === midnight(now)) return "Today";
    if (midnight(from) === midnight(now, -1)) return "Yesterday";
    return year ? `${a.getDate()} ${MONTHS[a.getMonth()]}${year}` : `${WEEKDAYS[a.getDay()]} ${a.getDate()} ${MONTHS[a.getMonth()]}`;
  }
  const sameMonth = a.getMonth() === b.getMonth() && a.getFullYear() === b.getFullYear();
  if (to - from > 45 * DAY) {
    const fromYear = a.getFullYear() === b.getFullYear() ? "" : ` ${a.getFullYear()}`;
    return `${MONTHS[a.getMonth()]}${fromYear} – ${MONTHS[b.getMonth()]}${year}`;
  }
  return `${a.getDate()}${sameMonth ? "" : ` ${MONTHS[a.getMonth()]}`} – ${b.getDate()} ${MONTHS[b.getMonth()]}${year}`;
}

/** Consecutive stretches of whole days, each wide enough for its label. Today always has its own. */
function dayTicks(first: number, now: number, scale: Scale, width: number): TickLayout[] {
  const starts: number[] = [];
  for (let d = midnight(now); ; ) {
    starts.push(d);
    if (d <= first) break;
    // Days for the last two months, then weeks: enough detail at the size they are drawn.
    d = midnight(d, now - d > 60 * DAY ? -7 : -1);
  }
  const out: TickLayout[] = [];
  let end = width;
  let until = now;
  starts.forEach((d, i) => {
    const last = i === starts.length - 1;
    const from = last ? Math.max(d, midnight(first)) : d;
    const at = last ? 0 : scale.at(d);
    const label = dayLabel(from, until, now);
    if (i > 0 && !last && end - at < label.length * 6.2 + 26) return;
    if (last && out.length && end < label.length * 6.2 + 26) {
      // Nothing left to write in: the oldest label covers it.
      out[out.length - 1].x = 0;
      return;
    }
    out.push({ x: at, end, label });
    end = at;
    until = d - 1;
  });
  return out.reverse();
}

/** Times of day, for today and wherever there is room. */
function hourTicks(now: number, scale: Scale, nowX: number): HourLayout[] {
  const out: HourLayout[] = [];
  let prev = scale.at(midnight(now));
  for (let h = 3; h < 24; h += 1) {
    const t = midnight(now) + h * 3_600_000;
    if (t >= now) break;
    const x = scale.at(t);
    if (x - prev < 72 || nowX - x < 52) continue;
    out.push({ x, label: `${String(h).padStart(2, "0")}:00` });
    prev = x;
  }
  return out;
}

// --- what is readable in the visible stretch of time ----------------------------------------

export interface View {
  left: number;
  /** 0 = unknown (nothing measured yet): everything counts as visible. */
  width: number;
}
/** `full`: name, actions and chat cards. `quiet`: a thin rail, a small name and dots. */
export type Level = "full" | "quiet";

/**
 * The stretch of time being read. At Now it is the present moment, so only branches that reach Now are
 * spelled out. Scrolling back widens it by as much, so branches open up one by one as their time comes
 * into view, instead of all at once.
 */
export function focusZone(l: Pick<GraphLayout, "width">, v: View): [number, number] {
  if (!v.width) return [-Infinity, Infinity];
  const right = Math.min(v.left + v.width, l.width) - PAD_R;
  const back = Math.max(0, l.width - v.width - v.left);
  return [Math.max(v.left, right - back), right];
}

export const inView = (l: { left: number; right: number }, v: View, margin = 0) => !v.width || (l.left < v.left + v.width + margin && l.right > v.left - margin);

export function laneLevels(l: GraphLayout, v: View, emphasised: ReadonlySet<string> = new Set()): Level[] {
  const [from, to] = focusZone(l, v);
  return l.lanes.map((x) => {
    if (x.state === "spine" || emphasised.has(x.lane.branch)) return "full";
    // Branches nobody chats on say all there is to say in one line.
    if (!x.lane.blocks.length && x.state === "idle") return "quiet";
    return x.spanStart <= to + 1 && x.spanEnd >= from - 1 ? "full" : "quiet";
  });
}

/** Row height per track: the most its branches in view ask for, 0 when there are none. */
export function trackHeights(l: GraphLayout, levels: Level[], v: View): number[] {
  const out: number[] = new Array(l.tracks).fill(0);
  const cards = new Set(l.nodes.filter((n) => inView({ left: n.x, right: n.x + n.w }, v, 80)).map((n) => n.lane));
  l.lanes.forEach((x, i) => {
    if (!inView(x, v)) return;
    const h = levels[i] === "quiet" ? ROW_QUIET : cards.has(i) ? ROW_CARDS : ROW_LABEL;
    out[x.track] = Math.max(out[x.track], h);
  });
  return out;
}

/** Distance from the top of a row to its rail, for any height a row passes through while it animates. */
export function railOffset(h: number): number {
  if (h <= ROW_QUIET) return (h / ROW_QUIET) * 21;
  if (h <= ROW_LABEL) return 21 + ((h - ROW_QUIET) / (ROW_LABEL - ROW_QUIET)) * 17;
  return 38 + ((h - ROW_LABEL) / (ROW_CARDS - ROW_LABEL)) * 14;
}
