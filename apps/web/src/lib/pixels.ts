// Lines on the screen's own pixels. A CSS pixel is 1.25 or 1.5 of them on many screens (and in the desktop
// app, whose page zoom counts in), so a 1px line at a whole CSS coordinate covers parts of two and is grey and
// blurred. Borders and outlines are snapped by the browser; what SVG draws, and positions computed here, are not.
import { useSyncExternalStore } from "react";

/** Screen pixels per CSS pixel. */
export const pixelRatio = () => (typeof window === "undefined" ? 1 : window.devicePixelRatio || 1);

function subscribe(changed: () => void): () => void {
  // A monitor with another scale changes the resolution; a page zoom (also the desktop app's) resizes.
  let query = matchMedia(`(resolution: ${pixelRatio()}dppx)`);
  const moved = () => {
    query.removeEventListener("change", moved);
    query = matchMedia(`(resolution: ${pixelRatio()}dppx)`);
    query.addEventListener("change", moved);
    changed();
  };
  query.addEventListener("change", moved);
  window.addEventListener("resize", changed);
  return () => {
    query.removeEventListener("change", moved);
    window.removeEventListener("resize", changed);
  };
}

export const usePixelRatio = () => useSyncExternalStore(subscribe, pixelRatio, () => 1);

/** Whole screen pixels in a line `width` CSS pixels wide; like the browser's borders: rounded down, at least one. */
const pixels = (width: number, r: number) => Math.max(1, Math.floor(width * r + 1e-6));

/** A position on the screen's pixel grid: where an edge should be. */
export const snap = (v: number, r: number) => Math.round(v * r) / r;

/** A stroke width of whole screen pixels. */
export const strokeWidth = (width: number, r: number) => pixels(width, r) / r;

/** The middle of a line `width` wide near `v`, so that both its edges fall between screen pixels. */
export function lineAt(v: number, width: number, r: number): number {
  const p = v * r;
  return (pixels(width, r) % 2 ? Math.floor(p) + 0.5 : Math.round(p)) / r;
}
