// xterm.js terminal attached to `WS /api/v1/blocks/{id}/pty`. OWNER: W5.
//
// Wire: binary frames carry raw PTY bytes both ways. The client additionally sends
// `{"type":"resize","cols":N,"rows":M}` as a *text* frame on attach and on resize
// (proposed convention for the Hub PTY bridge; binary payloads are never JSON).
import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { wsUrl } from "../../api/client";
import { Button, Dot } from "../../components/ui";

type State = "connecting" | "open" | "closed";

export function TerminalPane({ blockId }: { blockId: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<State>("connecting");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!host.current) return;
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: getComputedStyle(document.body).getPropertyValue("--font-mono") || "monospace",
      fontSize: 13,
      scrollback: 5000,
      theme: {
        background: "#0b0d10",
        foreground: "#d9dee5",
        cursor: "#5fd4a0",
        selectionBackground: "#5fd4a04d",
      },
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
      term.write("\r\n\x1b[2m[disconnected]\x1b[0m\r\n");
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
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <div className="flex items-center gap-2 border-b border-line px-3 py-1.5 text-[11px] text-muted">
        <Dot tone={state === "open" ? "ok" : state === "connecting" ? "warn" : "muted"} pulse={state === "connecting"} />
        {state === "open" ? "Attached to workspace PTY" : state === "connecting" ? "Connecting…" : "Disconnected"}
        {state === "closed" ? (
          <Button size="sm" variant="ghost" className="ml-auto" onClick={() => setAttempt((a) => a + 1)}>
            Reconnect
          </Button>
        ) : null}
      </div>
      <div ref={host} className="min-h-0 flex-1" data-testid="terminal" />
    </div>
  );
}
