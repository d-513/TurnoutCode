// Pure parts of the browser panel: where a pointer is in the frame, and what a key press sends.
import type { BrowserIn, BrowserState } from "../../bindings";

/** The pointer's place in the frame's own pixels (`BrowserIn` coordinates), `null` outside it. */
export function framePoint(
  rect: { left: number; top: number; width: number; height: number },
  frame: { width: number; height: number },
  clientX: number,
  clientY: number,
): { x: number; y: number } | null {
  if (!rect.width || !rect.height || !frame.width || !frame.height) return null;
  const x = ((clientX - rect.left) / rect.width) * frame.width;
  const y = ((clientY - rect.top) / rect.height) * frame.height;
  if (x < 0 || y < 0 || x > frame.width || y > frame.height) return null;
  return { x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10 };
}

/** CDP modifier bits: 1 Alt, 2 Ctrl, 4 Meta, 8 Shift. */
export function modifierBits(e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }): number {
  return (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
}

export const buttonName = (b: number): string => (b === 0 ? "left" : b === 1 ? "middle" : b === 2 ? "right" : "none");

export function keyMessage(kind: "down" | "up", e: { key: string; code: string; altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }): BrowserIn {
  return { type: "key", kind, key: e.key, code: e.code, modifiers: modifierBits(e) };
}

/** `example.com` for the header line; the whole address when it is not one. */
export function hostOf(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/** What the header line says: the page's title, else its address. */
export const browserLine = (s: BrowserState): string => `${hostOf(s.url)}${s.title ? `, ${s.title}` : ""}`;
