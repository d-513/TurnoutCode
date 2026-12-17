// The strip below the timeline: every line of the project in a box 1000 wide and 24 high. With more tracks than
// it has rows they share rows, so that many branches stay a few lines instead of one solid wedge.
import type { TimelineLayout } from "./layout";

/** Rows the strip has room for, 2 apart. More tracks than that share them. */
export const STRIP_ROWS = 9;

export interface StripLine {
  key: string;
  x1: number;
  x2: number;
  y: number;
  width: number;
  /** The branch it is, `null` where several share the line (drawn neutral). */
  lane: number | null;
  /** Every branch on it is over (idle or merged). */
  over: boolean;
}

export function stripLines(l: TimelineLayout): StripLine[] {
  const k = 1000 / l.width;
  const tracks = l.model.tracks;
  const spans = l.lanes.map((x) => ({ x1: x.spanStart * k, x2: Math.max(x.spanStart * k + 1, x.spanEnd * k), over: x.state === "idle" || x.state === "merged" }));
  if (tracks <= STRIP_ROWS) {
    const step = Math.min(3, 18 / Math.max(1, tracks));
    return l.lanes.map((x, i) => ({ key: x.lane.branch, ...spans[i], y: 4 + x.track * step, width: Math.min(1.5, step), lane: i }));
  }
  // The spine keeps the top row; the other tracks are spread over the rest, in their order.
  const rows: number[][] = [];
  l.lanes.forEach((x, i) => (rows[x.track ? 1 + Math.floor(((x.track - 1) * (STRIP_ROWS - 1)) / (tracks - 1)) : 0] ??= []).push(i));
  const out: StripLine[] = [];
  rows.forEach((lanes, row) => {
    // A hairline in the middle of a pixel row.
    const y = 4.5 + row * 2;
    if (lanes.length === 1) {
      out.push({ key: `${row}`, ...spans[lanes[0]], y, width: 1, lane: lanes[0] });
      return;
    }
    // Overlapping lines become one, so the row doesn't get darker where many are.
    const sorted = lanes.map((i) => spans[i]).sort((a, b) => a.x1 - b.x1);
    let run: Omit<StripLine, "key" | "y" | "width" | "lane"> | null = null;
    const flush = () => run && out.push({ key: `${row}:${run.x1}`, ...run, y, width: 1, lane: null });
    for (const s of sorted) {
      if (run && s.x1 <= run.x2 + 1) {
        run.x2 = Math.max(run.x2, s.x2);
        run.over &&= s.over;
      } else {
        flush();
        run = { ...s };
      }
    }
    flush();
  });
  return out;
}
