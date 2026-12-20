import { describe, expect, it } from "vitest";
import type { DesktopState } from "../../bindings";
import { mainWindow, screenFacts, screenLine } from "./desktopView";

const base: DesktopState = { width: 1280, height: 800, scale: 1, windows: [], taken_over: false };
const win = (id: number, title: string, focused = false) => ({ id, app: "app", title, focused });

describe("screen lines", () => {
  it("names the focused window, else the topmost", () => {
    expect(screenLine(base)).toBe("Screen: no windows");
    const s = { ...base, windows: [win(1, "Notes"), win(2, "Prefs")] };
    expect(screenLine(s)).toBe("Screen: Prefs and 1 more");
    const f = { ...base, windows: [win(1, "Notes", true), win(2, "Prefs")] };
    expect(mainWindow(f)?.id).toBe(1);
    expect(screenLine(f)).toBe("Screen: Notes and 1 more");
  });

  it("says size, windows and who has it", () => {
    expect(screenFacts(base)).toBe("1280×800 · 0 windows");
    expect(screenFacts({ ...base, scale: 2, width: 2560, height: 1600, windows: [win(1, "a")], taken_over: true })).toBe(
      "2560×1600 at 2× · 1 window · you have it, the agent waits",
    );
  });
});
