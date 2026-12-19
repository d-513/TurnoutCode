// Pure rules of the terminal pane (features/blocks/terminal/): palette, fonts, keys, links. Tested in terminal.test.ts.
import type { ITerminalOptions, ITheme } from "@xterm/xterm";

export const TERMINAL_FONT_SIZE = 13;

/**
 * What a native terminal does about fonts (Ghostty, Konsole): the programmer's mono face, and a symbols-only font behind it for
 * prompt icons. Families the user already has come first, only the strictly one-cell `Mono` flavours (the plain "Nerd Font" ones
 * draw icons two cells wide); then the bundled JetBrains Mono (`@fontsource-variable`) and the bundled `Symbols Nerd Font Mono`
 * (`features/blocks/terminal/terminal.css`), which make the same prompt work on a computer with none of them.
 */
export const TERMINAL_FONT_FAMILY = [
  '"JetBrainsMono Nerd Font Mono"',
  '"MesloLGS NF"',
  '"MesloLGS Nerd Font Mono"',
  '"Hack Nerd Font Mono"',
  '"FiraCode Nerd Font Mono"',
  '"CaskaydiaCove Nerd Font Mono"',
  '"JetBrains Mono Variable"',
  '"Symbols Nerd Font Mono"',
  '"JetBrains Mono"',
  "ui-monospace",
  "SFMono-Regular",
  "Menlo",
  "Consolas",
  "monospace",
].join(", ");

/** The page's own paper and ink (the `bg` and `fg` tokens as hex: canvases cannot read CSS colour functions). */
export function terminalGround(dark: boolean): { bg: string; fg: string } {
  return dark ? { bg: "#121513", fg: "#e6eae6" } : { bg: "#fafbfa", fg: "#1c201d" };
}

/**
 * Sixteen colours that stay saturated enough for coloured prompt segments (Ghostty's and Breeze's defaults are the model) and
 * still read on the page: dark is One-Dark-like, light is darkened until text on paper passes 4.5:1.
 */
export function terminalTheme(dark: boolean): ITheme {
  const { bg, fg } = terminalGround(dark);
  return {
    background: bg,
    foreground: fg,
    cursor: fg,
    cursorAccent: bg,
    selectionBackground: dark ? "#5fa8ee59" : "#0969da38",
    selectionInactiveBackground: dark ? "#5fa8ee33" : "#0969da22",
    scrollbarSliderBackground: `${fg}1f`,
    scrollbarSliderHoverBackground: `${fg}3d`,
    scrollbarSliderActiveBackground: `${fg}52`,
    ...(dark
      ? {
          black: "#2c312e",
          red: "#e5666f",
          green: "#8fc66b",
          yellow: "#e2bd6e",
          blue: "#5fa8ee",
          magenta: "#c274e0",
          cyan: "#4fb8c6",
          white: "#c5cac6",
          brightBlack: "#7e8580",
          brightRed: "#f27f87",
          brightGreen: "#a6d982",
          brightYellow: "#f0cf8a",
          brightBlue: "#7bbcf5",
          brightMagenta: "#d391ec",
          brightCyan: "#6fcdd9",
          brightWhite: "#f6f8f6",
        }
      : {
          black: "#1c201d",
          red: "#c4262e",
          green: "#1a7f37",
          yellow: "#8a5d00",
          blue: "#0b63c9",
          magenta: "#8250df",
          cyan: "#16757d",
          // Programs print "white" expecting it to show.
          white: "#5c625e",
          brightBlack: "#5f6661",
          brightRed: "#d1303a",
          brightGreen: "#1d8038",
          brightYellow: "#9a6700",
          brightBlue: "#1769d4",
          brightMagenta: "#8852e0",
          brightCyan: "#18787f",
          brightWhite: "#2c312e",
        }),
  };
}

/** How a native terminal behaves, as xterm options. The theme and font are set by the caller (they follow the page). */
export function terminalOptions(dark: boolean): ITerminalOptions {
  return {
    allowProposedApi: true, // Unicode versions
    cursorStyle: "block",
    cursorBlink: true,
    cursorInactiveStyle: "outline",
    fontFamily: TERMINAL_FONT_FAMILY,
    fontSize: TERMINAL_FONT_SIZE,
    fontWeight: "normal",
    fontWeightBold: "bold",
    // The font's own line box, like Ghostty and Konsole: powerline segments and box drawing then meet row to row.
    lineHeight: 1,
    letterSpacing: 0,
    // Box drawing, blocks and powerline glyphs are drawn by xterm to the exact cell, not taken from the font.
    customGlyphs: true,
    // Icons a little wider than one cell are squeezed into it instead of overlapping the next character.
    rescaleOverlappingGlyphs: true,
    drawBoldTextInBrightColors: true,
    // Colours say what the program asked for; the light theme only lifts text that would vanish.
    minimumContrastRatio: dark ? 1 : 3,
    allowTransparency: false,
    smoothScrollDuration: 0,
    scrollback: 10000,
    rightClickSelectsWord: false,
    theme: terminalTheme(dark),
  };
}

type Key = Pick<KeyboardEvent, "type" | "key" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey">;

/** Ctrl+Shift+C or Ctrl+Insert: the terminal's copy, since Ctrl+C is the program's. */
export function isCopyKey(e: Key): boolean {
  if (e.type !== "keydown" || e.altKey || e.metaKey || !e.ctrlKey) return false;
  return e.shiftKey ? e.key.toLowerCase() === "c" : e.key === "Insert";
}

/** Ctrl+Shift+V or Shift+Insert. */
export function isPasteKey(e: Key): boolean {
  if (e.type !== "keydown" || e.altKey || e.metaKey) return false;
  if (e.ctrlKey && e.shiftKey) return e.key.toLowerCase() === "v";
  return e.shiftKey && !e.ctrlKey && e.key === "Insert";
}

/**
 * Links open on Ctrl/Cmd+click like Ghostty and Konsole, so selecting text near one never leaves the page; a touch screen has no
 * modifier, so a tap opens.
 */
export function opensLink(e: Pick<MouseEvent, "ctrlKey" | "metaKey">, coarse: boolean): boolean {
  return coarse || e.ctrlKey || e.metaKey;
}

/** Only addresses a browser may be handed (the desktop app also refuses the rest). */
export function safeLink(uri: string): string | null {
  try {
    const u = new URL(uri);
    return u.protocol === "http:" || u.protocol === "https:" ? u.href : null;
  } catch {
    return null;
  }
}
