// Pure parts of the screen panel (`docs/Computer_Use.md`): what the chat's line and the panel's
// header say, plus noVNC encoding/quality presets.
import type { DesktopState, DesktopWindow } from "../../bindings";

export type VncQuality = "fast" | "balanced" | "crisp";

export const VNC_QUALITY_PRESETS: Record<
  VncQuality,
  { label: string; qualityLevel: number; compressionLevel: number; hint: string }
> = {
  fast: {
    label: "Fast",
    qualityLevel: 3,
    compressionLevel: 4,
    hint: "Lowest latency and bandwidth (best over WAN or mobile)",
  },
  balanced: {
    label: "Balanced",
    qualityLevel: 6,
    compressionLevel: 2,
    hint: "Crisp text with ~40% less bandwidth than lossless",
  },
  crisp: {
    label: "Crisp",
    qualityLevel: 9,
    compressionLevel: 1,
    hint: "Maximum image fidelity and lowest encoder CPU on LAN",
  },
};

const QUALITY_ORDER: VncQuality[] = ["balanced", "crisp", "fast"];

export function nextVncQuality(cur: VncQuality): VncQuality {
  return QUALITY_ORDER[(QUALITY_ORDER.indexOf(cur) + 1) % QUALITY_ORDER.length];
}

/** The window the user most likely cares about: the focused one, else the topmost. */
export function mainWindow(s: DesktopState): DesktopWindow | null {
  return s.windows.find((w) => w.focused) ?? s.windows[s.windows.length - 1] ?? null;
}

export const windowName = (w: DesktopWindow): string => w.title || w.app || "untitled";

/** The chat's line: "Screen: Notes", "Host screen: Notes and 2 more", "Screen: no windows". */
export function screenLine(s: DesktopState): string {
  const prefix = s.mode === "host" ? "Host screen" : "Screen";
  const main = mainWindow(s);
  if (!main) return `${prefix}: no windows`;
  const more = s.windows.length - 1;
  return `${prefix}: ${windowName(main)}${more > 0 ? ` and ${more} more` : ""}`;
}

/** The panel's sub line: size, scale and who has it. */
export function screenFacts(s: DesktopState): string {
  const size = `${s.width}×${s.height}${s.scale > 1 ? ` at ${s.scale}×` : ""}`;
  const n = s.windows.length;
  const control = s.taken_over
    ? s.mode === "host"
      ? ", agent paused"
      : ", you have it, the agent waits"
    : "";
  return `${size}, ${n} window${n === 1 ? "" : "s"}${control}`;
}
