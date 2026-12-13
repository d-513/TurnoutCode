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
import { Button, cx, Dot } from "../../components/ui";
import { IconRefresh, IconTerminal } from "../../components/icons";

type State = "connecting" | "open" | "closed";

/** Obsidian terminal palette: zinc neutrals, cobalt cursor, desaturated ANSI hues (no neon). */
export const TERMINAL_THEME: ITheme = {
  background: "#111114",
  foreground: "#e4e4e7",
  cursor: "#60a5fa",
  cursorAccent: "#111114",
  selectionBackground: "#3b82f64d",
  selectionInactiveBackground: "#3b82f626",
  scrollbarSliderBackground: "#ffffff14",
  scrollbarSliderHoverBackground: "#ffffff2e",
  scrollbarSliderActiveBackground: "#ffffff3d",
  black: "#27272a",
  red: "#e8868a",
  green: "#8fbfa4",
  yellow: "#d9bf7f",
  blue: "#7fa6e0",
  magenta: "#b4a2dc",
  cyan: "#86b8c8",
  white: "#d4d4d8",
  brightBlack: "#52525b",
  brightRed: "#f0a3a6",
  brightGreen: "#a9d0b9",
  brightYellow: "#e6d29c",
  brightBlue: "#9dbcea",
  brightMagenta: "#c8bae6",
  brightCyan: "#a3ccd8",
  brightWhite: "#f4f4f5",
};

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
  open: "Attached",
  connecting: "Connecting…",
  closed: "Disconnected",
};

export function TerminalPane({ blockId }: { blockId: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<State>("connecting");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!host.current) return;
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
      theme: TERMINAL_THEME,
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
    ws.onclose = () => {
      setState("closed");
      term.write("\r\n\x1b[2m— session detached —\x1b[0m\r\n");
    };
    const onData = term.onData((d) => ws.readyState === WebSocket.OPEN && ws.send(enc.encode(d)));
    const onResize = term.onResize(sendResize);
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
      onData.dispose();
      onResize.dispose();
      ws.close();
      term.dispose();
    };
  }, [blockId, attempt]);


  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-bg p-2 md:p-3">
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-line bg-surface shadow-card">
        <div className="flex h-9 shrink-0 items-center gap-2 border-b border-line px-3 text-2xs text-faint">
          <IconTerminal size={13} className="text-muted" />
          <span className="font-medium text-muted">Workspace shell</span>
          <span className="text-ghost">·</span>
          {/* Attached is the normal state: plain text. Only connecting / disconnected get a dot. */}
          <span className={cx("inline-flex items-center gap-1.5", state === "connecting" && "text-warn", state === "closed" && "text-err")} aria-live="polite">
            {state !== "open" ? <Dot tone={state === "connecting" ? "warn" : "err"} pulse={state === "connecting"} className="size-1.5" /> : null}
            {STATE_LABEL[state]}
          </span>
          {state === "closed" ? (
            <Button size="xs" variant="ghost" className="ml-auto" icon={<IconRefresh size={12} />} onClick={() => setAttempt((a) => a + 1)}>
              Reconnect
            </Button>
          ) : null}
        </div>
        <div ref={host} className="min-h-0 flex-1 bg-surface" data-testid="terminal" />
      </div>
    </div>
  );
}
