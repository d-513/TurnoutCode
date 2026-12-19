// One native-feeling xterm.js terminal in an element: WebGL (pixel-exact powerline and box drawing), Unicode 15 widths, links,
// Ghostty/Konsole keys. No wire in here: `TerminalPane.tsx` attaches it to the PTY, tests and screenshots to anything.
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { UnicodeGraphemesAddon } from "@xterm/addon-unicode-graphemes";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { copyText } from "../../../lib/clipboard";
import {
  isCopyKey,
  isPasteKey,
  opensLink,
  safeLink,
  terminalOptions,
  terminalTheme,
  TERMINAL_FONT_SIZE,
} from "../../../lib/terminal";
import "./terminal.css";

const DARK = "(prefers-color-scheme: dark)";

export interface OpenTerminal {
  term: Terminal;
  /** Resize to the element, to whole cells. */
  fit: () => void;
  /** `webgl` while the GPU renderer runs; the DOM renderer after it failed or the context was lost. */
  renderer: () => "webgl" | "dom";
  dispose: () => void;
}

/** The bundled faces must be there before xterm measures a cell, or every size is the fallback's. */
async function fontsReady() {
  const size = `${TERMINAL_FONT_SIZE}px`;
  const loads = [
    document.fonts.load(`${size} "JetBrains Mono Variable"`, "0"),
    document.fonts.load(`bold ${size} "JetBrains Mono Variable"`, "0"),
    document.fonts.load(`${size} "Symbols Nerd Font Mono"`, ""),
  ];
  await Promise.race([Promise.allSettled(loads), new Promise((r) => setTimeout(r, 1500))]);
}

export async function openTerminal(host: HTMLElement, { gpu: wantGpu = true } = {}): Promise<OpenTerminal> {
  const scheme = window.matchMedia(DARK);
  const [, webgl] = await Promise.all([fontsReady(), wantGpu ? import("@xterm/addon-webgl").catch(() => null) : null]);

  const term = new Terminal(terminalOptions(scheme.matches));
  const fitter = new FitAddon();
  term.loadAddon(fitter);
  term.loadAddon(new UnicodeGraphemesAddon());
  term.unicode.activeVersion = "15-graphemes";
  const coarse = window.matchMedia("(pointer: coarse)");
  term.loadAddon(
    new WebLinksAddon((e, uri) => {
      const url = safeLink(uri);
      if (url && opensLink(e, coarse.matches)) window.open(url, "_blank", "noopener,noreferrer");
    }),
  );
  host.classList.add("turnout-terminal");
  term.open(host);

  let gpu: { dispose(): void } | null = null;
  if (webgl) {
    try {
      const addon = new webgl.WebglAddon();
      // A lost context (sleep, GPU reset) falls back to the DOM renderer instead of a frozen canvas.
      addon.onContextLoss(() => {
        addon.dispose();
        gpu = null;
      });
      term.loadAddon(addon);
      gpu = addon;
    } catch {
      gpu = null;
    }
  }

  const fit = () => {
    try {
      fitter.fit();
    } catch {
      /* hidden or not laid out yet */
    }
  };
  fit();

  const paste = async () => {
    try {
      term.paste(await navigator.clipboard.readText());
    } catch {
      /* no permission: the browser's own Ctrl+Shift+V still reaches xterm's textarea */
    }
  };
  term.attachCustomKeyEventHandler((e) => {
    if (isCopyKey(e)) {
      e.preventDefault();
      if (term.hasSelection()) void copyText(term.getSelection());
      return false;
    }
    if (isPasteKey(e)) {
      // Without the async clipboard (plain http) the native paste event does the job: leave it alone.
      if ("clipboard" in navigator) {
        e.preventDefault();
        void paste();
      }
      return false;
    }
    return true;
  });
  // Right click: copy what is selected, else paste. A program that tracks the mouse gets the click itself.
  const onContext = (e: MouseEvent) => {
    e.preventDefault();
    if (term.modes.mouseTrackingMode !== "none") return;
    if (term.hasSelection()) {
      void copyText(term.getSelection());
      term.clearSelection();
    } else void paste();
  };
  host.addEventListener("contextmenu", onContext);

  const recolour = () => (term.options.theme = terminalTheme(scheme.matches));
  scheme.addEventListener("change", recolour);
  // Cell size follows the (possibly fractional) device pixel ratio: measure again when the window moves between screens.
  let frame = 0;
  const ro = new ResizeObserver(() => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(fit);
  });
  ro.observe(host);

  return {
    term,
    fit,
    renderer: () => (gpu ? "webgl" : "dom"),
    dispose() {
      cancelAnimationFrame(frame);
      ro.disconnect();
      scheme.removeEventListener("change", recolour);
      host.removeEventListener("contextmenu", onContext);
      term.dispose();
    },
  };
}
