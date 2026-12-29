import { describe, expect, it } from "vitest";
import { AT_END, hold, intendDown, intendUp, jump, keep, NEAR, resized, scrolled, showJump, start, type Follow, type Metrics } from "./follow";

/** A view 500 high over content `height` high, scrolled to `top`. */
const m = (top: number, height = 2000, client = 500): Metrics => ({ top, height, client });
const end = (height = 2000) => m(height - 500, height);
/** Following, at the end of 2000px. */
const atEnd = (): Follow => ({ ...start(), top: 1500 });

describe("following the end", () => {
  it("puts the end back in view when the content grows, and knows its own scroll event", () => {
    const r = resized(atEnd(), m(1500, 2100), true);
    expect(r.to).toBe(1600);
    expect(r.next.following).toBe(true);
    const after = scrolled(r.next, m(1600, 2100));
    expect(after.following).toBe(true);
    expect(after.wrote).toBeNull();
  });

  it("writes nothing when the end is already in view", () => {
    expect(resized(atEnd(), end(), false).to).toBeNull();
  });

  it("stops at once when the user moves up, even by a few pixels past the end", () => {
    const s = scrolled(atEnd(), m(1495));
    expect(s.following).toBe(false);
    // The next growth leaves them where they are.
    expect(resized(s, m(1495, 2300), true).to).toBeNull();
  });

  it("ignores delayed scroll events from an earlier programmatic write during rapid streaming", () => {
    const r1 = resized(atEnd(), m(1500, 2100), true); // writes 1600
    const r2 = resized(r1.next, m(1600, 2250), true); // writes 1750 before scroll(1600) arrives
    const delayed = scrolled(r2.next, m(1600, 2250));
    expect(delayed.following).toBe(true);
    const settled = scrolled(delayed, m(1750, 2250));
    expect(settled.following).toBe(true);
    expect(settled.wrote).toBeNull();
  });

  it("stops on the wheel, a key or a finger before any scroll event", () => {
    const s = intendUp(atEnd(), end());
    expect(s.following).toBe(false);
    expect(resized(s, m(1500, 2300), true).to).toBeNull();
  });

  it("keeps detached during smooth-scroll's initial frames and resize ticks within AT_END of the bottom", () => {
    // Upward wheel detaches first; a layout/resize tick before smooth scroll moves must stay detached.
    const detached = intendUp(atEnd(), end());
    const tick0 = resized(detached, m(1500, 2000), false);
    expect(tick0.next.following).toBe(false);
    expect(tick0.to).toBeNull();
    // Small +2px growth while still within AT_END also stays detached.
    const tick1 = resized(tick0.next, m(1500, 2002), true);
    expect(tick1.next.following).toBe(false);
    expect(tick1.to).toBeNull();
    // Smooth scrolling eases out 2px on frame 1 (still within AT_END = 4px).
    const frame1 = scrolled(tick1.next, m(1498, 2002));
    expect(frame1.following).toBe(false);
    const frame2 = scrolled(frame1, m(1496, 2002));
    expect(frame2.following).toBe(false);
    // Streaming output arriving mid-animation must not snap back to the bottom.
    expect(resized(frame2, m(1496, 2300), true).to).toBeNull();
  });

  it("an intent to go up changes nothing when there is nothing above", () => {
    const s = start();
    expect(intendUp(s, m(0, 400)).following).toBe(true);
  });

  it("follows again back at the end, or moving down close to it", () => {
    const away: Follow = { ...atEnd(), following: false, top: 1000 };
    expect(scrolled(away, m(1500)).following).toBe(true);
    expect(scrolled(away, m(1500 - NEAR + 1)).following).toBe(true);
    expect(scrolled(away, m(1500 - NEAR - 20)).following).toBe(false);
    // Moving up near the end doesn't.
    expect(scrolled({ ...away, top: 1480 }, m(1470)).following).toBe(false);
  });

  it("a clamp after the content shrank keeps following", () => {
    const s = scrolled(atEnd(), m(1400, 1900));
    expect(s.following).toBe(true);
  });

  it("follows again when everything fits", () => {
    const away: Follow = { ...atEnd(), following: false, top: 0 };
    expect(resized(away, m(0, 400), false).next.following).toBe(true);
  });

  it("re-anchors on downward intent when already at or near the end", () => {
    const detachedAtEnd: Follow = { ...atEnd(), following: false, unseen: true };
    const reanchored = intendDown(detachedAtEnd, end());
    expect(reanchored.following).toBe(true);
    expect(reanchored.unseen).toBe(false);
    // Near the end also re-anchors; far away or while held does not.
    expect(intendDown(detachedAtEnd, m(1500 - NEAR)).following).toBe(true);
    expect(intendDown(detachedAtEnd, m(1000)).following).toBe(false);
    expect(intendDown({ ...detachedAtEnd, held: true }, end()).following).toBe(false);
  });
});

describe("holding still", () => {
  const away: Follow = { ...start(), following: false, top: 800 };

  it("keeps what is read where it was when something above it changes", () => {
    // The paragraph was 120px below the view's top; something above grew by 200px.
    const r = keep(away, m(800, 2200), 120, 320);
    expect(r.to).toBe(1000);
    expect(scrolled(r.next, m(1000, 2200)).following).toBe(false);
  });

  it("does nothing when nothing moved, or there is no anchor", () => {
    expect(keep(away, m(800), 120, 120).to).toBeNull();
    expect(keep(away, m(800), null, 120).to).toBeNull();
    expect(keep(away, m(800), 120, null).to).toBeNull();
  });

  it("never compensates while following", () => {
    expect(keep(atEnd(), end(), 120, 320).to).toBeNull();
  });

  it("stays inside the content", () => {
    expect(keep(away, m(800, 1400), 0, 900).to).toBe(900);
    expect(keep({ ...away, top: 50 }, m(50), 300, 100).to).toBe(0);
  });

  it("counts what came in meanwhile", () => {
    const r = resized(away, m(800, 2400), true);
    expect(r.to).toBeNull();
    expect(r.next.unseen).toBe(true);
    expect(showJump(r.next, m(800, 2400))).toBe(true);
  });
});

describe("the scrollbar", () => {
  it("is never fought while held, even at the end", () => {
    let s = hold(atEnd(), true, end());
    expect(resized(s, m(1500, 2400), true).to).toBeNull();
    s = scrolled(s, m(1200, 2400));
    expect(s.following).toBe(false);
    s = scrolled(s, m(1900, 2400));
    expect(resized(s, m(1900, 2600), true).to).toBeNull();
    // Let go at the end: following.
    expect(hold(s, false, m(1900, 2400)).following).toBe(true);
    expect(hold(s, false, m(1000, 2400)).following).toBe(false);
  });
});

describe("jump to latest", () => {
  it("goes to the end and follows", () => {
    const j = jump({ ...start(), following: false, unseen: true, top: 10 }, m(10, 3000));
    expect(j.to).toBe(2500);
    expect(j.next.following).toBe(true);
    expect(j.next.unseen).toBe(false);
    expect(scrolled(j.next, m(2500, 3000)).following).toBe(true);
  });

  it("shows only away from the end", () => {
    const s: Follow = { ...start(), following: false, unseen: true };
    expect(showJump(s, m(1500 - AT_END))).toBe(false);
    expect(showJump(s, m(1000))).toBe(true);
    // Nothing new and barely above the end: not yet.
    expect(showJump({ ...s, unseen: false }, m(1440))).toBe(false);
    // Scrolled noticeably above the end even while idle: shown.
    expect(showJump({ ...s, unseen: false }, m(1300))).toBe(true);
    expect(showJump({ ...s, unseen: false }, m(500))).toBe(true);
    expect(showJump(atEnd(), m(500))).toBe(false);
  });
});
