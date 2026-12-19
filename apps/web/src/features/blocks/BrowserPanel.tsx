// The chat's browser, as a picture (`docs/Browser.md`): JPEG frames from `WS /blocks/{id}/browser`, nothing else.
// Take over sends pointer, wheel and keys to the page while the agent waits; Give back returns it.
import { useCallback, useEffect, useRef, useState } from "react";
import type { BlockId, BrowserIn, BrowserState, BrowserViewMsg } from "../../bindings";
import { wsUrl } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { Button, IconButton } from "../../components/ui";
import { IconX } from "../../components/icons";
import { browserLine, buttonName, framePoint, keyMessage, modifierBits } from "./browserView";

export type BrowserLink = {
  /** Object URL of the newest frame. */
  frame: string | null;
  size: { width: number; height: number } | null;
  state: BrowserState | null;
  /** The stream is open. */
  open: boolean;
  send(msg: BrowserIn): void;
};

/** One socket while the panel is shown; frames become object URLs, the old one is revoked. */
export function useBrowser(blockId: BlockId, initial: BrowserState | null, enabled: boolean): BrowserLink {
  const [frame, setFrame] = useState<string | null>(null);
  const [size, setSize] = useState<BrowserLink["size"]>(null);
  const [state, setState] = useState<BrowserState | null>(initial);
  const [open, setOpen] = useState(false);
  const ws = useRef<WebSocket | null>(null);

  useEffect(() => {
    if (!enabled) return;
    const socket = new WebSocket(wsUrl(`/blocks/${encodeURIComponent(blockId)}/browser`));
    socket.binaryType = "arraybuffer";
    ws.current = socket;
    let url: string | null = null;
    socket.onopen = () => setOpen(true);
    socket.onclose = () => setOpen(false);
    socket.onmessage = (m) => {
      if (typeof m.data === "string") {
        const msg = JSON.parse(m.data) as BrowserViewMsg;
        if (msg.type === "size") setSize({ width: msg.width, height: msg.height });
        else if (msg.type === "state") setState(msg.state);
        return;
      }
      const next = URL.createObjectURL(new Blob([m.data as ArrayBuffer], { type: "image/jpeg" }));
      if (url) URL.revokeObjectURL(url);
      url = next;
      setFrame(next);
    };
    return () => {
      socket.onclose = null;
      socket.close();
      ws.current = null;
      if (url) URL.revokeObjectURL(url);
      setFrame(null);
      setOpen(false);
    };
  }, [blockId, enabled]);

  const send = useCallback((msg: BrowserIn) => {
    if (ws.current?.readyState === WebSocket.OPEN) ws.current.send(JSON.stringify(msg));
  }, []);
  return { frame, size, state, open, send };
}

export function BrowserPanel({ blockId, browser, onClose }: { blockId: BlockId; browser: BrowserState; onClose(): void }) {
  const offline = useHubLink().state === "offline";
  const link = useBrowser(blockId, browser, !offline);
  // The Hub's news (`BrowserChanged`) is newer than what the stream said when it opened.
  const state = browser;
  const taken = state.taken_over;
  const img = useRef<HTMLImageElement>(null);
  const { send, size } = link;

  const at = useCallback(
    (e: { clientX: number; clientY: number }) => {
      const el = img.current;
      return el && size ? framePoint(el.getBoundingClientRect(), size, e.clientX, e.clientY) : null;
    },
    [size],
  );

  // Wheel must be non-passive to stop the page behind from scrolling.
  useEffect(() => {
    const el = img.current;
    if (!el || !taken) return;
    const onWheel = (e: WheelEvent) => {
      const p = at(e);
      if (!p) return;
      e.preventDefault();
      send({ type: "wheel", x: p.x, y: p.y, dx: e.deltaX, dy: e.deltaY });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [taken, at, send, link.frame]);

  const pointer = (kind: "down" | "up" | "move") => (e: React.PointerEvent) => {
    const p = at(e);
    if (!p) return;
    if (kind === "down") (e.currentTarget as HTMLElement).focus();
    send({ type: "pointer", kind, x: p.x, y: p.y, button: kind === "move" ? "none" : buttonName(e.button), clicks: kind === "move" ? 0 : Math.max(1, e.detail), modifiers: modifierBits(e) });
  };

  return (
    <div className="flex h-full min-h-0 flex-col bg-bg" role="region" aria-label="Browser">
      <header className="flex shrink-0 items-center gap-2 border-b border-line py-2 pr-2 pl-4">
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-sm font-semibold text-fg">{state.title || browserLine(state)}</h2>
          <p className="truncate font-mono text-xs text-faint">{state.url}</p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          disabled={offline || !link.open}
          title={offline ? NEEDS_HUB : taken ? "The agent can use the browser again" : "The agent waits while you use it"}
          onClick={() => send({ type: taken ? "give_back" : "take" })}
        >
          {taken ? "Give back" : "Take over"}
        </Button>
        <IconButton label="Close" onClick={onClose}>
          <IconX size={14} />
        </IconButton>
      </header>
      <div className="flex min-h-0 flex-1 items-start justify-center overflow-auto p-4">
        {offline ? (
          <p className="text-sm text-muted">The browser needs the Hub, which can't be reached right now.</p>
        ) : link.frame ? (
          <img
            ref={img}
            src={link.frame}
            alt={`Browser: ${state.title || state.url}`}
            draggable={false}
            tabIndex={taken ? 0 : -1}
            className={taken ? "max-h-full max-w-full cursor-default border border-line outline-none select-none focus-visible:outline-2 focus-visible:outline-fg" : "max-h-full max-w-full border border-line select-none"}
            style={{ touchAction: taken ? "none" : undefined }}
            onPointerDown={taken ? pointer("down") : undefined}
            onPointerUp={taken ? pointer("up") : undefined}
            onPointerMove={taken ? pointer("move") : undefined}
            onContextMenu={taken ? (e) => e.preventDefault() : undefined}
            onKeyDown={taken ? (e) => { e.preventDefault(); send(keyMessage("down", e)); } : undefined}
            onKeyUp={taken ? (e) => { e.preventDefault(); send(keyMessage("up", e)); } : undefined}
            onPaste={taken ? (e) => { e.preventDefault(); const text = e.clipboardData.getData("text"); if (text) send({ type: "text", text }); } : undefined}
          />
        ) : (
          <p className="text-sm text-muted">{link.open ? "Waiting for the first picture." : "Connecting."}</p>
        )}
      </div>
    </div>
  );
}
