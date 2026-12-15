// Time ↔ pixels. The zoom is the number of pixels for one unit of `gap`, roughly half an hour of work.
// Doubling it doubles the distance between any two moments, so zooming never reorders anything.

const MIN = 60_000;

/** Starting zoom: an hour with something going on is about 130 px, a quiet night about 210. */
export const ZOOM_START = 90;
/** A minute of work is 70 px or more. */
export const ZOOM_MAX = 1200;
/** Further in, quiet stretches stop growing: there is nothing in them to read. */
export const IDLE_MAX = 290;

/**
 * Length of a stretch between two neighbouring events, in units of zoom. Close to linear for minutes,
 * then flatter and flatter: a night costs little more than an hour, a month little more than a night.
 */
export function gap(dtMs: number): number {
  return 3.2 * (1 - (1 + Math.max(0, dtMs) / (10 * MIN)) ** (-1 / 3.2));
}

/**
 * Piecewise linear through `[time, x]` points sorted by both. Several points can share a time, where room
 * was made for something to be readable.
 */
export interface Scale {
  points: [number, number][];
  at: (t: number) => number;
  timeAt: (x: number) => number;
}

/** Last point at or before `v`. */
function find(points: [number, number][], v: number, k: 0 | 1): number {
  let lo = 0;
  let hi = points.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (points[mid][k] <= v) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

export function makeScale(points: [number, number][]): Scale {
  const map = (v: number, from: 0 | 1, to: 0 | 1) => {
    if (v <= points[0][from]) return points[0][to];
    const i = find(points, v, from);
    const a = points[i];
    const b = points[i + 1];
    if (!b) return a[to];
    const d = b[from] - a[from];
    return d ? a[to] + ((b[to] - a[to]) * (v - a[from])) / d : b[to];
  };
  return { points, at: (t) => map(t, 0, 1), timeAt: (x) => map(x, 1, 0) };
}

/** A place on the canvas that survives zooming: between which two events it is, and how far along. */
export interface Place {
  index: number;
  along: number;
  /** Pixels outside the scale: left of the oldest event, or right of Now. */
  beyond: number;
}

export function placeAt({ points }: Scale, x: number): Place {
  const last = points.length - 1;
  if (x <= points[0][1]) return { index: 0, along: 0, beyond: x - points[0][1] };
  if (x >= points[last][1]) return { index: last, along: 0, beyond: x - points[last][1] };
  const index = find(points, x, 1);
  return { index, along: (x - points[index][1]) / (points[index + 1][1] - points[index][1]), beyond: 0 };
}

/** Where a `Place` of one scale is on another scale of the same events. */
export function xOf({ points }: Scale, p: Place): number {
  const a = points[Math.min(p.index, points.length - 1)][1];
  return a + p.along * ((points[p.index + 1]?.[1] ?? a) - a) + p.beyond;
}
