// Shortcuts of the Code page, written the way the user's computer writes them.
import { isMac } from "../../lib/tauri";

const MAC: Record<string, string> = { Mod: "⌘", Ctrl: "⌃", Alt: "⌥", Shift: "⇧", Enter: "↩", Escape: "esc", Delete: "⌫" };
const PC: Record<string, string> = { Mod: "Ctrl", Escape: "Esc", Delete: "Del" };

/** `keys("Mod+Shift+F")`: ⇧⌘F or Ctrl+Shift+F. */
export function keys(combo: string): string {
  const parts = combo.split("+");
  if (!isMac()) return parts.map((p) => PC[p] ?? p).join("+");
  const order = ["Ctrl", "Alt", "Shift", "Mod"];
  return [...parts.slice(0, -1).sort((a, b) => order.indexOf(a) - order.indexOf(b)), parts[parts.length - 1]].map((p) => MAC[p] ?? p).join("");
}

export const mod = (e: { metaKey: boolean; ctrlKey: boolean }) => (isMac() ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey);
