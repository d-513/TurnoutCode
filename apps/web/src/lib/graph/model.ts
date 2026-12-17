// The part of the timeline that does not depend on the zoom: which branches have a line, in what order
// things happened, who forked from whom, which chats ran side by side, and which line is above which.
//
//   main ─┬──[Fix flaky]───┬──────────────●──[Explain auth]────┤      row 0 of a branch is its rail
//         ╰─ feat/auth ──[Plan]──[Build]──╯                    │ Now
//                            ╰──[Tests]──╯   ← a passing loop: row 1, only where chats overlap in time
//
// Lines are packed into tracks once, at the starting zoom. Zooming scales all distances alike, so a
// branch never changes places with another one while the user zooms (layout.ts turns this into pixels).
import type { Block, BlockDependency, BranchGraph, BranchLane, BranchMerge, ChatMove, GraphCommit } from "../../bindings";
import { buildFamily, foldedInto, spent } from "../family";
import { firstActivity, isLive, lastActivity, laneState, mergesOf, OPEN_MS, splitBranches, topoBlocks, type LaneState } from "./branches";
import { gap, IDLE_MAX, makeScale, ZOOM_START, type Scale } from "./scale";

const DAY = 86_400_000;
const HOUR = 3_600_000;

/** Room for things at the starting zoom and closer, in pixels. Further out it shrinks with everything else. */
export const ROOM = {
  left: 28,
  /** Horizontal run of a fork / merge curve. */
  fork: 40,
  /** From where a branch starts to its first chat. */
  lead: 18,
  /** A chat's sheet, when it is not longer by itself and nothing follows. */
  sheet: 232,
  /** From one chat to the next on the same row, at least. */
  next: 150,
  settled: 44,
  /** A chat that runs now, at least. */
  live: 190,
  /** In and out of a passing loop. */
  loop: 18,
  /** A branch that was just created still needs room for its name. */
  fresh: 140,
  between: 24,
};
/** Right of Now: where the loops end, then what can be done next. */
export const NOW_COLUMN = 104;
/** Far out a branch has no room for its name along the line, so it stands at its end, like a terminus. */
export const TERMINUS_W = 160;

const TRACK_RAILS = [1, 2, 3, 5];
/** Rail colour of a track: the spine is neutral, the others cycle. Amber is left out, it means something else. */
export const railFor = (track: number) => (track === 0 ? 0 : TRACK_RAILS[(track - 1) % TRACK_RAILS.length]);

export interface ModelChat {
  block: Block;
  lane: number;
  /** 0 = on the rail, 1… = next to it, because the rows before were taken. */
  row: number;
  settled: boolean;
  /** Drawn as a mark, not a sheet: settled and not at work, or a one-shot subagent (small even while it works). */
  compact: boolean;
  /** A one-shot subagent started by a chat on another line: it has a mark of its own. Those on the line of their
   *  parent are in `subs`; persistent ones are chats like any other; finished one-shots are not drawn at all. */
  sub: boolean;
  /** One-shot subagents on this chat's line that are not finished, folded into it (any depth). They have no sheet;
   *  the sheet says what they do. */
  subs: Block[];
  live: boolean;
  from: number;
  /** When it ended; `Infinity` while it is going on. */
  to: number;
  /** Next chat on the same row. */
  next: number | null;
  /** The branch it was on before it moved here (the user moved it, or its agent switched), and when. `from` is then
   *  that moment, and the branch it left has a line until then. */
  came: { branch: string; at: number } | null;
}

/** Chats `first`…`last` on `row`, next to the rail. */
export interface ModelLoop {
  row: number;
  first: number;
  last: number;
}

export interface ModelLane {
  lane: BranchLane;
  index: number;
  state: LaneState;
  track: number;
  /** Rail colour index: `railVar(rail)`. */
  rail: number;
  /** Lane the rail forks from (null for the spine). */
  parent: number | null;
  from: number;
  /** End of an idle branch: its last sign of life, or when the last branch left it. */
  to: number;
  /** Indices into `Model.chats`, oldest first. */
  chats: number[];
  loops: ModelLoop[];
  rows: number;
  /** Lanes that pass above this one, and how many of their rows do. */
  above: { lane: number; rows: number }[];
}

/** The branch of a lane went into another lane at `at`: a curve out of its line, which goes on. */
export interface ModelMerge {
  /** The lane that goes in, and the one that receives. */
  lane: number;
  to: number;
  at: number;
  merge: BranchMerge;
}

interface Event {
  t: number;
  order: number;
  lane: number;
  chat: number;
  kind: "start" | "chat" | "end" | "merge" | "mark";
  rank: number;
  /** Index into `Model.merges`, for `merge`. */
  merge?: number;
}

export interface QuietGroup {
  lanes: BranchLane[];
  from: number;
  to: number;
}

export interface Model {
  lanes: ModelLane[];
  byBranch: Map<string, number>;
  chats: ModelChat[];
  /** Every merge of a branch with a line into another with one, oldest first. */
  merges: ModelMerge[];
  deps: BlockDependency[];
  /** Branches without a line, by when they were last touched. */
  quiet: QuietGroup[];
  events: Event[];
  now: number;
  tracks: number;
  /** Commits of the branches that have a line, newest first. */
  commits: ReadonlyMap<string, GraphCommit[]>;
}

export interface ModelOptions {
  defaultBranch?: string;
  settled?: ReadonlySet<string>;
  /** Leave settled chats out. */
  hideSettled?: boolean;
  /** Branches that must have a line (selected, or being written to in the composer). */
  pinned?: ReadonlySet<string>;
  /** Branch that must reach Now, because a chat is about to start on it. */
  composing?: string | null;
  /** Tracks of the previous model: a branch keeps its place when others come and go. */
  previous?: ReadonlyMap<string, number>;
  now?: number;
  /** Commits per branch, newest first (`api.graphCommits`). A line starts no later than its oldest one. */
  commits?: ReadonlyMap<string, GraphCommit[]>;
}

/**
 * Interval packing: the first track that is free for the whole interval, in the order given. Items that still
 * fit on the track they had keep it, whatever happened around them. Track 0 belongs to the spine.
 */
export function packTracks(items: { key: string; left: number; right: number }[], previous?: ReadonlyMap<string, number>): Map<string, number> {
  const used: [number, number][][] = [];
  const out = new Map<string, number>();
  const fits = (t: number, l: number, r: number) => (used[t] ?? []).every(([a, b]) => r <= a || l >= b);
  const put = (key: string, t: number, l: number, r: number) => {
    (used[t] ??= []).push([l, r]);
    out.set(key, t);
  };
  for (const i of items) {
    const t = previous?.get(i.key);
    if (t && fits(t, i.left, i.right)) put(i.key, t, i.left, i.right);
  }
  for (const i of items) {
    if (out.has(i.key)) continue;
    let t = 1;
    while (!fits(t, i.left, i.right)) t++;
    put(i.key, t, i.left, i.right);
  }
  return out;
}

const emptyLane = (branch: string): BranchLane => ({ branch, parent_branch: null, blocks: [], lease: null, pr: null, behind_origin: 0, ahead_origin: 0 });

/** Room a branch needs for its name and its menu. */
export const nameWidth = (branch: string) => Math.min(branch.length, 28) * 6.9 + 40;

/** Put the chats of one branch on rows: the first one that is free when a chat starts. */
function assignRows(lane: ModelLane, chats: ModelChat[]) {
  const rows: { end: number; last: number }[] = [];
  let loops = new Map<number, ModelLoop>();
  let busyUntil = -Infinity;
  for (const i of lane.chats) {
    const c = chats[i];
    if (c.from >= busyUntil) loops = new Map();
    busyUntil = Math.max(busyUntil, c.to);
    let r = rows.findIndex((x) => x.end <= c.from);
    if (r < 0) r = rows.length;
    if (rows[r]) chats[rows[r].last].next = i;
    rows[r] = { end: c.to, last: i };
    c.row = r;
    if (!r) continue;
    const loop = loops.get(r);
    if (loop) loop.last = i;
    else {
      const started = { row: r, first: i, last: i };
      loops.set(r, started);
      lane.loops.push(started);
    }
  }
  lane.rows = Math.max(1, rows.length);
}

/** Quiet branches by day, then by week, then by month, the longer ago they are. Oldest first. */
function groupQuiet(quiet: BranchLane[], now: number): QuietGroup[] {
  const groups = new Map<string, QuietGroup>();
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

export function buildModel(graph: BranchGraph, opts: ModelOptions = {}): Model {
  const settledSet = opts.settled ?? new Set<string>();
  const def = opts.defaultBranch ?? graph.lanes.find((l) => !l.parent_branch)?.branch ?? graph.lanes[0]?.branch ?? "main";
  const all = graph.lanes.some((l) => l.branch === def) ? graph.lanes : [emptyLane(def), ...graph.lanes];
  const now = all.reduce((t, l) => Math.max(t, lastActivity(l)), opts.now ?? Date.now());
  // Chats that moved: a chat is on its branch from when it came, and the branch it left has a line until then.
  const moves = graph.moves ?? [];
  const arrived = new Map<string, ChatMove>();
  const started = new Map<string, number>();
  const left = new Map<string, number>();
  const blockAt = new Map(all.flatMap((l) => l.blocks.map((b) => [b.id, b] as const)));
  for (const m of moves) {
    const b = blockAt.get(m.block_id);
    if (!b) continue;
    if (!arrived.has(m.block_id)) started.set(m.from_branch, Math.min(started.get(m.from_branch) ?? Infinity, b.created_at));
    arrived.set(m.block_id, m);
    left.set(m.from_branch, Math.max(left.get(m.from_branch) ?? 0, m.at));
  }
  for (const [id, m] of arrived) if (m.to_branch !== blockAt.get(id)?.branch) arrived.delete(id);
  const pinned = new Set(opts.pinned);
  for (const [branch, at] of left) if (now - at < OPEN_MS && all.some((l) => l.branch === branch)) pinned.add(branch);
  const startOf = (lane: BranchLane) => {
    const seen = [lane.created_at ?? 0, ...lane.blocks.map((b) => arrived.get(b.id)?.at ?? b.created_at), started.get(lane.branch) ?? 0];
    const known = seen.filter((t) => t > 0);
    return known.length ? Math.min(...known) : firstActivity(lane);
  };
  const { shown, quiet } = splitBranches(all, { defaultBranch: def, pinned, now });
  const source = [...shown].sort((a, b) => Number(b.branch === def) - Number(a.branch === def));
  const byBranch = new Map(source.map((l, i) => [l.branch, i]));
  const parents = source.map((l) => (l.parent_branch && l.parent_branch !== l.branch ? byBranch.get(l.parent_branch) : undefined));

  const lanes: ModelLane[] = source.map((lane, index) => ({
    lane,
    index,
    state: lane.branch === opts.composing && lane.branch !== def ? "current" : laneState(lane, { defaultBranch: def, settled: settledSet, now }),
    track: 0,
    rail: 0,
    parent: null,
    from: Math.min(startOf(lane) || now, opts.commits?.get(lane.branch)?.at(-1)?.at || Infinity),
    to: 0,
    chats: [],
    loops: [],
    rows: 1,
    above: [],
  }));

  // A parent exists at least since its first child forked.
  const depth: number[] = [];
  lanes.forEach((l, i) => {
    const seen = new Set([i]);
    for (let p = parents[i]; p !== undefined && !seen.has(p); p = parents[p]) {
      seen.add(p);
      lanes[p].from = Math.min(lanes[p].from, l.from);
    }
    depth[i] = seen.size;
  });

  // --- chats ------------------------------------------------------------------------------
  const family = buildFamily(all.flatMap((l) => l.blocks));
  const folded = foldedInto(family);
  // A finished one-shot subagent is gone from the timeline: its report in the parent's chat is what is left of it.
  const carried = new Map<string, Block[]>();
  for (const [id, to] of folded) {
    const b = blockAt.get(id);
    if (b && !spent(b)) carried.set(to.id, [...(carried.get(to.id) ?? []), b]);
  }
  const blocks = source.flatMap((l) =>
    l.blocks.filter((b) => !folded.has(b.id) && !spent(b) && !(opts.hideSettled && settledSet.has(b.id))).map((b) => ({ b, lane: byBranch.get(l.branch)! })),
  );
  const laneOf = new Map(blocks.map((x) => [x.b.id, x.lane]));
  const chats: ModelChat[] = topoBlocks(blocks.map((x) => x.b), graph.dependencies).map((block) => {
    const live = isLive(block);
    const waits = block.status === "planned" || block.status === "blocked";
    const m = arrived.get(block.id);
    const from = Math.max(block.created_at, m?.at ?? 0);
    const sub = family.parent.has(block.id) && !block.started_by?.persistent;
    return {
      block,
      lane: laneOf.get(block.id)!,
      row: 0,
      settled: settledSet.has(block.id),
      compact: (settledSet.has(block.id) && !live) || sub,
      sub,
      subs: carried.get(block.id) ?? [],
      live,
      from,
      to: live ? Infinity : waits ? from : Math.max(from, block.updated_at),
      next: null,
      came: m ? { branch: m.from_branch, at: m.at } : null,
    };
  });
  chats.forEach((c, i) => lanes[c.lane].chats.push(i));

  // --- what happened, in order --------------------------------------------------------------
  const events: Event[] = [];
  const merges: ModelMerge[] = [];
  for (const l of lanes) {
    l.chats.sort((a, b) => chats[a].from - chats[b].from || a - b);
    assignRows(l, chats);
    if (l.index > 0) events.push({ t: l.from, order: 0, lane: l.index, chat: -1, kind: "start", rank: depth[l.index] });
    l.to = Math.max(lastActivity(l.lane) || now, left.get(l.lane.branch) ?? 0);
    // Each time the branch went into another one that has a line: a curve, and the line goes on.
    if (l.index > 0) {
      for (const m of mergesOf(l.lane)) {
        const to = byBranch.get(m.base);
        if (to === undefined || to === l.index) continue;
        const at = Math.max(m.merged_at, l.from);
        merges.push({ lane: l.index, to, at, merge: m });
        events.push({ t: at, order: 3, lane: l.index, chat: -1, kind: "merge", rank: merges.length - 1, merge: merges.length - 1 });
        l.to = Math.max(l.to, at);
      }
    }
  }
  // A line that took a branch in is there at least until then.
  for (const g of merges) lanes[g.to].to = Math.max(lanes[g.to].to, g.at);
  chats.forEach((c, i) => {
    events.push({ t: c.from, order: 2, lane: c.lane, chat: i, kind: "chat", rank: i });
    if (c.to > c.from && c.to < Infinity) events.push({ t: c.to, order: 1, lane: c.lane, chat: i, kind: "end", rank: i });
  });
  // The spine's history (its commits) reaches back before anything else happened: the timeline starts there, so its
  // oldest commits are where they were made and not piled up at the left edge.
  if (lanes[0] && lanes[0].from < now) events.push({ t: lanes[0].from, order: 0, lane: -1, chat: -1, kind: "mark", rank: -1 });
  // Quiet branches older than everything else get a stretch of their own; the rest sit between the events.
  const firstT = events.reduce((t, e) => Math.min(t, e.t), now);
  const groups = groupQuiet(quiet, now);
  for (const g of groups) if (g.to < firstT) events.push({ t: g.to, order: 0, lane: -1, chat: -1, kind: "mark", rank: 0 });
  events.sort((a, b) => a.t - b.t || a.order - b.order || a.rank - b.rank);

  // --- forks and merges -----------------------------------------------------------------------
  // A quiet branch that others started from is drawn at least until the last of them left it.
  lanes.forEach((l, i) => {
    const p = parents[i];
    if (p && lanes[p].state === "idle") lanes[p].to = Math.max(lanes[p].to, l.from);
  });
  /** `i`, or whatever its line of parents and merges leads to that exists at `at`. */
  const aliveAt = (i: number | undefined, at: number, self: number): number => {
    const seen = new Set([self]);
    while (i !== undefined && i !== 0 && !seen.has(i)) {
      const l = lanes[i];
      const over = l.state !== "current" && at > l.to;
      if (l.from <= at && !over) return i;
      seen.add(i);
      i = parents[i];
    }
    return 0;
  };
  for (const l of lanes.slice(1)) {
    l.parent = aliveAt(parents[l.index], l.from, l.index);
  }

  const ids = new Set(chats.map((c) => c.block.id));
  const model: Model = {
    lanes,
    byBranch,
    chats,
    merges,
    deps: graph.dependencies.filter((d) => ids.has(d.parent_block_id) && ids.has(d.child_block_id)),
    quiet: groups,
    events,
    now,
    tracks: 1,
    commits: new Map(source.flatMap((l) => (opts.commits?.has(l.branch) ? [[l.branch, opts.commits.get(l.branch)!]] : []))),
  };
  assignTracks(model, opts.previous);
  return model;
}

/**
 * Branches that reach Now first, oldest on top: whatever moment you look at, the lines that existed then are at
 * the top without gaps, and a new branch never pushes the others away.
 */
function assignTracks(m: Model, previous?: ReadonlyMap<string, number>) {
  const w = walk(m, ZOOM_START);
  const box = m.lanes.map((l) => {
    const left = w.startX[l.index] - ROOM.fork;
    if (l.state === "spine") return { left: -Infinity, right: Infinity };
    if (l.state === "current") return { left, right: Infinity };
    // A curve out of or into the line needs its room too.
    const curves = m.merges.flatMap((g, k) => (g.lane === l.index || g.to === l.index ? [w.mergeX[k] + ROOM.fork] : []));
    const end = Math.max(Math.max(w.scale.at(l.to), w.sheetsEnd[l.index]) + 14, ...curves);
    return { left, right: Math.max(end, w.startX[l.index] + nameWidth(l.lane.branch)) + ROOM.between };
  });
  const order = m.lanes
    .slice(1)
    .sort((a, b) => Number(b.state === "current") - Number(a.state === "current") || a.from - b.from || a.lane.branch.localeCompare(b.lane.branch));
  const tracks = packTracks(order.map((l) => ({ key: l.lane.branch, ...box[l.index] })), previous);
  for (const l of order) {
    l.track = tracks.get(l.lane.branch)!;
    l.rail = railFor(l.track);
    m.tracks = Math.max(m.tracks, l.track + 1);
  }
  const loopBox = m.lanes.map((l) =>
    l.loops.map((p) => ({
      row: p.row,
      left: w.chatX[p.first] - ROOM.loop,
      right: m.chats[p.last].live ? Infinity : Math.max(w.endX[p.last], w.chatX[p.last] + ROOM.sheet) + ROOM.loop,
    })),
  );
  for (const l of order) {
    const mine = box[l.index];
    for (const o of m.lanes) {
      if (o.track >= l.track) continue;
      const theirs = box[o.index];
      if (theirs.left >= mine.right || theirs.right <= mine.left) continue;
      let rows = 1;
      for (const p of loopBox[o.index]) if (p.left < mine.right && p.right > mine.left) rows = Math.max(rows, p.row + 1);
      l.above.push({ lane: o.index, rows });
    }
  }
}

export interface Walk {
  scale: Scale;
  startX: number[];
  /** Where each merge (`Model.merges`) leaves its line; it arrives `ROOM.fork` later. */
  mergeX: number[];
  /** Right end of the sheets on each lane, so an idle line reaches past them. */
  sheetsEnd: number[];
  chatX: number[];
  endX: number[];
  nowX: number;
}

/** How far out: 1 at the starting zoom and closer, less when room has to shrink. */
export const shrink = (zoom: number) => Math.min(1, zoom / ZOOM_START);

/** Put every event on the x axis. A stretch is widened where something in it would have no room to be read. */
export function walk(m: Model, zoom: number): Walk {
  const k = shrink(zoom);
  const points: [number, number][] = [];
  const startX: number[] = m.lanes.map(() => ROOM.left);
  const mergeX: number[] = [];
  const sheetsEnd: number[] = m.lanes.map(() => 0);
  const chatX: number[] = [];
  const endX: number[] = [];
  const rowX = new Map<number, number>();
  let x = ROOM.left + ROOM.fork * k;
  let alive = 0;
  let prev = m.events[0]?.t ?? m.now;
  let need = 0;
  const advance = (t: number) => {
    const dt = t - prev;
    if (dt > 0) x += alive > 0 && dt < 2 * HOUR ? zoom * gap(dt) : Math.min(IDLE_MAX, zoom * gap(dt));
    prev = t;
  };
  for (const e of m.events) {
    advance(e.t);
    const l = m.lanes[e.lane];
    if (e.kind === "start") {
      // Room for the curve to leave the parent's rail after that one began.
      if (l.parent) x = Math.max(x, startX[l.parent] + (ROOM.fork + 12) * k);
      startX[e.lane] = x;
      if (l.state === "current") need = Math.max(need, x + ROOM.fresh * k);
    } else if (e.kind === "chat") {
      const c = m.chats[e.chat];
      const key = e.lane * 1000 + c.row;
      x = Math.max(x, startX[e.lane] + ROOM.lead * k, rowX.get(key) ?? 0);
      chatX[e.chat] = x;
      if (c.to > c.from) alive++;
      rowX.set(key, x + (c.compact ? ROOM.settled : ROOM.next) * k);
      sheetsEnd[e.lane] = Math.max(sheetsEnd[e.lane], x + (c.compact ? ROOM.settled : ROOM.sheet) * k);
      need = Math.max(need, x + (c.compact ? ROOM.settled : c.live ? ROOM.live : ROOM.next) * k);
    } else if (e.kind === "end") {
      endX[e.chat] = x;
      alive--;
    } else if (e.kind === "merge") {
      // After the chats that began before it (the later ones are not placed yet).
      for (const i of l.chats) if (chatX[i] !== undefined) x = Math.max(x, chatX[i] + ((m.chats[i].compact ? ROOM.settled : ROOM.next) + (m.chats[i].row ? ROOM.loop : 0)) * k);
      x = Math.max(x, startX[e.lane] + ROOM.lead * k);
      mergeX[e.merge!] = x;
      need = Math.max(need, x + ROOM.fork * k);
    }
    points.push([e.t, x]);
  }
  advance(m.now);
  const nowX = Math.max(x, need);
  points.push([m.now, nowX]);
  return { scale: makeScale(points), startX, mergeX, sheetsEnd, chatX, endX, nowX };
}
