import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetHubLink } from "../../../api/hub";
import { FakeSocket } from "./fakeSocket";
import { LspSession, noteOf, RETRY_AFTER } from "./session";
import { LspSessions } from "./sessions";
import { describeServer } from "./status";

const open = (url: string) => new FakeSocket(url) as unknown as WebSocket;

beforeEach(() => {
  FakeSocket.all = [];
  vi.stubGlobal("WebSocket", FakeSocket);
  resetHubLink("online");
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const ready = { turnout: "ready", server: "rust", command: "rust-analyzer", root: "/work/app", environment: null };

describe("a language server session", () => {
  it("asks the Hub for the branch's server and follows what the node says", () => {
    const s = new LspSession("p 1", "feat/x", "rust", open);
    s.start();
    const sock = FakeSocket.all[0];
    expect(sock.url).toContain("/api/v1/projects/p%201/lsp?token=");
    expect(sock.url).toContain("&branch=feat%2Fx&server=rust");
    expect(s.state.get().phase).toBe("connecting");
    sock.say({ turnout: "starting", server: "rust", detail: "Preparing the flake's dev shell" });
    expect(s.state.get()).toMatchObject({ phase: "starting", detail: "Preparing the flake's dev shell" });
    sock.say(ready);
    expect(s.state.get()).toMatchObject({ phase: "ready", command: "rust-analyzer", root: "/work/app", epoch: 1 });

    // JSON-RPC goes to whoever listens; notes never do.
    const heard: string[] = [];
    s.transport.subscribe((m) => heard.push(m));
    sock.say({ jsonrpc: "2.0", id: 1, result: {} });
    sock.say({ turnout: "reopen", uri: "file:///a" });
    expect(heard).toHaveLength(1);
    s.transport.send('{"jsonrpc":"2.0","id":1,"method":"initialize"}');
    expect(sock.sent).toHaveLength(1);
  });

  it("is told to open a file again, and a message of a server only means that by its key", () => {
    const s = new LspSession("p", "main", "rust", open);
    const reopened: string[] = [];
    s.reopen = (u) => reopened.push(u);
    s.start();
    FakeSocket.all[0].say({ turnout: "reopen", uri: "file:///a" });
    expect(reopened).toEqual(["file:///a"]);
    expect(noteOf('{"jsonrpc":"2.0","method":"x","params":{"turnout":"ready"}}')).toBeNull();
    expect(noteOf("{broken")).toBeNull();
    expect(noteOf('{"turnout":"missing","server":"go","tried":["gopls"]}')).toEqual({ turnout: "missing", server: "go", tried: ["gopls"] });
  });

  it("does not send what it can't, and lets a notification go", () => {
    const s = new LspSession("p", "main", "rust", open);
    s.start();
    expect(() => s.transport.send('{"jsonrpc":"2.0","id":3,"method":"textDocument/hover"}')).toThrow();
    expect(() => s.transport.send('{"jsonrpc":"2.0","method":"textDocument/didClose","params":{}}')).not.toThrow();
  });

  it("says when no server is installed, and doesn't ask again until told to", () => {
    const s = new LspSession("p", "main", "go", open);
    s.start();
    const sock = FakeSocket.all[0];
    sock.say({ turnout: "missing", server: "go", tried: ["gopls"] });
    sock.end();
    vi.advanceTimersByTime(120_000);
    expect(FakeSocket.all).toHaveLength(1);
    expect(s.state.get()).toMatchObject({ phase: "missing", tried: ["gopls"] });
    s.retry();
    expect(FakeSocket.all).toHaveLength(2);
  });

  it("starts a server that stopped again, a few times, then waits to be asked", () => {
    const s = new LspSession("p", "main", "rust", open);
    s.start();
    for (let i = 1; i <= 3; i++) {
      const sock = FakeSocket.all[i - 1];
      sock.say(ready);
      expect(s.state.get().phase).toBe("ready");
      sock.say({ turnout: "failed", server: "rust", detail: "rust-analyzer stopped (exit status: 3)" });
      sock.end();
      expect(s.state.get()).toMatchObject({ phase: "failed", detail: "rust-analyzer stopped (exit status: 3)" });
      vi.advanceTimersByTime(RETRY_AFTER[0] + 1);
      // `ready` forgets the count, so only stops without running in between add up: this test never gets that far.
      expect(FakeSocket.all).toHaveLength(i + 1);
    }
    const stuck = new LspSession("p", "main", "go", open);
    stuck.start();
    const n = FakeSocket.all.length;
    for (let i = 0; i < 3; i++) {
      const sock = FakeSocket.all.at(-1)!;
      sock.say({ turnout: "failed", server: "go", detail: "no" });
      sock.end();
      vi.advanceTimersByTime(60_000);
    }
    expect(FakeSocket.all.length).toBe(n + 3 - 1);
    stuck.retry();
    expect(FakeSocket.all.length).toBe(n + 3);
  });

  it("is unavailable when nobody holds the branch, tries again, and stops when asked", () => {
    const s = new LspSession("p", "main", "rust", open);
    s.start();
    FakeSocket.all[0].end();
    expect(s.state.get()).toMatchObject({ phase: "unavailable", detail: "No computer holds this branch right now" });
    vi.advanceTimersByTime(RETRY_AFTER[0] + 1);
    expect(FakeSocket.all).toHaveLength(2);
    s.stop();
    expect(FakeSocket.all[1].closed).toBe(true);
    expect(s.state.get().phase).toBe("off");
    vi.advanceTimersByTime(120_000);
    expect(FakeSocket.all).toHaveLength(2);
  });

  it("does not try while the Hub can't be reached", () => {
    resetHubLink("offline");
    const s = new LspSession("p", "main", "rust", open);
    s.start();
    expect(FakeSocket.all).toHaveLength(0);
    expect(s.state.get()).toMatchObject({ phase: "unavailable", detail: "The Hub can't be reached" });
  });
});

describe("the sessions of a branch", () => {
  it("make one per server, close with the page and open again with it", () => {
    const opened: string[] = [];
    const sessions = new LspSessions("p", "main", (path) => opened.push(path), (server) => new LspSession("p", "main", server, open));
    const a = sessions.want("rust");
    expect(sessions.want("rust")).toBe(a);
    sessions.want("json");
    expect(FakeSocket.all).toHaveLength(2);
    expect(sessions.sessions.get().size).toBe(2);
    sessions.suspend();
    expect(FakeSocket.all.every((s) => s.closed)).toBe(true);
    expect(sessions.want("go").state.get().phase).toBe("off");
    sessions.resume();
    expect(FakeSocket.all.filter((s) => !s.closed)).toHaveLength(3);
  });
});

describe("what the status bar says", () => {
  const st = (phase: "ready" | "missing" | "failed" | "unavailable" | "starting", more = {}) => ({ phase, epoch: 1, ...more });
  it("names the program when it runs, and where it came from", () => {
    const l = describeServer("rust", st("ready", { command: "/nix/store/x/bin/rust-analyzer --flag", environment: "the flake's dev shell (.)" }), false);
    expect(l.text).toBe("rust-analyzer");
    expect(l.title).toContain("Found in the flake's dev shell");
    expect(l.retry).toBeUndefined();
  });

  it("says honestly what is missing, and what still works", () => {
    const m = describeServer("go", st("missing", { tried: ["gopls"] }), false);
    expect(m).toMatchObject({ text: "No language server", retry: true });
    expect(m.title).toContain("never installs");
    expect(describeServer("json", st("missing", { tried: ["vscode-json-language-server"] }), true).text).toBe("Built-in checks");
    expect(describeServer("rust", st("failed", { detail: "it died" }), false)).toMatchObject({ text: "Language server stopped", tone: "err", retry: true });
    const offline = describeServer("rust", st("unavailable", { detail: "The Hub can't be reached" }), false);
    expect(offline.title).toContain("The Hub can't be reached");
    expect(offline.title).not.toContain("start a chat");
    // Nobody holds the branch: a server may exist, just not where this branch is.
    const nowhere = describeServer("rust", st("unavailable", { detail: "No computer holds this branch right now" }), false);
    expect(nowhere).toMatchObject({ text: "Language server unavailable", retry: true });
    expect(nowhere.title).toContain("start a chat or a command");
    expect(describeServer("rust", st("starting", { detail: "Preparing the flake's dev shell" }), false)).toMatchObject({ text: "Language server starting" });
    expect(describeServer("rust", undefined, false).text).toBe("Language server starting");
  });
});
