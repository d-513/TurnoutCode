// The language servers one branch's Code page talks to: one session per kind, opened when a file of
// that kind is first shown and closed when the page is left (the node keeps its server a while).
import type { LspServer } from "../../../bindings";
import { createStore, type Store } from "../../../store/store";
import { LspSession } from "./session";

export type OpenFile = (path: string, at?: { line: number; from?: number; to?: number }) => void;

export class LspSessions {
  private all = new Map<LspServer, LspSession>();
  /** The sessions there are, for what shows them (the status bar). */
  readonly sessions: Store<ReadonlyMap<LspServer, LspSession>> = createStore<ReadonlyMap<LspServer, LspSession>>(new Map());
  private away = false;

  constructor(
    readonly projectId: string,
    readonly branch: string,
    /** Shows a file of the branch in the workbench (a jump to a definition). */
    readonly openFile: OpenFile,
    private make: (server: LspServer) => LspSession = (server) => new LspSession(projectId, branch, server),
  ) {}

  /** The session for `server`, connecting if nothing has asked yet. */
  want(server: LspServer): LspSession {
    let s = this.all.get(server);
    if (!s) {
      this.all.set(server, (s = this.make(server)));
      this.sessions.set(new Map(this.all));
    }
    if (!this.away) s.start();
    return s;
  }

  peek(server: LspServer): LspSession | undefined {
    return this.all.get(server);
  }

  /** The page was left: sockets close, the servers on the node stay for a while. */
  suspend() {
    this.away = true;
    this.all.forEach((s) => s.stop());
  }

  resume() {
    this.away = false;
    this.all.forEach((s) => s.start());
  }
}
