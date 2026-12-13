// Scrolling, panning and the animated row heights of the timeline. No drawing here.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { laneLevels, railOffset, trackHeights, type GraphLayout, type Level, type View } from "../../lib/graphLayout";

/** Things that should never start a drag-pan. */
const NO_PAN = "a,button,input,textarea,select,label,form,[role=dialog],[data-no-pan]";
/** Rows shrink only when scrolling has paused, so nothing slides away under the pointer. */
const IDLE_MS = 260;
const EASE_MS = 280;

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const behavior = (): ScrollBehavior => (reducedMotion() ? "auto" : "smooth");

export function useTimelineScroll(layout: GraphLayout, onTap: (target: Element) => void) {
  const scrollerRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<View & { height: number }>({ left: 0, width: 0, height: 0 });
  const [scrolling, setScrolling] = useState(false);
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ x: number; y: number; left: number; top: number; id: number; moved: boolean; target: Element } | null>(null);
  const stick = useRef(true); // follow Now until the user scrolls away
  const drawn = useRef(layout);

  const measure = useCallback((exact = false) => {
    const el = scrollerRef.current;
    if (!el) return;
    stick.current = el.scrollLeft + el.clientWidth >= el.scrollWidth - 24;
    setView((v) => {
      const next = { left: el.scrollLeft, width: el.clientWidth, height: el.clientHeight };
      if (next.width === v.width && next.height === v.height && Math.abs(next.left - v.left) < (exact ? 1 : 32)) return v;
      return next;
    });
  }, []);

  // A new layout keeps the same moment in the middle of the view, or stays at Now.
  useLayoutEffect(() => {
    const el = scrollerRef.current;
    const before = drawn.current;
    drawn.current = layout;
    if (!el) return;
    if (stick.current) el.scrollLeft = el.scrollWidth;
    else if (before !== layout) {
      const half = el.clientWidth / 2;
      el.scrollLeft = layout.scale.at(before.scale.timeAt(el.scrollLeft + half)) - half;
    }
    measure(true);
  }, [layout, measure]);

  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let left = el.scrollLeft;
    const onScroll = () => {
      if (el.scrollLeft === left) return; // vertical
      left = el.scrollLeft;
      setScrolling(true);
      measure();
      clearTimeout(timer);
      timer = setTimeout(() => {
        measure(true);
        setScrolling(false);
      }, IDLE_MS);
    };
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; // pinch-zoom / native horizontal swipe
      if ((e.target as Element | null)?.closest?.("[data-composer],[role=dialog]")) return;
      // Up and down move through the branches when they don't all fit; otherwise through time.
      if (!e.shiftKey && el.scrollHeight > el.clientHeight + 1) return;
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientWidth : 1;
      el.scrollLeft += e.deltaY * unit;
      e.preventDefault();
    };
    const ro =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(() => {
            if (stick.current) el.scrollLeft = el.scrollWidth;
            measure(true);
          });
    ro?.observe(el);
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      clearTimeout(timer);
      ro?.disconnect();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onWheel);
    };
  }, [measure]);

  const scrollToX = useCallback((x: number, at = 0.5) => {
    const el = scrollerRef.current;
    el?.scrollTo?.({ left: Math.max(0, x - el.clientWidth * at), behavior: behavior() });
  }, []);
  const toNow = useCallback(() => {
    const el = scrollerRef.current;
    el?.scrollTo?.({ left: el.scrollWidth, behavior: behavior() });
  }, []);

  const end = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    drag.current = null;
    setDragging(false);
    e.currentTarget.releasePointerCapture?.(e.pointerId);
    if (!d.moved && e.type === "pointerup") onTap(d.target);
  };
  const panHandlers = {
    onPointerDown: (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.pointerType !== "mouse" || e.button !== 0) return; // touch and pen scroll natively
      if ((e.target as Element).closest(NO_PAN)) return;
      const el = e.currentTarget;
      drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop, id: e.pointerId, moved: false, target: e.target as Element };
      el.setPointerCapture?.(e.pointerId);
    },
    onPointerMove: (e: ReactPointerEvent<HTMLDivElement>) => {
      const d = drag.current;
      if (!d || d.id !== e.pointerId) return;
      if (!d.moved && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 4) return;
      if (!d.moved) setDragging(true);
      d.moved = true;
      e.currentTarget.scrollLeft = d.left - (e.clientX - d.x);
      e.currentTarget.scrollTop = d.top - (e.clientY - d.y);
    },
    onPointerUp: end,
    onPointerCancel: end,
    /** Touch has no pan of ours, so its taps arrive as clicks. */
    onClick: (e: { target: EventTarget; nativeEvent: Event }) => {
      const t = e.target as Element;
      if ((e.nativeEvent as unknown as { pointerType?: string }).pointerType === "touch" && !t.closest(NO_PAN)) onTap(t);
    },
    onKeyDown: (e: { key: string; target: EventTarget; currentTarget: HTMLDivElement; preventDefault: () => void }) => {
      if (e.target !== e.currentTarget) return;
      const el = e.currentTarget;
      const step = { ArrowLeft: -120, ArrowRight: 120, PageUp: -el.clientWidth * 0.8, PageDown: el.clientWidth * 0.8, Home: -Infinity, End: Infinity }[e.key];
      if (step === undefined) return;
      e.preventDefault();
      if (step === Infinity) toNow();
      else el.scrollTo?.({ left: step === -Infinity ? 0 : el.scrollLeft + step, behavior: behavior() });
    },
  };

  const atNow = !view.width || view.left + view.width >= layout.width - 48;
  return { scrollerRef, view, scrolling, dragging, atNow, toNow, scrollToX, panHandlers };
}

/**
 * How much of each branch is readable, and how tall each track is, for the visible stretch of time.
 * While scrolling, branches only open up; they shrink again once it stops.
 */
export function useRows(layout: GraphLayout, view: View, scrolling: boolean, emphasised: ReadonlySet<string>) {
  const held = useRef<{ levels: Map<string, Level>; heights: number[] }>({ levels: new Map(), heights: [] });
  return useMemo(() => {
    let levels = laneLevels(layout, view, emphasised);
    if (scrolling) levels = levels.map((v, i) => (held.current.levels.get(layout.lanes[i].lane.branch) === "full" ? "full" : v));
    let heights = trackHeights(layout, levels, view);
    if (scrolling) heights = heights.map((h, t) => Math.max(h, held.current.heights[t] ?? 0));
    held.current = { levels: new Map(levels.map((v, i) => [layout.lanes[i].lane.branch, v])), heights };
    return { levels, heights };
  }, [layout, view, scrolling, emphasised]);
}

/** Row heights on their way to `target`, and the resulting rail positions. */
export function useTrackOffsets(target: number[], top: number, scrollerRef: { current: HTMLDivElement | null }, pointerY: { current: number | null }) {
  const [heights, setHeights] = useState(target);
  const now = useRef(target);
  const key = target.join();
  /** Row that must not move on screen while others change size around it. */
  const anchor = useRef<{ track: number; offset: number } | null>(null);

  useLayoutEffect(() => {
    const from = now.current;
    const n = Math.max(from.length, target.length);
    if (from.join() === key) return;
    const el = scrollerRef.current;
    if (el && el.scrollTop > 0) {
      const at = el.scrollTop + (pointerY.current ?? el.clientHeight / 2);
      let y = top;
      let track = 0;
      for (let t = 0; t < from.length && y + from[t] < at; t++) {
        y += from[t];
        track = t + 1;
      }
      anchor.current = { track, offset: y - el.scrollTop };
    } else anchor.current = null;
    if (!el?.clientWidth || reducedMotion()) {
      now.current = target;
      setHeights(target);
      return;
    }
    let frame = 0;
    const t0 = performance.now();
    const step = (t: number) => {
      const p = Math.min(1, Math.max(0, (t - t0) / EASE_MS));
      const k = 1 - (1 - p) ** 4;
      const next = p === 1 ? target : Array.from({ length: n }, (_, i) => (from[i] ?? 0) + ((target[i] ?? 0) - (from[i] ?? 0)) * k);
      now.current = next;
      setHeights(next);
      if (p < 1) frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [key]);

  const rows = useMemo(() => {
    let y = top;
    const tops: number[] = [];
    const rails: number[] = [];
    for (const h of heights) {
      tops.push(y);
      rails.push(y + railOffset(h));
      y += h;
    }
    return { heights, tops, rails, bottom: y };
  }, [heights, top]);

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    const a = anchor.current;
    if (el && a && rows.tops[a.track] !== undefined) el.scrollTop = rows.tops[a.track] - a.offset;
  }, [rows]);
  return rows;
}
