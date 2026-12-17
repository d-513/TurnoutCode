// The timeline in pixels, at one zoom. Everything here is a continuous function of the zoom: chats grow from
// marks into sheets, rows from a line with a name into a line with room for them. Nothing depends on the
// pointer or on the scroll position.
import type { BranchLane, BranchMerge } from "../../bindings";
import { placeCommits, type CommitMark, type CommitMerge } from "./commits";
import { NOW_COLUMN, ROOM, shrink, TERMINUS_W, walk, type Model, type ModelChat, type ModelLane } from "./model";
import { placeAt, xOf, ZOOM_START, type Place, type Scale } from "./scale";

export const RULER_H = 32;
export const TOP_PAD = 10;
/** Band above the spine for the marks of quiet branches. */
export const MARK_BAND = 30;
/** Anything narrower is drawn as a mark; its title is in the line below the timeline. */
export const SHEET_MIN = 44;
/** A settled chat, at any zoom that shows sheets. */
export const SETTLED_W = 14;

export interface LaneLayout extends ModelLane {
  /** The line, from its fork to its last sign of life (or the last merge in or out of it), or Now. */
  spanStart: number;
  spanEnd: number;
  /** Where committed work ends. Up to `spanEnd` the line is idle. */
  workEnd: number;
  /** Where the next branch on this track begins (Infinity: none). */
  free: number;
  top: number;
  bottom: number;
  /** Height of the line that says what git left unfinished (0: nothing did). */
  noteH: number;
  railY: number;
  /** Height of the band below the rail where its commits are (0: none loaded), and its middle. */
  band: number;
  commitY: number;
  /** How many other lines its fork curve passes over on its way. Far ones are drawn quieter, so that with
   *  many branches they don't cross out everything between. */
  forkCrosses: number;
  /** Its passing loops. They leave and join the nearest row above that is in use there. `open`: goes on until Now. */
  tracks: { row: number; from: number; to: number; y: number; fromY: number; toY: number; open: boolean }[];
}

export interface ChatLayout extends ModelChat {
  index: number;
  x: number;
  w: number;
  y: number;
  /** `false`: only a mark on the line. */
  sheet: boolean;
}

/** A branch went into another one: a curve out of its line (which goes on) to a stop on the receiving line. */
export interface MergeLayout {
  /** Lanes: the branch that went in, and the one that received it. */
  from: number;
  to: number;
  /** Where the curve leaves the line, and where it arrives. */
  x: number;
  toX: number;
  fromY: number;
  toY: number;
  /** Lines it passes over (see `LaneLayout.forkCrosses`). */
  crosses: number;
  merge: BranchMerge;
}

/** Branches without a line, at the time of their last commit. */
export interface MarkLayout {
  x: number;
  lanes: BranchLane[];
  from: number;
  to: number;
}

export interface TimelineLayout {
  model: Model;
  zoom: number;
  scale: Scale;
  lanes: LaneLayout[];
  chats: ChatLayout[];
  marks: MarkLayout[];
  nowX: number;
  width: number;
  bottom: number;
  forkW: number;
  loopW: number;
  nameH: number;
  chatH: number;
  /** Commits on the lines, gathered where they are too close to tell apart. */
  commits: CommitMark[];
  /** Merge commits whose other side is on another line. */
  commitMerges: CommitMerge[];
  /** Each time a branch with a line went into another one. */
  merges: MergeLayout[];
}

export interface LayoutOptions {
  zoom?: number;
  /** Width of the view. A short history is moved right, so Now is always in the same place. */
  minWidth?: number;
  /** Height of the view. Far out, rows move apart as long as that fills it. */
  minHeight?: number;
  /** Touch screens: lines further apart, so what is at their ends can be hit. */
  coarse?: boolean;
}

const lerp = (a: number, b: number, t: number) => a + (b - a) * t;

/** Width of what comes after Now. Phones have no room for names there. */
export const nowColumn = (zoom: number, width: number) => NOW_COLUMN + (width >= 800 ? lerp(TERMINUS_W, 0, detail(Math.max(zoom, 1))) : 0);

/** How much of a chat can be read: 0 far out, 1 from a bit before the starting zoom on. */
export function detail(zoom: number): number {
  const t = Math.max(0, Math.min(1, Math.log(zoom / 14) / Math.log(60 / 14)));
  return t * t * (3 - 2 * t);
}

/** The same layout while its rows are on their way to their new place: `by[i]` is how far lane `i` still has to go. */
export function shifted(l: TimelineLayout, by: number[]): TimelineLayout {
  return {
    ...l,
    lanes: l.lanes.map((x, i) => {
      const d = by[i];
      return d ? { ...x, top: x.top + d, bottom: x.bottom + d, railY: x.railY + d, commitY: x.commitY + d, tracks: x.tracks.map((t) => ({ ...t, y: t.y + d, fromY: t.fromY + d, toY: t.toY + d })) } : x;
    }),
    chats: l.chats.map((c) => (by[c.lane] ? { ...c, y: c.y + by[c.lane] } : c)),
    commits: l.commits.map((c) => (by[c.lane] ? { ...c, y: c.y + by[c.lane] } : c)),
    commitMerges: l.commitMerges.map((c) => (by[c.from] || by[c.to] ? { ...c, fromY: c.fromY + (by[c.from] ?? 0), toY: c.toY + (by[c.to] ?? 0) } : c)),
    merges: l.merges.map((c) => (by[c.from] || by[c.to] ? { ...c, fromY: c.fromY + (by[c.from] ?? 0), toY: c.toY + (by[c.to] ?? 0) } : c)),
  };
}

/**
 * A place of one layout in a newer one with other branches and chats in it: next to the same event. By time
 * alone it could jump, since several events can share a time.
 */
export function placeIn(was: TimelineLayout, next: TimelineLayout, p: Place): Place {
  const key = (l: TimelineLayout, i: number) => {
    const e = l.model.events[i];
    return e && `${e.kind} ${l.model.lanes[e.lane]?.lane.branch} ${l.model.chats[e.chat]?.block.id}`;
  };
  if (p.index >= was.model.events.length) return { ...p, index: next.model.events.length };
  const same = key(was, p.index);
  const index = key(next, p.index) === same ? p.index : next.model.events.findIndex((_, i) => key(next, i) === same);
  return index < 0 ? placeAt(next.scale, next.scale.at(was.scale.timeAt(xOf(was.scale, p)))) : { ...p, index };
}

/** The zoom at which the whole project fits into the view. */
export function fitZoom(m: Model, width: number): number {
  const column = nowColumn(0, width);
  // Up to the starting zoom all distances shrink alike, so one look is enough.
  const full = walk(m, ZOOM_START).nowX - ROOM.left;
  return Math.max(0.05, Math.min(ZOOM_START, (ZOOM_START * (width - column - ROOM.left)) / full));
}

export function layout(m: Model, o: LayoutOptions = {}): TimelineLayout {
  const zoom = o.zoom ?? ZOOM_START;
  const k = shrink(zoom);
  const d = detail(zoom);
  const w = walk(m, zoom);
  const column = nowColumn(zoom, o.minWidth ?? 0);
  const spare = Math.max(0, (o.minWidth ?? 0) - column - w.nowX);
  if (spare) for (const p of w.scale.points) p[1] += spare;
  const nowX = w.nowX + spare;
  const at = w.scale.at;

  const nameH = lerp(15, 22, d);
  const chatH = lerp(7, 28, d);
  const rowGap = lerp(2, 5, d);
  let laneGap = Math.max(lerp(6, 14, d), o.coarse ? 41 - nameH - chatH : 0);
  const band = m.lanes.map((l) => (m.commits.get(l.lane.branch)?.length ? lerp(15, 16, d) : 0));
  const heightOf = (rows: number, lane: number) => nameH + rows * chatH + (rows - 1) * rowGap + band[lane];

  // --- up and down: below every line that passes above ---------------------------------------
  const top = TOP_PAD + (m.quiet.length ? MARK_BAND : 0);
  const noteH = m.lanes.map((l) => (l.lane.dirty?.unfinished ? lerp(0, 22, d) : 0));
  const order = [...m.lanes].sort((a, b) => a.track - b.track);
  const stack = (gap: number) => {
    const tops: number[] = [];
    let bottom = top;
    for (const l of order) {
      let y = top;
      for (const a of l.above) y = Math.max(y, tops[a.lane] + noteH[a.lane] + heightOf(a.rows, a.lane) + gap);
      tops[l.index] = y;
      bottom = Math.max(bottom, y + noteH[l.index] + heightOf(l.rows, l.index) + gap);
    }
    return { tops, bottom };
  };
  let { tops, bottom } = stack(laneGap);
  const spareH = (o.minHeight ?? 0) - bottom;
  const more = lerp(18, 0, d);
  if (spareH > 0 && more > 0.5) {
    laneGap += Math.min(more, (more * spareH) / (stack(laneGap + more).bottom - bottom));
    ({ tops, bottom } = stack(laneGap));
  }

  // --- left and right ------------------------------------------------------------------------
  const free: number[] = m.lanes.map(() => Infinity);
  const byTrack: ModelLane[][] = [];
  for (const l of m.lanes) (byTrack[l.track] ??= []).push(l);
  for (const ls of byTrack) {
    ls?.sort((a, b) => w.startX[a.index] - w.startX[b.index]);
    ls?.forEach((l, i) => i && (free[ls[i - 1].index] = w.startX[l.index] + spare - (ROOM.fork + 8) * k));
  }

  const lanes = m.lanes.map((l): LaneLayout => {
    const i = l.index;
    const open = l.state === "current" || l.state === "spine";
    const spanStart = l.state === "spine" ? ROOM.left : w.startX[i] + spare;
    const sheetsEnd = w.sheetsEnd[i] ? w.sheetsEnd[i] + spare : 0;
    // A line that a branch left or came into reaches the end of that curve.
    const curves = m.merges.flatMap((g, j) => (g.lane === i || g.to === i ? [w.mergeX[j] + spare + Math.max(3, ROOM.fork * k)] : []));
    const spanEnd = open ? nowX : Math.min(nowX - 2, Math.max(spanStart + 24 * k, at(l.to), sheetsEnd + 8 * k, ...curves));
    let lastChat = spanStart;
    for (const c of l.chats) lastChat = Math.max(lastChat, m.chats[c].live ? nowX : (w.endX[c] ?? w.chatX[c]) + spare);
    const done = Math.max(lastChat, at(l.lane.tip?.committed_at ?? 0));
    const y = tops[i];
    const railY = y + noteH[i] + nameH + chatH / 2;
    const low = y + noteH[i] + heightOf(l.rows, i);
    return {
      ...l,
      spanStart,
      spanEnd,
      workEnd: open ? Math.min(done, spanEnd) : spanEnd,
      free: free[i],
      top: y,
      bottom: low,
      noteH: noteH[i],
      railY,
      band: band[i],
      commitY: railY + chatH / 2 + band[i] / 2,
      forkCrosses: 0,
      tracks: [],
    };
  });

  const chats = m.chats.map((c, index): ChatLayout => {
    const l = lanes[c.lane];
    const x = w.chatX[index] + spare;
    const limit = l.state === "idle" ? l.spanEnd - 6 * k : c.live ? nowX : nowX - 8 * k;
    const room = (c.next === null ? limit : w.chatX[c.next] + spare - 8 * k) - x;
    const long = (c.live ? nowX : (w.endX[index] ?? w.chatX[index]) + spare) - x;
    const sheet = chatH >= 20 && room >= SHEET_MIN;
    const width = c.compact ? SETTLED_W * k : Math.min(room, Math.max(long, sheet ? ROOM.sheet * k : 0));
    return { ...c, index, x, w: Math.max(3, width), y: l.railY + c.row * (chatH + rowGap) + (c.row ? l.band : 0), sheet };
  });
  const loopW = Math.max(2, ROOM.loop * k);
  for (const l of lanes) {
    /** Height of the row above `row` that has a chat at `x`; the rail always goes on. */
    const above = (row: number, x: number) => {
      let y = l.railY;
      for (const i of l.chats) {
        const c = chats[i];
        if (c.row > 0 && c.row < row && c.y > y && c.x <= x && c.x + c.w >= x) y = c.y;
      }
      return y;
    };
    l.tracks = l.loops.map((p) => {
      const [first, last] = [chats[p.first], chats[p.last]];
      const to = last.x + last.w;
      return { row: p.row, from: first.x, to, y: last.y, fromY: above(p.row, first.x - loopW), toY: last.live ? l.railY : above(p.row, to + loopW), open: last.live };
    });
  }

  // --- quiet branches -------------------------------------------------------------------------
  const marks: MarkLayout[] = [];
  for (const g of m.quiet) {
    const x = Math.min(at(g.to), nowX - 20);
    const near = marks.at(-1);
    if (near && x - near.x < 26) {
      near.lanes.push(...g.lanes);
      near.to = g.to;
    } else marks.push({ x, lanes: [...g.lanes], from: g.from, to: g.to });
  }

  const forkW = Math.max(3, ROOM.fork * k);
  /** Lines between heights `a` and `b` that are there at `x`. */
  const crossed = (a: number, b: number, x: number) =>
    lanes.filter((o) => o.railY > Math.min(a, b) && o.railY < Math.max(a, b) && o.spanStart - forkW <= x && o.spanEnd + forkW >= x).length;
  for (const l of lanes) {
    if (l.parent !== null) l.forkCrosses = crossed(lanes[l.parent].railY, l.railY, l.spanStart);
  }
  const merges = m.merges.map((g, j): MergeLayout => {
    const x = w.mergeX[j] + spare;
    const [from, to] = [lanes[g.lane], lanes[g.to]];
    return { from: g.lane, to: g.to, x, toX: x + forkW, fromY: from.railY, toY: to.railY, crosses: crossed(to.railY, from.railY, x), merge: g.merge };
  });
  const placed = placeCommits(m, lanes, at, nowX, forkW, merges);
  return { model: m, zoom, scale: w.scale, lanes, chats, marks, nowX, width: nowX + column, bottom, forkW, loopW, nameH, chatH, merges, ...placed };
}

/** Smooth horizontal S-curve between two points (level at both ends). */
export function railCurve(x1: number, y1: number, x2: number, y2: number): string {
  const k = (x2 - x1) * 0.55;
  return `M${x1},${y1} C${x1 + k},${y1} ${x2 - k},${y2} ${x2},${y2}`;
}

// --- what is where ----------------------------------------------------------------------------

export interface Hit {
  lane: number;
  chat: number | null;
}

const HIT = 10;

/**
 * The branch at a point of the canvas, and the chat if it is on one. Between two branches the nearer one
 * wins, and every line can be missed by 10 px.
 */
export function hitTest(l: TimelineLayout, x: number, y: number): Hit | null {
  let best: { lane: LaneLayout; away: number; line: number } | null = null;
  for (const lane of l.lanes) {
    const right = Math.max(lane.spanEnd + 12, Math.min(lane.free, lane.spanStart + 60));
    if (x < lane.spanStart - 8 || x > right) continue;
    let bottom = lane.railY + l.chatH / 2 + lane.band;
    let line = Math.abs(y - lane.railY);
    for (const t of lane.tracks) {
      if (x < t.from - l.loopW || x > t.to + l.loopW) continue;
      bottom = Math.max(bottom, t.y + l.chatH / 2);
      line = Math.min(line, Math.abs(y - t.y));
    }
    const away = y < lane.top ? lane.top - y : y > bottom ? y - bottom : 0;
    if (away > 0 && line > HIT) continue;
    if (!best || away < best.away || (away === best.away && line < best.line)) best = { lane, away, line };
  }
  if (!best) return null;
  const { lane } = best;
  let chat: { index: number; away: number } | null = null;
  for (const i of lane.chats) {
    const c = l.chats[i];
    if (Math.abs(y - c.y) > Math.max(HIT - 2, l.chatH / 2)) continue;
    const away = Math.max(c.x - x, x - c.x - c.w, 0) + Math.abs(y - c.y) / 100;
    if (away < 5 && (!chat || away < chat.away)) chat = { index: i, away };
  }
  return { lane: lane.index, chat: chat?.index ?? null };
}

/**
 * Where the arrow keys lead: up and down through the branches, to a chat of theirs if one is in `view`
 * (going to another branch never travels through time); left and right through one branch's chats.
 */
export function neighbour(l: TimelineLayout, from: Hit | null, key: "up" | "down" | "left" | "right", view: { left: number; right: number }): Hit | null {
  const away = (c: ChatLayout, x: number) => Math.max(c.x - x, x - c.x - c.w, 0);
  const closest = (lane: LaneLayout, x: number, among = lane.chats): number | null =>
    among.reduce<number | null>((best, i) => (best === null || away(l.chats[i], x) < away(l.chats[best], x) ? i : best), null);
  const seen = (lane: LaneLayout) => lane.chats.filter((i) => l.chats[i].x < view.right && l.chats[i].x + l.chats[i].w > view.left);
  const middle = Math.min(l.nowX, view.left + (view.right - view.left) * 0.6);
  const now = from && l.lanes[from.lane];
  if (!now) return { lane: 0, chat: closest(l.lanes[0], middle, seen(l.lanes[0])) };

  const here = from.chat === null ? null : l.chats[from.chat];
  if (key === "left" || key === "right") {
    if (!here) return { lane: now.index, chat: closest(now, middle) };
    const order = [...now.chats].sort((a, b) => l.chats[a].x - l.chats[b].x || a - b);
    const next = order[order.indexOf(here.index) + (key === "left" ? -1 : 1)];
    return next === undefined ? from : { lane: now.index, chat: next };
  }
  const dir = key === "up" ? -1 : 1;
  const x = here && here.x < view.right && here.x + here.w > view.left ? Math.max(here.x, Math.min(here.x + here.w, middle)) : middle;
  // Chats next to each other on the same branch come before the next branch.
  const beside = here && now.chats.find((i) => l.chats[i].row === here.row + dir && away(l.chats[i], x) === 0);
  if (beside != null) return { lane: now.index, chat: beside };
  let next: LaneLayout | null = null;
  for (const o of l.lanes) {
    if (o === now || x < o.spanStart - 8 || x > Math.max(o.spanEnd, o.spanStart + 24) + 8) continue;
    const dy = (o.railY - now.railY) * dir;
    if (dy > 0 && (!next || dy < (next.railY - now.railY) * dir)) next = o;
  }
  return next ? { lane: next.index, chat: closest(next, x, seen(next)) } : from;
}
