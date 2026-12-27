// The language-server client of the editor: `@codemirror/lsp-client` on a session's transport, with a
// workspace that is the Code page's (jumps open tabs, one editor shows one file at a time). Loaded with
// the editor, never before.
import { autocompletion } from "@codemirror/autocomplete";
import { LanguageDescription } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { lintGutter } from "@codemirror/lint";
import {
  LSPClient,
  LSPPlugin,
  Workspace,
  findReferences,
  findReferencesKeymap,
  formatDocument,
  hoverTooltips,
  renameKeymap,
  renameSymbol,
  serverDiagnostics,
  signatureHelp,
  type WorkspaceFile,
} from "@codemirror/lsp-client";
import { ChangeSet, type Extension, type Text } from "@codemirror/state";
import { EditorView, keymap, type Command } from "@codemirror/view";
import { isMac } from "../../../lib/tauri";
import { completionCapabilities, listOf, richCompletionSource, type Completions, type Item, type List } from "./completion";
import { lspFile } from "./servers";
import { sanitizeHTML } from "./sanitize";
import type { LspSession } from "./session";
import type { LspSessions } from "./sessions";
import { fileUri, relativeTo, rootUri } from "./uri";

type Position = { line: number; character: number };
type Range = { start: Position; end: Position };
type Place = { uri: string; range: Range } | { targetUri: string; targetSelectionRange: Range };

type Open = WorkspaceFile & { view: EditorView };

/** The branch's files, as a language server sees them: what is open in the editor, as it is typed. */
class BranchWorkspace extends Workspace {
  files: Open[] = [];
  private versions: Record<string, number> = Object.create(null);
  private waiting = new Map<string, ((view: EditorView | null) => void)[]>();

  constructor(
    client: LSPClient,
    readonly root: string,
    private sessions: LspSessions,
  ) {
    super(client);
  }

  private next(uri: string) {
    return (this.versions[uri] = (this.versions[uri] ?? -1) + 1);
  }

  syncFiles() {
    const out: { file: WorkspaceFile; prevDoc: Text; changes: ChangeSet }[] = [];
    for (const file of this.files) {
      const plugin = LSPPlugin.get(file.view);
      if (!plugin || plugin.unsyncedChanges.empty) continue;
      out.push({ file, prevDoc: file.doc, changes: plugin.unsyncedChanges });
      file.doc = file.view.state.doc;
      file.version = this.next(file.uri);
      plugin.clear();
    }
    return out;
  }

  openFile(uri: string, languageId: string, view: EditorView) {
    if (this.getFile(uri)) this.closeFile(uri);
    const file: Open = { uri, languageId, version: this.next(uri), doc: view.state.doc, view, getView: () => view };
    this.files.push(file);
    this.client.didOpen(file);
    const waiters = this.waiting.get(uri);
    if (waiters) {
      this.waiting.delete(uri);
      waiters.forEach((resolve) => resolve(view));
    }
  }

  closeFile(uri: string) {
    if (!this.getFile(uri)) return;
    this.files = this.files.filter((f) => f.uri !== uri);
    this.client.didClose(uri);
  }

  disconnected() {
    for (const waiters of this.waiting.values()) waiters.forEach((resolve) => resolve(null));
    this.waiting.clear();
  }

  /** Put `uri` in front of the user and return its active view, or `null` if it isn't in this branch. */
  displayFile(uri: string): Promise<EditorView | null> {
    const open = this.getFile(uri);
    if (open) return Promise.resolve(open.getView());
    const path = relativeTo(this.root, uri);
    if (path === null) return Promise.resolve(null);
    this.sessions.openFile(path);
    return new Promise((resolve) => {
      const done = (v: EditorView | null) => {
        clearTimeout(timer);
        const cur = this.waiting.get(uri);
        if (cur) {
          const rest = cur.filter((f) => f !== done);
          if (rest.length) this.waiting.set(uri, rest);
          else this.waiting.delete(uri);
        }
        resolve(v);
      };
      const timer = setTimeout(() => done(null), 5000);
      const list = this.waiting.get(uri) ?? [];
      list.push(done);
      this.waiting.set(uri, list);
    });
  }

  /** Another window closed what this one still shows: the server needs this one's text. */
  reopen(uri: string) {
    const file = this.files.find((f) => f.uri === uri);
    if (!file) return;
    LSPPlugin.get(file.view)?.clear();
    file.doc = file.view.state.doc;
    file.version = this.next(uri);
    this.client.didOpen(file);
  }

  /** Show a place of the branch in the workbench. `false`: it is somewhere else. */
  show(uri: string, range: Range): boolean {
    const path = relativeTo(this.root, uri);
    if (path === null) return false;
    const { start, end } = range;
    this.sessions.openFile(path, { line: start.line + 1, from: start.character, to: end.line === start.line ? end.character : start.character });
    return true;
  }
}

/** A client that keeps the last completion list for `completion.ts`, which needs the items as the server sent them. */
class TurnoutClient extends LSPClient {
  private completions: List | null = null;
  readonly completion: Completions = {
    take: () => {
      const l = this.completions;
      this.completions = null;
      return l;
    },
    canResolve: () => !!(this.serverCapabilities?.completionProvider as { resolveProvider?: boolean } | undefined)?.resolveProvider,
    resolve: (item) => this.request<Item, Item>("completionItem/resolve", item),
  };

  request<Params, Result>(method: string, params: Params): Promise<Result> {
    const answer = super.request<Params, Result>(method, params);
    // Runs before the library's own `then`, so the source finds the list right after.
    if (method === "textDocument/completion") void answer.then((r) => (this.completions = listOf(r)), () => {});
    return answer;
  }
}

/** Names servers give code blocks that CodeMirror calls something else. */
const FENCE: Record<string, string> = { typescriptreact: "tsx", javascriptreact: "jsx", shellscript: "shell", jsonc: "json" };

type Built = { epoch: number; client: TurnoutClient; workspace: BranchWorkspace };

/** What the server the session reaches is asked for the editors of this device. */
export function clientFor(session: LspSession, sessions: LspSessions, touch: boolean): Built | null {
  const st = session.state.get();
  if (st.phase !== "ready" || !st.root) return null;
  const old = session.built as Built | null;
  if (old?.epoch === st.epoch) return old;
  old?.client.disconnect();
  const root = st.root;
  const client = new TurnoutClient({
    rootUri: rootUri(root),
    // The first answer of a server that is still reading the project can take a while.
    timeout: 15_000,
    sanitizeHTML,
    highlightLanguage: (name) => LanguageDescription.matchLanguageName(languages, FENCE[name] ?? name, true)?.support?.language ?? null,
    workspace: (c) => new BranchWorkspace(c, root, sessions),
    // Completion and signatures are a keyboard's; hover and diagnostics are for everybody.
    extensions: [
      completionCapabilities,
      touch ? [] : signatureHelp(),
      hoverTooltips({ hoverTime: 350 }),
      serverDiagnostics(),
    ],
  });
  const built: Built = { epoch: st.epoch, client, workspace: client.workspace as BranchWorkspace };
  session.built = built;
  session.reopen = (uri) => built.workspace.reopen(uri);
  client.connect(session.transport);
  return built;
}

/** Completion from the server, in place of the file's words. */
function completion(built: Built, touch: boolean): Extension {
  return touch ? [] : autocompletion({ override: [richCompletionSource(built.client.completion)] });
}

type NavCapability = "definitionProvider" | "typeDefinitionProvider" | "implementationProvider";

function goToLocation(method: string, capability: NavCapability, label: string): Command {
  return (view) => {
    const plugin = LSPPlugin.get(view);
    const caps = plugin?.client.serverCapabilities;
    if (!plugin || (caps && !caps[capability])) return false;
    const workspace = plugin.client.workspace as BranchWorkspace;
    plugin.client.sync();
    void plugin.client.withMapping((mapping) =>
      plugin.client
        .request<unknown, Place | Place[] | null>(method, { textDocument: { uri: plugin.uri }, position: plugin.toPosition(view.state.selection.main.head) })
        .then(
          (found) => {
            const place = Array.isArray(found) ? found[0] : found;
            if (!place) return plugin.reportError("Nothing to go to", new Error(`The server knows no ${label} here`));
            const uri = "targetUri" in place ? place.targetUri : place.uri;
            const range = "targetSelectionRange" in place ? place.targetSelectionRange : place.range;
            if (uri === plugin.uri) {
              const at = mapping.mapPosition(uri, range.start);
              view.dispatch({ selection: { anchor: at }, effects: EditorView.scrollIntoView(at, { y: "center" }), userEvent: "select.definition" });
            } else if (!workspace.show(uri, range)) {
              plugin.reportError("Not in this branch", new Error(uri.replace(/^file:\/\//, "")));
            }
          },
          (e) => plugin.reportError(`Go to ${label} failed`, e),
        ),
    );
    return true;
  };
}

/** F12: go to where the symbol is defined, in this file or another tab of the workbench. */
export const goToDefinition: Command = goToLocation("textDocument/definition", "definitionProvider", "definition");
export const runGoToDefinition = goToDefinition;
export const runGoToTypeDefinition: Command = goToLocation("textDocument/typeDefinition", "typeDefinitionProvider", "type definition");
export const runGoToImplementation: Command = goToLocation("textDocument/implementation", "implementationProvider", "implementation");
export const runFindReferences: Command = (view) => findReferences(view);
export const runRenameSymbol: Command = (view) => !view.state.readOnly && renameSymbol(view);
export const runFormatDocument: Command = (view) => !view.state.readOnly && formatDocument(view);

export type LspCapabilities = {
  connected: boolean;
  definition: boolean;
  typeDefinition: boolean;
  implementation: boolean;
  references: boolean;
  rename: boolean;
  format: boolean;
};

/** What the connected language server supports for `view`, for context menus and commands. */
export function lspCapabilities(view: EditorView): LspCapabilities {
  const plugin = LSPPlugin.get(view);
  const caps = plugin?.client.serverCapabilities;
  if (!plugin || !caps) {
    return { connected: false, definition: false, typeDefinition: false, implementation: false, references: false, rename: false, format: false };
  }
  return {
    connected: true,
    definition: !!caps.definitionProvider,
    typeDefinition: !!caps.typeDefinitionProvider,
    implementation: !!caps.implementationProvider,
    references: !!caps.referencesProvider,
    rename: !!caps.renameProvider,
    format: !!caps.documentFormattingProvider,
  };
}

const guardedRenameKeymap = renameKeymap.map((binding) => ({ ...binding, run: runRenameSymbol }));

const places = (touch: boolean): Extension => [
  keymap.of([
    { key: "F12", run: goToDefinition, preventDefault: true },
    ...findReferencesKeymap,
    ...guardedRenameKeymap,
    { key: "Shift-Alt-f", run: runFormatDocument, preventDefault: true },
  ]),
  touch
    ? []
    : EditorView.domEventHandlers({
        // Ctrl-click (Cmd-click on a Mac) follows a name.
        mousedown(e, view) {
          if (e.button !== 0 || !(isMac() ? e.metaKey : e.ctrlKey)) return false;
          const at = view.posAtCoords({ x: e.clientX, y: e.clientY });
          if (at === null) return false;
          view.dispatch({ selection: { anchor: at } });
          e.preventDefault();
          return goToDefinition(view);
        },
      }),
];

/** What makes an editor a client of the session's server, or `null` while there is none to talk to. */
export function serverFeatures(session: LspSession, sessions: LspSessions, path: string, touch: boolean): Extension | null {
  const file = lspFile(path);
  const built = file && clientFor(session, sessions, touch);
  if (!file || !built) return null;
  return [built.client.plugin(fileUri(built.workspace.root, path), file.languageId), completion(built, touch), lintGutter(), places(touch)];
}
