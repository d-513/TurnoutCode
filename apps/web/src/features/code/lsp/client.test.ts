import { CompletionContext, type Completion } from "@codemirror/autocomplete";
import { diagnosticCount } from "@codemirror/lint";
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetHubLink } from "../../../api/hub";
import {
  goToDefinition,
  lspCapabilities,
  runFindReferences,
  runGoToImplementation,
  runGoToTypeDefinition,
  runRenameSymbol,
} from "./client";
import { richCompletionSource, type Completions } from "./completion";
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
        return reply({
          capabilities: {
            textDocumentSync: 1,
            hoverProvider: true,
            definitionProvider: true,
            typeDefinitionProvider: true,
            implementationProvider: true,
            referencesProvider: true,
            renameProvider: true,
            documentFormattingProvider: true,
            completionProvider: { resolveProvider: true },
          },
        });
      case "textDocument/completion":
        return reply({
          isIncomplete: false,
          items: [
            { label: "push_str", kind: 2, detail: "fn(&mut self, &str)", data: 1 },
            { label: "Rc", kind: 22, documentation: "Shared.", data: 2 },
          ],
        });
      case "completionItem/resolve": {
        const item = (m as unknown as { params: { data: number } }).params;
        return reply({ ...item, documentation: { kind: "markdown", value: "Appends **a string**. <img src=x onerror=alert(1)>" }, additionalTextEdits: [{ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } }, newText: "use std::x;\n" }] });
      }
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
      case "textDocument/typeDefinition":
        return reply([{ uri: `file://${root}/src/types.rs`, range: { start: { line: 1, character: 2 }, end: { line: 1, character: 6 } } }]);
      case "textDocument/implementation":
        return reply([{ uri: `file://${root}/src/impl.rs`, range: { start: { line: 2, character: 0 }, end: { line: 2, character: 4 } } }]);
      case "textDocument/references":
        return reply([
          { uri: `file://${root}/src/main.rs`, range: { start: { line: 0, character: 3 }, end: { line: 0, character: 7 } } },
        ]);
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

  it("completes with icons, documentation asked for when an item is chosen, and the edits that come with it", async () => {
    const root = "/work/app";
    const sessions = new LspSessions("p", "main", () => {}, (s) => new LspSession("p", "main", s, (u) => new FakeSocket(u) as unknown as WebSocket));
    const parent = document.createElement("div");
    document.body.append(parent);
    const doc = "fn main() {\n  s.pu\n}\n";
    const view = new EditorView({ parent, state: EditorState.create({ doc, extensions: [lspSlot.of([])] }) });
    const stop = follow(view, sessions, "src/main.rs", false);
    const sock = FakeSocket.all[0];
    serve(sock, root);
    sock.say({ turnout: "ready", server: "rust", command: "rust-analyzer", root });
    await until(() => sock.sent.some((m) => m.includes("didOpen")));

    const built = sessions.peek("rust")!.built as { client: { completion: Completions } };
    const pos = doc.indexOf("pu") + 2;
    const got = await richCompletionSource(built.client.completion)(new CompletionContext(view.state, pos, true, view));
    expect(got).not.toBeNull();
    const [push, rc] = got!.options as Completion[];
    expect(push).toMatchObject({ label: "push_str", type: "method", detail: "fn(&mut self, &str)" });
    expect(rc.type).toBe("struct");

    // Documentation it came with is shown at once; the rest is asked for, and is sanitized.
    const now = (rc.info as (c: Completion) => HTMLElement)(rc);
    expect(now.textContent).toContain("Shared.");
    const later = await (push.info as (c: Completion) => Promise<HTMLElement>)(push);
    expect(later.querySelector(".cm-lsp-completion-detail")!.textContent).toContain("fn(&mut self, &str)");
    expect(later.innerHTML).toContain("<strong>a string</strong>");
    expect(later.innerHTML).not.toContain("onerror");

    // Accepting inserts at once; the import the server adds on resolve follows.
    (push.apply as (v: EditorView, c: Completion, from: number, to: number) => void)(view, push, got!.from, pos);
    expect(view.state.doc.line(2).text).toBe("  s.push_str");
    await until(() => view.state.doc.line(1).text === "use std::x;");
    expect(view.state.doc.line(3).text).toBe("  s.push_str");
    view.destroy();
    stop();
  });

  it("exposes capabilities, navigates type/impl, finds references, and guards rename when read-only", async () => {
    const root = "/work/app";
    const jumps: unknown[] = [];
    const sessions = new LspSessions("p", "main", (path, at) => jumps.push([path, at]), (s) => new LspSession("p", "main", s, (u) => new FakeSocket(u) as unknown as WebSocket));
    const parent = document.createElement("div");
    document.body.append(parent);
    const view = new EditorView({ parent, state: EditorState.create({ doc: "fn main() {}\n", extensions: [lspSlot.of([])] }) });
    const stop = follow(view, sessions, "src/main.rs", false);
    const sock = FakeSocket.all[0];
    serve(sock, root);
    sock.say({ turnout: "ready", server: "rust", command: "rust-analyzer", root });
    await until(() => lspCapabilities(view).connected);

    expect(lspCapabilities(view)).toEqual({
      connected: true,
      definition: true,
      typeDefinition: true,
      implementation: true,
      references: true,
      rename: true,
      format: true,
    });

    view.dispatch({ selection: { anchor: 4 } });
    expect(runGoToTypeDefinition(view)).toBe(true);
    await until(() => jumps.length === 1);
    expect(jumps[0]).toEqual(["src/types.rs", { line: 2, from: 2, to: 6 }]);

    expect(runGoToImplementation(view)).toBe(true);
    await until(() => jumps.length === 2);
    expect(jumps[1]).toEqual(["src/impl.rs", { line: 3, from: 0, to: 4 }]);

    expect(runFindReferences(view)).toBe(true);
    await until(() => !!parent.querySelector(".cm-lsp-reference-panel"));
    expect(parent.querySelector(".cm-lsp-reference-panel")?.textContent).toContain("main");

    // Editable rename opens the rename panel; read-only view blocks rename.
    expect(runRenameSymbol(view)).toBe(true);
    expect(parent.querySelector(".cm-lsp-rename-panel")).not.toBeNull();

    const roParent = document.createElement("div");
    document.body.append(roParent);
    const roView = new EditorView({ parent: roParent, state: EditorState.create({ doc: "fn main() {}\n", extensions: [lspSlot.of([]), EditorState.readOnly.of(true)] }) });
    const stopRo = follow(roView, sessions, "src/main.rs", false);
    roView.dispatch({ selection: { anchor: 4 } });
    expect(runRenameSymbol(roView)).toBe(false);

    roView.destroy();
    stopRo();
    view.destroy();
    stop();
  });
});
