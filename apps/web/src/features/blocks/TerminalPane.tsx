// xterm.js terminal attached to `WS /api/v1/blocks/{id}/pty`. OWNER: W5 (Team B — session workspace).
//
// Wire: binary frames carry raw PTY bytes both ways. The client additionally sends
// `{"type":"resize","cols":N,"rows":M}` as a *text* frame on attach and on resize
// (proposed convention for the Hub PTY bridge; binary payloads are never JSON).
import { useEffect, useRef, useState } from "react";
import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { wsUrl } from "../../api/client";
import { Button, cx } from "../../components/ui";

type State = "connecting" | "open" | "closed";

const DARK = "(prefers-color-scheme: dark)";

/** The page's own ink and paper, with ANSI colours that stay readable on it. */
export function terminalTheme(dark: boolean): ITheme {
  const [bg, fg] = dark ? ["#121513", "#edf0ed"] : ["#fafbfa", "#151816"];
  return {
    background: bg,
    foreground: fg,
    cursor: fg,
    cursorAccent: bg,
    selectionBackground: `${fg}33`,
    selectionInactiveBackground: `${fg}1f`,
    scrollbarSliderBackground: `${fg}14`,
    scrollbarSliderHoverBackground: `${fg}2e`,
    scrollbarSliderActiveBackground: `${fg}3d`,
    ...(dark
      ? {
          black: "#2b2f2c",
          red: "#e8868a",
          green: "#8fbfa4",
          yellow: "#d9bf7f",
          blue: "#7fa6e0",
          magenta: "#b4a2dc",
          cyan: "#86b8c8",
          white: "#d0d4d1",
          brightBlack: "#7d837f",
          brightRed: "#f0a3a6",
          brightGreen: "#a9d0b9",
          brightYellow: "#e6d29c",
          brightBlue: "#9dbcea",
          brightMagenta: "#c8bae6",
          brightCyan: "#a3ccd8",
          brightWhite: "#f4f6f4",
        }
      : {
          black: "#151816",
          red: "#a8262c",
          green: "#1d6b42",
          yellow: "#7d5600",
          blue: "#1f56a3",
          magenta: "#6a3fa8",
          cyan: "#0f6478",
          // Programs print "white" expecting it to show.
          white: "#5a605c",
          brightBlack: "#666c68",
          brightRed: "#bd3238",
          brightGreen: "#26794c",
          brightYellow: "#8a6100",
          brightBlue: "#2a65b8",
          brightMagenta: "#7a4dba",
          brightCyan: "#177187",
          brightWhite: "#3c413e",
        }),
  };
}

/**
 * Nerd Font patched families first so prompt glyphs (powerline, devicons, git symbols) render;
 * `Symbols Nerd Font Mono` is a symbols-only fallback that pairs with any plain mono font.
 */
export const TERMINAL_FONT_FAMILY = [
  '"JetBrainsMono Nerd Font"',
  '"JetBrainsMono NF"',
  '"MesloLGS NF"',
  '"Hack Nerd Font"',
  '"CaskaydiaCove Nerd Font"',
  '"FiraCode Nerd Font"',
  '"Symbols Nerd Font Mono"',
  '"JetBrains Mono"',
  "ui-monospace",
  "SFMono-Regular",
  "Menlo",
  "monospace",
].join(", ");

const STATE_LABEL: Record<State, string> = {
  open: "Connected",
  connecting: "Connecting…",
  closed: "Disconnected",
};

export function TerminalPane({ blockId }: { blockId: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<State>("connecting");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!host.current) return;
    const scheme = window.matchMedia(DARK);
    const term = new Terminal({
      cursorBlink: true,
      cursorStyle: "bar",
      cursorWidth: 2,
      fontFamily: TERMINAL_FONT_FAMILY,
      fontSize: 12.5,
      fontWeight: "normal",
      fontWeightBold: "600",
      lineHeight: 1.3,
      letterSpacing: 0,
      // Nerd Font icons are often wider than one cell; scale them into it instead of clipping.
      rescaleOverlappingGlyphs: true,
      customGlyphs: true,
      allowProposedApi: false,
      scrollback: 5000,
      allowTransparency: true,
      drawBoldTextInBrightColors: false,
      theme: terminalTheme(scheme.matches),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host.current);
    try {
      fit.fit();
    } catch {
      /* not laid out yet */
    }

    setState("connecting");
    const ws = new WebSocket(wsUrl(`/blocks/${encodeURIComponent(blockId)}/pty`));
    ws.binaryType = "arraybuffer";
    const enc = new TextEncoder();
    const sendResize = () => {
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: "resize", cols: term.cols, rows: term.rows }));
    };
    ws.onopen = () => {
      setState("open");
      sendResize();
      term.focus();
    };
    ws.onmessage = (m) => {
      if (m.data instanceof ArrayBuffer) term.write(new Uint8Array(m.data));
      else if (typeof m.data === "string") term.write(m.data);
    };
    ws.onclose = () => setState("closed");
    const onData = term.onData((d) => ws.readyState === WebSocket.OPEN && ws.send(enc.encode(d)));
    const onResize = term.onResize(sendResize);
    const recolour = () => (term.options.theme = terminalTheme(scheme.matches));
    scheme.addEventListener("change", recolour);
    const ro = new ResizeObserver(() => {
      try {
        fit.fit();
      } catch {
        /* hidden */
      }
    });
    ro.observe(host.current);

    return () => {
      ro.disconnect();
      scheme.removeEventListener("change", recolour);
      onData.dispose();
      onResize.dispose();
      ws.close();
      term.dispose();
    };
  }, [blockId, attempt]);

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-bg">
      {/* Attached is the normal state and needs no words. */}
      {state !== "open" ? (
        <div className="flex h-9 shrink-0 items-center gap-2 border-b border-line px-4 text-xs text-muted pointer-coarse:h-11" aria-live="polite">
          <span className={cx(state === "closed" && "text-err")}>{STATE_LABEL[state]}</span>
          {state === "closed" ? (
            <Button size="xs" className="ml-auto" onClick={() => setAttempt((a) => a + 1)}>
              Reconnect
            </Button>
          ) : null}
        </div>
      ) : null}
      <div ref={host} className="min-h-0 flex-1 py-2 pl-4 max-md:pl-2" data-testid="terminal" />
    </div>
  );
}
