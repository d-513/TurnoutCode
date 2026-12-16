// The message bar on the timeline floats next to the "+" it was opened from: above the branch where there is
// room, below it otherwise, never outside the view. It takes no room on the canvas, so nothing moves when it
// opens; it follows the "+" while the timeline scrolls. Esc closes it; what was typed stays (drafts.ts).
import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { RULER_H } from "../../lib/graph";

export const FLOAT_W = 600;
const EDGE = 8;
/** Between the "+" and the bar. */
const GAP = 16;

export interface Floating {
  left: number;
  top: number;
  width: number;
  /** Above the point it belongs to. */
  above: boolean;
}

/**
 * Where a bar of `size` goes for a point `at` (in the view's coordinates): its right end a little past the
 * point, above it if it fits there or there is more room above than below, kept inside `area`.
 */
export function placeFloating(at: { x: number; y: number }, size: { w: number; h: number }, area: { width: number; height: number; top: number }): Floating {
  const width = Math.max(0, Math.min(size.w, area.width - 2 * EDGE));
  const left = Math.max(EDGE, Math.min(at.x + 24 - width, area.width - width - EDGE));
  const y = Math.max(area.top, Math.min(at.y, area.height));
  const roomAbove = y - GAP - area.top - EDGE;
  const roomBelow = area.height - y - GAP - EDGE;
  const above = size.h <= roomAbove || roomAbove >= roomBelow;
  const top = above ? Math.max(area.top + EDGE, y - GAP - size.h) : Math.max(area.top + EDGE, Math.min(y + GAP, area.height - size.h - EDGE));
  return { left, top, width, above };
}

/** `at`: the point on the canvas (inside `scroller`, below its ruler). */
export function FloatingComposer({ scroller, at, onClose, children }: { scroller: RefObject<HTMLDivElement | null>; at: { x: number; y: number }; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<Floating | null>(null);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    let frame = 0;
    const update = () => {
      cancelAnimationFrame(frame);
      frame = 0;
      const h = ref.current?.offsetHeight ?? 0;
      const next = placeFloating({ x: at.x - el.scrollLeft, y: at.y + RULER_H - el.scrollTop }, { w: FLOAT_W, h }, { width: el.clientWidth, height: el.clientHeight, top: RULER_H });
      setPlace((p) => (p && p.left === next.left && p.top === next.top && p.width === next.width ? p : next));
    };
    const soon = () => {
      if (!frame) frame = requestAnimationFrame(update);
    };
    update();
    el.addEventListener("scroll", soon, { passive: true });
    window.addEventListener("resize", soon);
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(soon);
    if (ref.current) ro?.observe(ref.current);
    return () => {
      cancelAnimationFrame(frame);
      el.removeEventListener("scroll", soon);
      window.removeEventListener("resize", soon);
      ro?.disconnect();
    };
  }, [scroller, at.x, at.y]);

  return (
    <div
      ref={ref}
      data-no-pan
      data-testid="floating-composer"
      onKeyDown={(e) => {
        if (e.key !== "Escape" || e.defaultPrevented) return;
        e.preventDefault();
        onClose();
      }}
      className={place ? "absolute z-40 animate-fade-in" : "absolute z-40 opacity-0"}
      // Unplaced: transparent, not hidden, so the prompt can take the focus at once.
      style={place ? { left: place.left, top: place.top, width: place.width } : { left: 0, top: 0, width: FLOAT_W }}
    >
      {children}
    </div>
  );
}
