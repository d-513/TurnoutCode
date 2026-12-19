// A terminal (terminal/open.ts) attached to `WS /api/v1/blocks/{id}/pty`.
//
// Wire: binary frames carry raw PTY bytes both ways. The client additionally sends
// `{"type":"resize","cols":N,"rows":M}` as a *text* frame on attach and on resize
// (proposed convention for the Hub PTY bridge; binary payloads are never JSON).
import { useEffect, useRef, useState } from "react";
import { wsUrl } from "../../api/client";
import { Button, cx } from "../../components/ui";
import { openTerminal } from "./terminal/open";

type State = "connecting" | "open" | "closed";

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
    const el = host.current;
    if (!el) return;
    setState("connecting");
    let closeAll = () => {};
    let gone = false;
    void openTerminal(el).then(({ term, fit, dispose }) => {
      if (gone) return dispose();
      const ws = new WebSocket(wsUrl(`/blocks/${encodeURIComponent(blockId)}/pty`));
      ws.binaryType = "arraybuffer";
      const enc = new TextEncoder();
      const sendResize = () => {
        if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: "resize", cols: term.cols, rows: term.rows }));
      };
      ws.onopen = () => {
        setState("open");
        fit();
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
      closeAll = () => {
        onData.dispose();
        onResize.dispose();
        ws.close();
        dispose();
      };
    });
    return () => {
      gone = true;
      closeAll();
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
      <div ref={host} className="min-h-0 flex-1 overflow-hidden" data-testid="terminal" />
    </div>
  );
}
