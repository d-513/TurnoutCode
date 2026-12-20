// Pure parts of the screen panel (`docs/Computer_Use.md`): what the chat's line and the panel's header say.
import type { DesktopState, DesktopWindow } from "../../bindings";

/** The window the user most likely cares about: the focused one, else the topmost. */
export function mainWindow(s: DesktopState): DesktopWindow | null {
  return s.windows.find((w) => w.focused) ?? s.windows[s.windows.length - 1] ?? null;
}

export const windowName = (w: DesktopWindow): string => w.title || w.app || "untitled";

/** The chat's line: "Screen: Notes", "Screen: Notes and 2 more", "Screen: no windows". */
export function screenLine(s: DesktopState): string {
  const main = mainWindow(s);
  if (!main) return "Screen: no windows";
  const more = s.windows.length - 1;
  return `Screen: ${windowName(main)}${more > 0 ? ` and ${more} more` : ""}`;
}

/** The panel's sub line: size, scale and who has it. */
export function screenFacts(s: DesktopState): string {
  const size = `${s.width}×${s.height}${s.scale > 1 ? ` at ${s.scale}×` : ""}`;
  const n = s.windows.length;
  return `${size} · ${n} window${n === 1 ? "" : "s"}${s.taken_over ? " · you have it, the agent waits" : ""}`;
}
