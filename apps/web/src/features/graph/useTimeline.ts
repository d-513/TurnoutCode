// Moving through the timeline: scrolling, dragging, zooming. No drawing here.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { fitZoom, layout, nowColumn, placeAt, placeIn, RULER_H, shifted, xOf, ZOOM_MAX, ZOOM_START, type Model, type Place, type TimelineLayout } from "../../lib/graph";

/** Things that should never start a drag-pan. */
const NO_PAN = "a,button,input,textarea,select,label,form,[role=dialog],[data-no-pan]";
const IDLE_MS = 200;
const SETTLE_MS = 220;
const zoomKey = (project: string) => `turnout.timeline.zoom.${project}`;

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const behavior = (): ScrollBehavior => (reducedMotion() ? "auto" : "smooth");

export interface TimelineView {
  left: number;
  top: number;
  /** 0 = unknown (nothing measured yet): everything counts as visible. */
  width: number;
  height: number;
  /** The zoom it was measured at. */
  zoom: number;
}
export const inView = (l: { left: number; right: number }, v: TimelineView, margin = 240) => !v.width || (l.left < v.left + v.width + margin && l.right > v.left - margin);

function savedZoom(project: string): number {
  try {
    const z = Number(localStorage.getItem(zoomKey(project)));
    return z > 0 ? z : ZOOM_START;
  } catch {
    return ZOOM_START;
  }
}

/** What has to stay where it is on screen while the zoom changes. */
interface Anchor {
  place: Place;
  /** Distance from the left edge of the view, and where that should end up. */
  px: number;
  toPx: number;
  lane: number | null;
  laneY: number;
}

export function useTimeline(
  model: Model,
  o: { project: string; coarse: boolean; onTap: (x: number, y: number, e: { ctrlKey: boolean; metaKey: boolean; target: Element }) => void },
) {
  const scrollerRef = useRef<HTMLDivElement>(null);
  const [measured, setView] = useState<TimelineView>({ left: 0, top: 0, width: 0, height: 0, zoom: 0 });
  const [{ zoom: wanted, held }, setWanted] = useState<{ zoom: number; held: Anchor | null }>(() => ({ zoom: savedZoom(o.project), held: null }));
  const [dragging, setDragging] = useState(false);

  const fit = useMemo(() => (measured.width ? fitZoom(model, measured.width) : 0.05), [model, measured.width]);
  /** The user asked for the whole project: it stays whole when the model grows (commits load, a branch comes). */
  const whole = useRef(false);
  const goal = useRef<{ zoom: number; frame: number; direct: boolean } | null>(null);
  const zoom = whole.current && !goal.current ? fit : Math.max(fit, Math.min(ZOOM_MAX, wanted));
  const still = useMemo(
    () => layout(model, { zoom, minWidth: measured.width, minHeight: measured.height && measured.height - RULER_H - 16, coarse: o.coarse }),
    [model, zoom, measured.width, measured.height, o.coarse],
  );
  const shown = useSettling(still);
  // While zooming, what is drawn has to match where the view will be, not where it was one step ago.
  const view = useMemo(
    () => (held && measured.zoom !== zoom ? { ...measured, left: Math.max(0, Math.min(still.width - measured.width, xOf(still.scale, held.place) - held.px)) } : measured),
    [held, measured, zoom, still],
  );

  const at = useRef({ layout: still, zoom, fit });
  const before = useRef(still);
  const anchor = useRef<Anchor | null>(null);
  const stick = useRef(true); // follow Now until the user scrolls away

  const measure = useCallback((exact = false) => {
    const el = scrollerRef.current;
    if (!el) return;
    stick.current = el.scrollLeft + el.clientWidth >= el.scrollWidth - 24;
    setView((v) => {
      const next = { left: el.scrollLeft, top: el.scrollTop, width: el.clientWidth, height: el.clientHeight, zoom: at.current.zoom };
      const near = exact ? 1 : 48;
      return next.width === v.width && next.height === v.height && next.zoom === v.zoom && Math.abs(next.left - v.left) < near && Math.abs(next.top - v.top) < near ? v : next;
    });
  }, []);

  /** Put what is anchored back where it belongs. */
  const hold = useCallback(() => {
    const el = scrollerRef.current;
    const a = anchor.current;
    if (!el || !a) return;
    const l = at.current.layout;
    el.scrollLeft = xOf(l.scale, a.place) - a.px;
    if (a.lane !== null) el.scrollTop = l.lanes[a.lane].railY - a.laneY;
  }, []);

  // A zoom keeps its anchor in place. New data keeps the same moment in the middle of the view, or stays at Now.
  useLayoutEffect(() => {
    const el = scrollerRef.current;
    const was = before.current;
    before.current = still;
    at.current = { layout: still, zoom, fit };
    if (!el) return;
    const a = anchor.current;
    // News in the middle of a zoom: the same moment, among the new ones.
    if (a && goal.current && was.model !== still.model) a.place = placeIn(was, still, a.place);
    if (a && was !== still && (goal.current || (was.model === still.model && was.zoom !== still.zoom))) hold();
    else if (stick.current) el.scrollLeft = el.scrollWidth;
    else if (was !== still) {
      const half = el.clientWidth / 2;
      el.scrollLeft = xOf(still.scale, placeIn(was, still, placeAt(was.scale, el.scrollLeft + half))) - half;
    }
    measure(true);
  }, [still, zoom, fit, measure, hold]);

  useEffect(() => {
    const t = setTimeout(() => {
      try {
        if (wanted === ZOOM_START) localStorage.removeItem(zoomKey(o.project));
        else localStorage.setItem(zoomKey(o.project), String(Math.round(wanted * 100) / 100));
      } catch {
        /* storage unavailable */
      }
    }, 300);
    return () => clearTimeout(t);
  }, [wanted, o.project]);

  // --- zoom ---------------------------------------------------------------------------------
  const anchorAt = useCallback((px: number, py: number | null, toPx = px) => {
    const el = scrollerRef.current;
    if (!el) return;
    const l = at.current.layout;
    const x = el.scrollLeft + px;
    let lane: number | null = null;
    if (py !== null) {
      const y = el.scrollTop + py;
      for (const c of l.lanes) {
        if (c.spanStart > x || c.spanEnd + 1 < Math.min(x, l.nowX)) continue;
        if (lane === null || Math.abs(c.railY - y) < Math.abs(l.lanes[lane].railY - y)) lane = c.index;
      }
    }
    anchor.current = { place: placeAt(l.scale, x), px, toPx, lane, laneY: lane === null ? 0 : l.lanes[lane].railY - el.scrollTop };
  }, []);

  const run = useCallback((z: number, direct: boolean) => {
    const clamp = (v: number) => Math.max(at.current.fit, Math.min(ZOOM_MAX, v));
    whole.current = clamp(z) <= at.current.fit;
    const g = goal.current;
    if (g) {
      g.zoom = clamp(z);
      g.direct = direct;
      return;
    }
    if (reducedMotion()) direct = true;
    const step = () => {
      const g = goal.current!;
      const cur = at.current.zoom;
      const away = Math.log(g.zoom / cur);
      const a = anchor.current;
      const done = g.direct || (Math.abs(away) < 0.004 && (!a || Math.abs(a.toPx - a.px) < 1));
      if (a) a.px = done ? a.toPx : a.px + (a.toPx - a.px) * 0.28;
      const next = done ? g.zoom : cur * Math.exp(away * 0.28);
      if (done) goal.current = null;
      else g.frame = requestAnimationFrame(step);
      if (next === cur) hold();
      else setWanted({ zoom: next, held: a && { ...a } });
    };
    goal.current = { zoom: clamp(z), direct, frame: 0 };
    goal.current.frame = requestAnimationFrame(step);
  }, [hold]);
  useEffect(() => () => void (goal.current && cancelAnimationFrame(goal.current.frame)), []);

  /** Zoom with Now where it belongs, at the right. */
  const toRightEdge = useCallback(
    (z: number) => {
      const el = scrollerRef.current;
      if (!el) return;
      const l = at.current.layout;
      stick.current = true;
      const to = Math.max(at.current.fit, Math.min(ZOOM_MAX, z));
      if (at.current.zoom === to) return el.scrollTo?.({ left: el.scrollWidth, behavior: behavior() });
      anchorAt(l.nowX - el.scrollLeft, null, el.clientWidth - nowColumn(to, el.clientWidth));
      run(to, false);
    },
    [anchorAt, run],
  );
  /** Zoom by a factor around a point of the view; without one Now stays at the right, or the middle of the view in place. */
  const zoomBy = useCallback(
    (factor: number, px?: number, py?: number | null, direct = false) => {
      const el = scrollerRef.current;
      if (!el) return;
      const next = (goal.current?.zoom ?? at.current.zoom) * factor;
      if (px === undefined && stick.current) return toRightEdge(next);
      anchorAt(px ?? el.clientWidth / 2, py ?? null);
      run(next, direct);
    },
    [anchorAt, run, toRightEdge],
  );
  /** Put a stretch of the canvas into the middle of the view, as large as it can be. */
  const zoomTo = useCallback(
    (from: number, to: number) => {
      const el = scrollerRef.current;
      if (!el) return;
      const { scale } = at.current.layout;
      const [a, b] = [placeAt(scale, from), placeAt(scale, to)];
      let [lo, hi] = [Math.log(at.current.fit), Math.log(ZOOM_MAX)];
      for (let i = 0; i < 14; i++) {
        const mid = (lo + hi) / 2;
        const s = layout(model, { zoom: Math.exp(mid) }).scale;
        if (xOf(s, b) - xOf(s, a) < el.clientWidth * 0.72) lo = mid;
        else hi = mid;
      }
      anchorAt(from - el.scrollLeft, null, el.clientWidth * 0.14);
      run(Math.exp(lo), false);
    },
    [anchorAt, run, model],
  );
  const zoomStart = useCallback(() => toRightEdge(ZOOM_START), [toRightEdge]);
  const zoomAll = useCallback(() => toRightEdge(at.current.fit), [toRightEdge]);

  // --- wheel, pinch, size ---------------------------------------------------------------------
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onScroll = () => {
      measure();
      clearTimeout(timer);
      timer = setTimeout(() => measure(true), IDLE_MS);
    };
    const local = (e: { clientX: number; clientY: number }) => {
      const r = el.getBoundingClientRect();
      return [e.clientX - r.left, e.clientY - r.top - RULER_H] as const;
    };
    let held: { px: number; py: number; until: number } | null = null;
    /** One gesture keeps the anchor it started with, so rounding never adds up. */
    const gesture = (px: number, py: number, factor: number, direct: boolean) => {
      const t = performance.now();
      const same = held && t < held.until && Math.hypot(px - held.px, py - held.py) < 2 && anchor.current;
      if (!same) anchorAt(px, py);
      held = { px: same ? held!.px : px, py: same ? held!.py : py, until: t + 300 };
      run((goal.current?.zoom ?? at.current.zoom) * factor, direct);
    };
    let panGoal: { left: number; frame: number } | null = null;
    const stopPan = () => {
      if (!panGoal) return;
      cancelAnimationFrame(panGoal.frame);
      panGoal = null;
    };
    const panBy = (dx: number) => {
      const max = Math.max(0, el.scrollWidth - el.clientWidth);
      // Trackpads emit fine per-frame deltas (already smooth); discrete mouse wheels send large steps.
      if (reducedMotion() || Math.abs(dx) < 25) {
        stopPan();
        el.scrollLeft = Math.max(0, Math.min(max, el.scrollLeft + dx));
        return;
      }
      const next = Math.max(0, Math.min(max, (panGoal?.left ?? el.scrollLeft) + dx));
      if (panGoal) {
        panGoal.left = next;
        return;
      }
      const step = () => {
        const g = panGoal;
        if (!g) return;
        const rem = g.left - el.scrollLeft;
        if (Math.abs(rem) < 0.75) {
          el.scrollLeft = g.left;
          panGoal = null;
          return;
        }
        const before = el.scrollLeft;
        el.scrollLeft = before + rem * 0.28;
        if (Math.abs(el.scrollLeft - before) < 0.1) {
          panGoal = null;
          return;
        }
        g.frame = requestAnimationFrame(step);
      };
      panGoal = { left: next, frame: requestAnimationFrame(step) };
    };
    const onWheel = (e: WheelEvent) => {
      if ((e.target as Element | null)?.closest?.("[data-composer],[role=dialog]")) return;
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientWidth : 1;
      if (e.ctrlKey || e.metaKey) {
        stopPan();
        e.preventDefault();
        // A trackpad pinch comes in many small steps, a mouse wheel in few big ones.
        const dy = Math.max(-50, Math.min(50, e.deltaY * unit));
        gesture(...local(e), Math.exp(-dy * 0.0085), Math.abs(dy) < 25);
        return;
      }
      if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
        stopPan();
        return; // native horizontal swipe
      }
      // Up and down move through the branches when they don't all fit; otherwise through time.
      if (!e.shiftKey && el.scrollHeight > el.clientHeight + 1) {
        stopPan();
        return;
      }
      panBy(e.deltaY * unit);
      e.preventDefault();
    };
    // Two fingers: the moment between them stays between them, also while they move along.
    let pinch: { apart: number; zoom: number } | null = null;
    const middle = (t: TouchList) => local({ clientX: (t[0].clientX + t[1].clientX) / 2, clientY: (t[0].clientY + t[1].clientY) / 2 });
    const apart = (t: TouchList) => Math.max(20, Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY));
    const onTouchStart = (e: TouchEvent) => {
      stopPan();
      if (e.touches.length !== 2) return;
      e.preventDefault();
      anchorAt(...middle(e.touches));
      pinch = { apart: apart(e.touches), zoom: at.current.zoom };
    };
    const onTouchMove = (e: TouchEvent) => {
      if (!pinch || e.touches.length !== 2) return;
      e.preventDefault();
      if (anchor.current) anchor.current.px = anchor.current.toPx = middle(e.touches)[0];
      run((pinch.zoom * apart(e.touches)) / pinch.apart, true);
    };
    const onTouchEnd = (e: TouchEvent) => {
      if (e.touches.length < 2) pinch = null;
    };
    // Safari and the macOS window report a trackpad pinch this way.
    let base = 1;
    const onGesture = (e: Event) => {
      stopPan();
      const g = e as Event & { scale: number; clientX: number; clientY: number };
      e.preventDefault();
      if (pinch) return;
      if (e.type === "gesturestart") base = 1;
      else gesture(...local(g), g.scale / base, true);
      base = g.scale;
    };
    const ro =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(() => {
            if (stick.current) el.scrollLeft = el.scrollWidth;
            measure(true);
          });
    ro?.observe(el);
    const active = { passive: false };
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onWheel, active);
    el.addEventListener("pointerdown", stopPan, { passive: true });
    el.addEventListener("touchstart", onTouchStart, active);
    el.addEventListener("touchmove", onTouchMove, active);
    el.addEventListener("touchend", onTouchEnd);
    el.addEventListener("touchcancel", onTouchEnd);
    el.addEventListener("gesturestart", onGesture, active);
    el.addEventListener("gesturechange", onGesture, active);
    return () => {
      stopPan();
      clearTimeout(timer);
      ro?.disconnect();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("pointerdown", stopPan);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("touchend", onTouchEnd);
      el.removeEventListener("touchcancel", onTouchEnd);
      el.removeEventListener("gesturestart", onGesture);
      el.removeEventListener("gesturechange", onGesture);
    };
  }, [measure, anchorAt, run]);

  // --- moving ---------------------------------------------------------------------------------
  const scrollToX = useCallback((x: number, share = 0.5) => {
    const el = scrollerRef.current;
    el?.scrollTo?.({ left: Math.max(0, x - el.clientWidth * share), behavior: behavior() });
  }, []);
  const toNow = useCallback(() => {
    const el = scrollerRef.current;
    el?.scrollTo?.({ left: el.scrollWidth, behavior: behavior() });
  }, []);
  /** Scroll as little as possible so that this part of the canvas can be seen. */
  const reveal = useCallback((box: { left: number; right: number; top: number; bottom: number }) => {
    const el = scrollerRef.current;
    if (!el?.clientWidth) return;
    const width = el.clientWidth;
    let left = el.scrollLeft;
    if (box.left < left + 24 || box.right > left + width - 24) left = box.right - box.left > width - 48 ? box.right - width + 24 : box.left < left + 24 ? box.left - width * 0.25 : box.right - width * 0.75;
    let top = el.scrollTop;
    if (box.top - 8 < top) top = box.top - 8;
    else if (box.bottom + RULER_H + 8 - el.clientHeight > top) top = box.bottom + RULER_H + 8 - el.clientHeight;
    if (Math.abs(left - el.scrollLeft) > 1 || Math.abs(top - el.scrollTop) > 1) el.scrollTo?.({ left: Math.max(0, left), top: Math.max(0, top), behavior: behavior() });
  }, []);

  const drag = useRef<{ x: number; y: number; left: number; top: number; id: number; moved: boolean; target: Element } | null>(null);
  /** Canvas coordinates of a pointer. */
  const toCanvas = useCallback((e: { clientX: number; clientY: number }): [number, number] => {
    const el = scrollerRef.current!;
    const r = el.getBoundingClientRect();
    return [e.clientX - r.left + el.scrollLeft, e.clientY - r.top + el.scrollTop - RULER_H];
  }, []);
  const tap = useRef(o.onTap);
  useEffect(() => {
    tap.current = o.onTap;
  });
  const end = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    drag.current = null;
    setDragging(false);
    e.currentTarget.releasePointerCapture?.(e.pointerId);
    if (!d.moved && e.type === "pointerup") tap.current(...toCanvas(e), { ctrlKey: e.ctrlKey, metaKey: e.metaKey, target: d.target });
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
    onClick: (e: { target: EventTarget; clientX: number; clientY: number; nativeEvent: Event }) => {
      const t = e.target as Element;
      if ((e.nativeEvent as unknown as { pointerType?: string }).pointerType === "touch" && !t.closest(NO_PAN)) tap.current(...toCanvas(e), { ctrlKey: false, metaKey: false, target: t });
    },
  };

  const atNow = !view.width || view.left + view.width >= still.width - 48;
  return { scrollerRef, view, layout: shown, dragging, atNow, fit, zoomBy, zoomTo, zoomStart, zoomAll, toNow, scrollToX, reveal, toCanvas, panHandlers };
}

/** When branches come or go (never while zooming), rows glide to their new place instead of jumping. */
function useSettling(target: TimelineLayout): TimelineLayout {
  const [by, setBy] = useState<{ of: TimelineLayout; offsets: number[] } | null>(null);
  const last = useRef<{ layout: TimelineLayout; offsets: number[] | null }>({ layout: target, offsets: null });

  useLayoutEffect(() => {
    const { layout: was, offsets: wasBy } = last.current;
    last.current = { layout: target, offsets: null };
    if (was === target || was.zoom !== target.zoom || was.model === target.model || reducedMotion()) return setBy(null);
    const from = target.lanes.map((l) => {
      const i = was.model.byBranch.get(l.lane.branch);
      return i === undefined ? 0 : was.lanes[i].top + (wasBy?.[i] ?? 0) - l.top;
    });
    if (from.every((d) => Math.abs(d) < 1)) return setBy(null);
    let frame = 0;
    const t0 = performance.now();
    const step = (t: number) => {
      const p = Math.min(1, Math.max(0, (t - t0) / SETTLE_MS));
      const offsets = p < 1 ? from.map((d) => d * (1 - p) ** 3) : null;
      last.current = { layout: target, offsets };
      setBy(offsets && { of: target, offsets });
      if (p < 1) frame = requestAnimationFrame(step);
    };
    step(t0);
    return () => cancelAnimationFrame(frame);
  }, [target]);

  return useMemo(() => (by?.of === target ? shifted(target, by.offsets) : target), [target, by]);
}
