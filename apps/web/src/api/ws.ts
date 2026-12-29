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

/** After being hidden this long (e.g. iOS suspending a PWA), assume an open TCP socket may be half-open and re-establish it. */
const HIDE_STALE_MS = 30_000;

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
  let hiddenAt: number | null = null;

  const open = () => {
    if (disposed) return;
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    o.onStatus?.("connecting");
    const sock = create(wsUrl("/ws"));
    ws = sock;
    sock.onopen = () => {
      if (ws !== sock) return;
      delay = min;
      o.onStatus?.("open");
      if (everOpened) o.onReconnect?.();
      everOpened = true;
    };
    sock.onmessage = (m) => {
      if (ws !== sock || typeof m.data !== "string") return;
      try {
        o.onEvent(JSON.parse(m.data) as ServerEvent);
      } catch {
        /* ignore malformed frame */
      }
    };
    sock.onclose = () => {
      if (ws !== sock) return;
      ws = null;
      if (disposed) return;
      o.onStatus?.("closed");
      timer = setTimeout(open, delay);
      delay = Math.min(max, delay * 2);
    };
    sock.onerror = () => sock.close();
  };

  /** Wake immediately when returning from mobile sleep/background or regaining network connectivity. */
  const wake = (forceReopen: boolean) => {
    if (disposed) return;
    if (!ws) {
      delay = min;
      open();
      return;
    }
    if (forceReopen) {
      const stale = ws;
      ws = null;
      stale.onopen = stale.onmessage = stale.onclose = stale.onerror = null;
      stale.close();
      delay = min;
      open();
    }
  };

  const onVisibility = () => {
    if (document.visibilityState === "hidden") {
      hiddenAt ??= Date.now();
      return;
    }
    const away = hiddenAt === null ? 0 : Date.now() - hiddenAt;
    hiddenAt = null;
    wake(away >= HIDE_STALE_MS);
  };
  const onOnline = () => wake(false);
  const onPageShow = (e: PageTransitionEvent) => {
    if (e.persisted) wake(true);
  };

  if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility);
  if (typeof window !== "undefined") {
    window.addEventListener("online", onOnline);
    window.addEventListener("pageshow", onPageShow);
  }
  open();

  return () => {
    disposed = true;
    if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility);
    if (typeof window !== "undefined") {
      window.removeEventListener("online", onOnline);
      window.removeEventListener("pageshow", onPageShow);
    }
    if (timer) clearTimeout(timer);
    ws?.close();
    ws = null;
    o.onStatus?.("closed");
  };
}
