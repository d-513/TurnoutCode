// How a remote picture (the agent's screen, its browser) sits in the room it has: whole and in proportion ("fit"),
// never larger than it is, or at its own size with scrolling ("actual").
import { useEffect, useState } from "react";

export type Zoom = "fit" | "actual";

/** The size to draw a `frame` at inside `box`. */
export function fitSize(box: { width: number; height: number }, frame: { width: number; height: number }, zoom: Zoom): { width: number; height: number; scale: number } {
  if (zoom === "actual" || !frame.width || !frame.height || box.width <= 0 || box.height <= 0) return { width: frame.width, height: frame.height, scale: 1 };
  const scale = Math.min(1, box.width / frame.width, box.height / frame.height);
  return { width: Math.floor(frame.width * scale), height: Math.floor(frame.height * scale), scale };
}

/** How it is shown now: "Fit, 64%", or "Actual size". */
export const zoomWords = (zoom: Zoom, scale: number) => (zoom === "actual" ? "Actual size" : `Fit, ${Math.round(scale * 100)}%`);

/** The content box of an element, followed as it changes (rAF-throttled to avoid resize thrash). */
export function useBox(el: HTMLElement | null): { width: number; height: number } {
  const [box, setBox] = useState({ width: 0, height: 0 });
  useEffect(() => {
    if (!el) return;
    let frame = 0;
    const read = () => {
      frame = 0;
      setBox((b) => (b.width === el.clientWidth && b.height === el.clientHeight ? b : { width: el.clientWidth, height: el.clientHeight }));
    };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (frame) return;
      frame = typeof requestAnimationFrame === "function" ? requestAnimationFrame(read) : (read(), 0);
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      if (frame && typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame);
    };
  }, [el]);
  return box;
}

const KEY = (kind: string) => `turnout.zoom.${kind}`;

/** Fit or actual size, kept per kind of picture. */
export function useZoom(kind: "screen" | "browser"): [Zoom, () => void] {
  const [zoom, setZoom] = useState<Zoom>(() => {
    try {
      return localStorage.getItem(KEY(kind)) === "actual" ? "actual" : "fit";
    } catch {
      return "fit";
    }
  });
  const toggle = () =>
    setZoom((z) => {
      const next = z === "fit" ? "actual" : "fit";
      try {
        localStorage.setItem(KEY(kind), next);
      } catch {
        /* not kept */
      }
      return next;
    });
  return [zoom, toggle];
}
