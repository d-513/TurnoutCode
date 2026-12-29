// Whether a conversation follows its end while it grows. Pure; the chat's list (features/blocks/EventStream.tsx) feeds
// it what the scroller measured and what the user did, and does what it says.
//
// - At the end, the list follows new output: every growth puts the end back in view before it is painted.
// - Any move up by the user, even one pixel, stops following at once (the wheel, a key, a finger, the scrollbar).
// - Back at the end (or within `NEAR` of it, moving down), it follows again.
// - While not following, what the user reads stays where it is when something above it changes size.
// - While the scrollbar is held, nothing is written to the scroll position.

/** Within this many pixels of the end, moving down, counts as being back at the end. */
export const NEAR = 48;
/** The end itself: rounding and fractional pixels (WebKit/Tauri DPR clamping). A clamp after content shrank lands here too. */
export const AT_END = 4;

export type Follow = {
  following: boolean;
  /** The scroll position last seen. */
  top: number;
  /** Inclusive range `[min, max]` of programmatic scrollTop values written since the last settled scroll event. */
  wrote: [number, number] | null;
  /** The scrollbar (or the list by a pointer) is held: the user drags. */
  held: boolean;
  /** Something new came in while the user looked elsewhere. */
  unseen: boolean;
};

export type Metrics = { top: number; height: number; client: number };

export const start = (): Follow => ({ following: true, top: 0, wrote: null, held: false, unseen: false });

export const distance = (m: Metrics) => Math.max(0, m.height - m.top - m.client);
export const bottom = (m: Metrics) => Math.max(0, m.height - m.client);

/** Merge a programmatic scroll write into the in-flight `wrote` range. */
export const withWrite = (prev: [number, number] | null, actual: number): [number, number] =>
  prev ? [Math.min(prev[0], actual), Math.max(prev[1], actual)] : [actual, actual];

/** The user means to go up (wheel or touchpad up, a key up, a finger pulling down): stop following now, before the
 *  scroll event says so. Without a scroll there is nothing to see, but the next growth must not pull them back. */
export function intendUp(s: Follow, m: Metrics): Follow {
  // Nothing above to go to: still at the end.
  if (bottom(m) <= AT_END) return s;
  return s.following ? { ...s, following: false } : s;
}

/** The user means to go down (wheel or touchpad down, a key down, a finger pushing up): if already at or near the end
 *  (where the browser may not fire a `scroll` event because `scrollTop` is already clamped), follow again. */
export function intendDown(s: Follow, m: Metrics): Follow {
  if (s.held || s.following) return s;
  if (distance(m) <= NEAR) return { ...s, following: true, unseen: false };
  return s;
}

/** The scrollbar is grabbed or let go. On letting go, following is where it was dropped. */
export function hold(s: Follow, held: boolean, m: Metrics): Follow {
  if (held) return { ...s, held: true };
  const end = distance(m) <= AT_END;
  return { ...s, held: false, following: end, unseen: end ? false : s.unseen };
}

/** A scroll event. Our own writes (including earlier in-flight writes when streaming rapidly) are recognised and change nothing. */
export function scrolled(s: Follow, m: Metrics): Follow {
  if (s.wrote !== null && m.top >= s.wrote[0] - 1 && m.top <= s.wrote[1] + 1) {
    const settled = Math.abs(m.top - s.top) <= 1;
    return { ...s, top: settled ? m.top : s.top, wrote: settled ? null : s.wrote };
  }
  const d = distance(m);
  const up = m.top < s.top - 0.5;
  let following = s.following;
  // Once upward intent or scrolling has detached us, smooth scrolling's first small eased frames
  // (still within `AT_END` of the bottom) must not snap `following` back on.
  if (up && !s.following) following = false;
  else if (d <= AT_END) following = !s.held || following;
  else if (up) following = false;
  else if (!s.held && m.top > s.top && d <= NEAR) following = true;
  return { ...s, top: m.top, wrote: null, following, unseen: following ? false : s.unseen };
}

/** Something changed size: the content (new output, a tool call opening, an image loading) or the view (a growing
 *  message bar, a smaller window). Says where to scroll to, or null to leave it (then the caller keeps what is read
 *  in place, `keep`). `grew`: the content got taller. */
export function resized(s: Follow, m: Metrics, grew: boolean): { next: Follow; to: number | null } {
  if (s.following && !s.held) {
    const to = bottom(m);
    if (Math.abs(to - m.top) <= 0.5) return { next: { ...s, top: m.top }, to: null };
    return { next: { ...s, wrote: withWrite(s.wrote, to), top: to }, to };
  }
  // Everything fits in the viewport (nothing above to scroll to): follow again.
  // Never re-attach solely because `distance(m) <= AT_END`, or a layout tick right after upward wheel
  // intent (before smooth scrolling clears 4px) would flip `following` back on and snap back to the end.
  if (!s.held && bottom(m) <= AT_END) return { next: { ...s, following: true, unseen: false }, to: null };
  return { next: grew && !s.following ? { ...s, unseen: true } : s, to: null };
}

/** Where to scroll so that the thing being read stays where it was: it was `before` pixels from the view's top and
 *  is `after` now. Null: nothing to do (no anchor, or it didn't move). */
export function keep(s: Follow, m: Metrics, before: number | null, after: number | null): { next: Follow; to: number | null } {
  if (s.following || s.held || before === null || after === null) return { next: s, to: null };
  const delta = after - before;
  if (Math.abs(delta) < 0.5) return { next: s, to: null };
  const to = Math.min(bottom(m), Math.max(0, m.top + delta));
  if (Math.abs(to - m.top) < 0.5) return { next: s, to: null };
  return { next: { ...s, wrote: withWrite(s.wrote, to), top: to }, to };
}

/** "Jump to latest": back to the end, and following. */
export function jump(s: Follow, m: Metrics): { next: Follow; to: number } {
  const to = bottom(m);
  return { next: { ...s, following: true, unseen: false, held: false, wrote: withWrite(s.wrote, to), top: to }, to };
}

/** Show "Jump to latest": away from the end, and either something new came in or scrolled noticeably above the bottom. */
export const showJump = (s: Follow, m: Metrics) => !s.following && distance(m) > NEAR && (s.unseen || distance(m) > 80);

/** Keys that move a scroller up (and those that move it down, which may bring the user back to the end). */
export const UP_KEYS = new Set(["ArrowUp", "PageUp", "Home"]);
export const DOWN_KEYS = new Set(["ArrowDown", "PageDown", "End"]);
