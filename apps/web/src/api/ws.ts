// Realtime ServerEvent stream (`GET /api/v1/ws?token=`) with auto-reconnect. OWNER: W5.
import type { ServerEvent } from "../bindings";
import { wsUrl } from "./client";

export type ConnectionStatus = "connecting" | "open" | "closed";

export interface EventStreamOptions {
  onEvent: (ev: ServerEvent) => void;
  onStatus?: (s: ConnectionStatus) => void;
  /** Fired on every successful (re)connect after the first — callers refetch to cover gaps. */
  onReconnect?: () => void;
  /** Backoff bounds in ms. */
  minDelay?: number;
  maxDelay?: number;
  /** Injectable for tests. */
  createSocket?: (url: string) => WebSocket;
}

/** Opens the event stream; returns a disposer that stops reconnecting and closes the socket. */
export function connectEvents(opts: EventStreamOptions | ((ev: ServerEvent) => void)): () => void {
  const o: EventStreamOptions = typeof opts === "function" ? { onEvent: opts } : opts;
  const min = o.minDelay ?? 500;
  const max = o.maxDelay ?? 15_000;
  const create = o.createSocket ?? ((url: string) => new WebSocket(url));
  let delay = min;
  let disposed = false;
  let everOpened = false;
  let ws: WebSocket | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const open = () => {
    if (disposed) return;
    o.onStatus?.("connecting");
    ws = create(wsUrl("/ws"));
    ws.onopen = () => {
      delay = min;
      o.onStatus?.("open");
      if (everOpened) o.onReconnect?.();
      everOpened = true;
    };
    ws.onmessage = (m) => {
      if (typeof m.data !== "string") return;
      try {
        o.onEvent(JSON.parse(m.data) as ServerEvent);
      } catch {
        /* ignore malformed frame */
      }
    };
    ws.onclose = () => {
      ws = null;
      if (disposed) return;
      o.onStatus?.("closed");
      timer = setTimeout(open, delay);
      delay = Math.min(max, delay * 2);
    };
    ws.onerror = () => ws?.close();
  };
  open();

  return () => {
    disposed = true;
    if (timer) clearTimeout(timer);
    ws?.close();
    o.onStatus?.("closed");
  };
}
