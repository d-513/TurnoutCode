// One WebSocket to the language server of a (branch, language) on the node that holds the branch, through
// the Hub. Knows how far the server is and reconnects; knows nothing of CodeMirror (`client.ts` does,
// and is loaded with the editor). The messages are JSON-RPC; the node's own words between them are
// `LspNote`s (`turnout_protocol::lsp`).
import type { LspNote, LspServer } from "../../../bindings";
import { wsUrl } from "../../../api/client";
import { hubOffline, onHubBack } from "../../../api/hub";
import { createStore, type Store } from "../../../store/store";

export type Phase =
  /** Not asked for yet, or let go of. */
  | "off"
  | "connecting"
  /** The node is finding the program (and preparing the folder's environment). */
  | "starting"
  | "ready"
  /** No such program is installed there. */
  | "missing"
  /** It could not start, or stopped. */
  | "failed"
  /** No node holds the branch, or the Hub can't be reached. */
  | "unavailable";

export type SessionState = {
  phase: Phase;
  /** What the node last said: the line Nix printed, why it stopped. */
  detail?: string;
  /** What runs, once it does. */
  command?: string;
  environment?: string | null;
  /** The branch's folder on the node. */
  root?: string;
  tried?: string[];
  /** Goes up with every connection that becomes ready: whatever was built on the last one is stale. */
  epoch: number;
};

/** The shape `@codemirror/lsp-client` wants. */
export type Transport = { send(message: string): void; subscribe(h: (m: string) => void): void; unsubscribe(h: (m: string) => void): void };

export const RETRY_AFTER = [1000, 2000, 5000, 10_000, 30_000];
/** A server that stops this many times in a row is not asked again until the user says so. */
const GIVE_UP_AFTER = 3;

type Open = (url: string) => WebSocket;

export class LspSession {
  readonly state: Store<SessionState> = createStore<SessionState>({ phase: "off", epoch: 0 });
  readonly transport: Transport;
  /// Called when another window closed a file this one still has open (`LspNote::Reopen`).
  reopen: (uri: string) => void = () => {};
  /// Whatever the editor built on this connection (`client.ts`).
  built: unknown = null;

  private socket: WebSocket | null = null;
  private subscribers = new Set<(m: string) => void>();
  private wanted = false;
  private attempts = 0;
  private stops = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private unsubscribeHub: (() => void) | null = null;

  constructor(
    readonly projectId: string,
    readonly branch: string,
    readonly server: LspServer,
    private open: Open = (url) => new WebSocket(url),
  ) {
    this.transport = {
      send: (m) => {
        if (this.socket?.readyState === WebSocket.OPEN && this.state.get().phase === "ready") return this.socket.send(m);
        // A request that can't be sent fails; a notification (`didClose` of a page that is going away) is let go.
        if (/^\{[^]*?"id":/.test(m.slice(0, 80))) throw new Error("The language server is not connected");
      },
      subscribe: (h) => void this.subscribers.add(h),
      unsubscribe: (h) => void this.subscribers.delete(h),
    };
  }

  /** Connect (and stay connected) until [`stop`]. */
  start() {
    if (this.wanted) return;
    this.wanted = true;
    this.unsubscribeHub = onHubBack(() => this.retry());
    this.connect();
  }

  stop() {
    this.wanted = false;
    this.unsubscribeHub?.();
    this.unsubscribeHub = null;
    clearTimeout(this.timer);
    this.close();
    this.set({ phase: "off", detail: undefined });
  }

  /** The user asks again: after "not installed" or "stopped". */
  retry() {
    if (!this.wanted) return;
    this.attempts = 0;
    this.stops = 0;
    clearTimeout(this.timer);
    this.close();
    this.connect();
  }

  private set(patch: Partial<SessionState>) {
    this.state.set((s) => ({ ...s, ...patch }));
  }

  private close() {
    const s = this.socket;
    this.socket = null;
    if (s) {
      s.onopen = s.onmessage = s.onclose = s.onerror = null;
      s.close();
    }
  }

  private connect() {
    if (!this.wanted) return;
    if (hubOffline()) {
      this.set({ phase: "unavailable", detail: "The Hub can't be reached" });
      return;
    }
    this.set({ phase: "connecting", detail: undefined });
    const q = `&branch=${encodeURIComponent(this.branch)}&server=${this.server}`;
    const socket = this.open(`${wsUrl(`/projects/${encodeURIComponent(this.projectId)}/lsp`)}${q}`);
    this.socket = socket;
    let was: "never" | "ready" | "ended" = "never";
    socket.onmessage = (e) => {
      if (typeof e.data !== "string") return;
      const note = noteOf(e.data);
      if (!note) {
        this.subscribers.forEach((h) => h(e.data as string));
        return;
      }
      switch (note.turnout) {
        case "starting":
          this.set({ phase: "starting", detail: note.detail ?? undefined });
          break;
        case "ready":
          was = "ready";
          this.attempts = 0;
          this.stops = 0;
          this.state.set((s) => ({ ...s, phase: "ready", detail: undefined, command: note.command, environment: note.environment, root: note.root, epoch: s.epoch + 1 }));
          break;
        case "missing":
          was = "ended";
          this.set({ phase: "missing", tried: note.tried, detail: undefined });
          break;
        case "failed":
          was = "ended";
          this.stops++;
          this.set({ phase: "failed", detail: note.detail });
          break;
        case "reopen":
          this.reopen(note.uri);
          break;
      }
    };
    socket.onclose = () => {
      if (this.socket !== socket) return;
      this.socket = null;
      const phase = this.state.get().phase;
      if (phase === "missing" || (phase === "failed" && this.stops >= GIVE_UP_AFTER)) return;
      if (was === "ended" || was === "ready") {
        // Went away after it ran: the Hub, the node or the server restarted. Try once more soon.
        if (was === "ready") this.set({ phase: "connecting", detail: undefined });
      } else {
        // Never got in: nobody holds the branch, or the Hub is down.
        this.set({ phase: "unavailable", detail: hubOffline() ? "The Hub can't be reached" : "No computer holds this branch right now" });
      }
      this.later();
    };
    socket.onerror = () => {};
  }

  private later() {
    if (!this.wanted) return;
    const wait = RETRY_AFTER[Math.min(this.attempts++, RETRY_AFTER.length - 1)];
    this.timer = setTimeout(() => this.connect(), wait);
  }
}

/** The node's words between the server's. */
export function noteOf(text: string): LspNote | null {
  // JSON-RPC has no `turnout` key; looking for it first spares parsing every message twice.
  if (!text.includes('"turnout"')) return null;
  try {
    const v = JSON.parse(text) as { turnout?: unknown; jsonrpc?: unknown };
    return typeof v.turnout === "string" && v.jsonrpc === undefined ? (v as unknown as LspNote) : null;
  } catch {
    return null;
  }
}
