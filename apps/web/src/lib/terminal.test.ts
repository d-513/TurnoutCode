import { describe, expect, it } from "vitest";
import { isCopyKey, isPasteKey, opensLink, safeLink, terminalGround, terminalOptions, terminalTheme, TERMINAL_FONT_FAMILY } from "./terminal";

const lum = (hex: string) => {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string) => {
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};
const COLOURS = ["red", "green", "yellow", "blue", "magenta", "cyan", "white", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite", "brightBlack"] as const;
const key = (init: Partial<KeyboardEvent> & { key: string }) => ({ type: "keydown", ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...init });

describe("terminal palette", () => {
  for (const dark of [true, false]) {
    it(`${dark ? "dark" : "light"}: every colour a program prints reads on the page`, () => {
      const theme = terminalTheme(dark);
      const { bg } = terminalGround(dark);
      expect(theme.background).toBe(bg);
      for (const name of COLOURS) expect(contrast(theme[name]!, bg), name).toBeGreaterThanOrEqual(4.5);
      // Black is for backgrounds of prompt segments: it must differ from the page without being a second paper.
      expect(contrast(theme.black!, bg)).toBeGreaterThan(dark ? 1.1 : 10);
    });

    it(`${dark ? "dark" : "light"}: the sixteen colours are all different`, () => {
      const t = terminalTheme(dark);
      const all = COLOURS.map((c) => t[c]).concat(t.black);
      expect(new Set(all).size).toBe(all.length);
    });
  }

  it("colours are saturated enough for prompt segments (not washed out)", () => {
    const sat = (hex: string) => {
      const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
      return Math.max(r, g, b) - Math.min(r, g, b);
    };
    for (const dark of [true, false]) {
      const t = terminalTheme(dark);
      for (const name of ["red", "green", "yellow", "blue", "magenta", "cyan"] as const) expect(sat(t[name]!), `${dark} ${name}`).toBeGreaterThan(0.3);
    }
  });
});

describe("terminal options", () => {
  it("draws like a native terminal", () => {
    const o = terminalOptions(true);
    expect(o).toMatchObject({ cursorStyle: "block", cursorBlink: true, cursorInactiveStyle: "outline", lineHeight: 1, letterSpacing: 0, customGlyphs: true, smoothScrollDuration: 0 });
    expect(o.minimumContrastRatio).toBe(1);
    expect(terminalOptions(false).minimumContrastRatio).toBeGreaterThan(1);
  });

  it("puts one-cell Nerd Fonts and the bundled symbols before the generic fallbacks", () => {
    const list = TERMINAL_FONT_FAMILY.split(", ");
    expect(list).not.toContain('"JetBrainsMono Nerd Font"'); // the two-cell flavour
    expect(list.indexOf('"Symbols Nerd Font Mono"')).toBeGreaterThan(list.indexOf('"JetBrains Mono Variable"'));
    expect(list.indexOf('"Symbols Nerd Font Mono"')).toBeLessThan(list.indexOf("monospace"));
    expect(list.at(-1)).toBe("monospace");
  });
});

describe("terminal keys and links", () => {
  it("copies with Ctrl+Shift+C and Ctrl+Insert, never plain Ctrl+C", () => {
    expect(isCopyKey(key({ key: "C", ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(isCopyKey(key({ key: "Insert", ctrlKey: true }))).toBe(true);
    expect(isCopyKey(key({ key: "c", ctrlKey: true }))).toBe(false);
    expect(isCopyKey(key({ key: "C", ctrlKey: true, shiftKey: true, altKey: true }))).toBe(false);
    expect(isCopyKey({ ...key({ key: "C", ctrlKey: true, shiftKey: true }), type: "keyup" })).toBe(false);
  });

  it("pastes with Ctrl+Shift+V and Shift+Insert, never plain Ctrl+V", () => {
    expect(isPasteKey(key({ key: "V", ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(isPasteKey(key({ key: "Insert", shiftKey: true }))).toBe(true);
    expect(isPasteKey(key({ key: "v", ctrlKey: true }))).toBe(false);
    expect(isPasteKey(key({ key: "Insert", ctrlKey: true, shiftKey: true }))).toBe(false);
  });

  it("opens links on Ctrl/Cmd+click, or a tap", () => {
    expect(opensLink({ ctrlKey: false, metaKey: false }, false)).toBe(false);
    expect(opensLink({ ctrlKey: true, metaKey: false }, false)).toBe(true);
    expect(opensLink({ ctrlKey: false, metaKey: true }, false)).toBe(true);
    expect(opensLink({ ctrlKey: false, metaKey: false }, true)).toBe(true);
  });

  it("only hands web addresses to the browser", () => {
    expect(safeLink("https://turnout.dev/a?b=1")).toBe("https://turnout.dev/a?b=1");
    expect(safeLink("http://localhost:5173")).toBe("http://localhost:5173/");
    expect(safeLink("javascript:alert(1)")).toBeNull();
    expect(safeLink("file:///etc/passwd")).toBeNull();
    expect(safeLink("not a url")).toBeNull();
  });
});
