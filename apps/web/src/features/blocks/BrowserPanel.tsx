// The chat's browser, as a picture (`docs/Browser.md`): JPEG frames from `WS /blocks/{id}/browser`, nothing else.
// Take over sends pointer, wheel and keys to the page while the agent waits; Give back returns it.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { BlockId, BrowserIn, BrowserState, BrowserViewMsg } from "../../bindings";
import { wsUrl } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { Button, cx } from "../../components/ui";
import { fitSize, useBox, useZoom, zoomWords } from "./fit";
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

/** The agent's browser, whole: as a tab of its own or beside the chat. `actions` go at the end of its bar. */
export function BrowserPanel({ blockId, browser, actions }: { blockId: BlockId; browser: BrowserState; actions?: ReactNode }) {
  const offline = useHubLink().state === "offline";
  const link = useBrowser(blockId, browser, !offline);
  // The Hub's news (`BrowserChanged`) is newer than what the stream said when it opened.
  const state = browser;
  const taken = state.taken_over;
  const img = useRef<HTMLImageElement>(null);
  const [area, setArea] = useState<HTMLDivElement | null>(null);
  const [zoom, toggleZoom] = useZoom("browser");
  const box = useBox(area);
  const { send, size } = link;
  const drawn = size ? fitSize(box, size, zoom) : null;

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
    <div className="@container/pane flex h-full min-h-0 flex-col bg-bg" role="region" aria-label="Browser">
      <header className="flex min-h-10 shrink-0 items-center gap-2 border-b border-line py-1 pr-2 pl-3">
        <div className="min-w-0 flex-1 leading-tight">
          <p className="truncate text-sm font-medium text-fg">{state.title || browserLine(state)}</p>
          <p className="truncate font-mono text-xs text-faint">{state.url}</p>
        </div>
        {size ? (
          <Button size="sm" variant="ghost" aria-pressed={zoom === "actual"} title={zoom === "fit" ? "Show the page at its own size and scroll" : "Show the whole page"} onClick={toggleZoom}>
            {zoomWords(zoom, drawn?.scale ?? 1)}
          </Button>
        ) : null}
        <Button
          size="sm"
          variant="ghost"
          disabled={offline || !link.open}
          title={offline ? NEEDS_HUB : taken ? "The agent can use the browser again" : "The agent waits while you use it"}
          onClick={() => send({ type: taken ? "give_back" : "take" })}
        >
          {taken ? "Give back" : "Take over"}
        </Button>
        {actions}
      </header>
      {/* The page whole and in proportion, or at its own size with scrolling; centred while it is smaller. */}
      <div ref={setArea} className="flex min-h-0 flex-1 overflow-auto bg-surface">
        {offline ? (
          <p className="p-4 text-sm text-muted">The browser needs the Hub, which can't be reached right now.</p>
        ) : link.frame ? (
          <img
            ref={img}
            src={link.frame}
            alt={`Browser: ${state.title || state.url}`}
            draggable={false}
            tabIndex={taken ? 0 : -1}
            width={drawn?.width}
            height={drawn?.height}
            className={cx(
              "m-auto block max-w-none shrink-0 select-none",
              taken ? "cursor-default outline-2 outline-fg" : "outline outline-line",
            )}
            style={{ touchAction: taken ? "none" : undefined, ...(drawn ? { width: drawn.width, height: drawn.height } : {}) }}
            onPointerDown={taken ? pointer("down") : undefined}
            onPointerUp={taken ? pointer("up") : undefined}
            onPointerMove={taken ? pointer("move") : undefined}
            onContextMenu={taken ? (e) => e.preventDefault() : undefined}
            onKeyDown={taken ? (e) => { e.preventDefault(); send(keyMessage("down", e)); } : undefined}
            onKeyUp={taken ? (e) => { e.preventDefault(); send(keyMessage("up", e)); } : undefined}
            onPaste={taken ? (e) => { e.preventDefault(); const text = e.clipboardData.getData("text"); if (text) send({ type: "text", text }); } : undefined}
          />
        ) : (
          <p className="m-auto text-sm text-muted">{link.open ? "Waiting for the first picture." : "Connecting."}</p>
        )}
      </div>
    </div>
  );
}
