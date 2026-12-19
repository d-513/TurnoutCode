import { diagnosticCount } from "@codemirror/lint";
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetHubLink } from "../../../api/hub";
import { goToDefinition } from "./client";
import { follow, lspSlot } from "./extension";
import { LspSession } from "./session";
import { LspSessions } from "./sessions";
import { FakeSocket } from "./fakeSocket";

/** A language server behind the socket: answers what the editor asks. */
function serve(sock: FakeSocket, root: string) {
  sock.send = (raw: string) => {
    sock.sent.push(raw);
    const m = JSON.parse(raw) as { id?: number; method?: string; params?: { textDocument?: { uri: string } } };
    const reply = (result: unknown) => queueMicrotask(() => sock.say({ jsonrpc: "2.0", id: m.id, result }));
    switch (m.method) {
      case "initialize":
        return reply({ capabilities: { textDocumentSync: 1, hoverProvider: true, definitionProvider: true } });
      case "textDocument/didOpen":
        return queueMicrotask(() =>
          sock.say({
            jsonrpc: "2.0",
            method: "textDocument/publishDiagnostics",
            params: { uri: m.params!.textDocument!.uri, diagnostics: [{ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 2 } }, severity: 1, message: "bad" }] },
          }),
        );
      case "textDocument/hover":
        return reply({ contents: { kind: "markdown", value: "**fn** <img src=x onerror=alert(1)>" } });
      case "textDocument/definition":
        return reply([{ uri: `file://${root}/src/other.rs`, range: { start: { line: 4, character: 7 }, end: { line: 4, character: 9 } } }]);
    }
  };
}

const tick = () => new Promise((r) => setTimeout(r, 0));
async function until(f: () => boolean) {
  for (let i = 0; i < 100 && !f(); i++) await tick();
  expect(f()).toBe(true);
}

beforeEach(() => {
  FakeSocket.all = [];
  vi.stubGlobal("WebSocket", FakeSocket);
  resetHubLink("online");
});
afterEach(() => vi.unstubAllGlobals());

describe("the editor with a language server", () => {
  it("shows its diagnostics in a read-only file, follows a definition into another file, and lets go when it stops", async () => {
    const root = "/work/app";
    const jumps: unknown[] = [];
    const sessions = new LspSessions("p", "main", (path, at) => jumps.push([path, at]), (s) => new LspSession("p", "main", s, (u) => new FakeSocket(u) as unknown as WebSocket));
    const parent = document.createElement("div");
    document.body.append(parent);
    const view = new EditorView({ parent, state: EditorState.create({ doc: "fn main() {}\n", extensions: [lspSlot.of([]), EditorState.readOnly.of(true)] }) });
    const stop = follow(view, sessions, "src/main.rs", false);
    const sock = FakeSocket.all[0];
    serve(sock, root);
    sock.say({ turnout: "ready", server: "rust", command: "rust-analyzer", root });

    await until(() => diagnosticCount(view.state) === 1);
    const opened = sock.sent.map((s) => JSON.parse(s)).find((m) => m.method === "textDocument/didOpen");
    expect(opened.params.textDocument).toMatchObject({ uri: "file:///work/app/src/main.rs", languageId: "rust", text: "fn main() {}\n" });
    expect(sock.sent.map((s) => JSON.parse(s).method)).toContain("initialize");

    view.dispatch({ selection: { anchor: 3 } });
    expect(goToDefinition(view)).toBe(true);
    await until(() => jumps.length === 1);
    expect(jumps[0]).toEqual(["src/other.rs", { line: 5, from: 7, to: 9 }]);

    // The server stops: the editor lets go of it, and a closed file is not an error.
    sock.say({ turnout: "failed", server: "rust", detail: "it died" });
    await until(() => diagnosticCount(view.state) === 0 || sessions.peek("rust")!.state.get().phase === "failed");
    expect(() => view.destroy()).not.toThrow();
    stop();
  });
});
