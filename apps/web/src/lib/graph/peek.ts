// Where the timeline's read-out of the thing under the pointer or the keyboard goes: next to that thing, above it
// where there is room, inside the view. It is drawn over the canvas and takes no room, so nothing moves for it.
import type { TimelineLayout } from "./layout";

/** Widest a read-out gets. */
export const PEEK_W = 320;
const EDGE = 8;
const GAP = 6;
/** Less room than this above the thing, and the read-out goes below it. */
const ABOVE_MIN = 84;

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** `top` is the read-out's lower edge when `above`, its upper edge otherwise. Canvas coordinates. */
export interface PeekPlace {
  left: number;
  top: number;
  above: boolean;
  width: number;
}

/** `view`: the part of the canvas that is on screen. */
export function placePeek(box: Box, view: { left: number; top: number; width: number; height: number }): PeekPlace {
  const width = Math.max(0, Math.min(PEEK_W, view.width - 2 * EDGE));
  const left = Math.max(view.left + EDGE, Math.min(box.x, view.left + view.width - width - EDGE));
  const above = box.y - view.top >= ABOVE_MIN || box.y - view.top >= view.top + view.height - (box.y + box.h);
  return { left, top: above ? box.y - GAP : box.y + box.h + GAP, above, width };
}

/** Where a branch went into another one (`TimelineLayout.merges`), if the point is on that stop. */
export function hitMerge(l: TimelineLayout, x: number, y: number): number | null {
  let best: number | null = null;
  let bestD = 8;
  l.merges.forEach((g, i) => {
    const d = Math.hypot(x - g.toX, y - g.toY);
    if (d <= bestD) [best, bestD] = [i, d];
  });
  return best;
}
