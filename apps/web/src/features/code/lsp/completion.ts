// Completion from the language server, the way VS Code shows it: an icon per kind, and beside the list the
// chosen item's signature and documentation, asked for (`completionItem/resolve`) only when it is chosen.
// Accepting an item that the server completes on resolve (TypeScript's auto-imports) adds its extra edits
// once they arrive. Loaded with the editor, never before.
import { insertCompletionText, type Completion, type CompletionResult, type CompletionSource } from "@codemirror/autocomplete";
import { LSPPlugin, serverCompletionSource } from "@codemirror/lsp-client";
import type { ChangeSpec, Text } from "@codemirror/state";
import { iconOfKind } from "./kinds";

type Position = { line: number; character: number };
type Edit = { range: { start: Position; end: Position }; newText: string };
type Markup = string | { kind: "markdown" | "plaintext"; value: string };
export type Item = { label: string; kind?: number; detail?: string; documentation?: Markup; additionalTextEdits?: Edit[]; data?: unknown };
export type List = { items: Item[] };

/** What the client asks the server for besides `@codemirror/lsp-client`'s own. */
export const completionCapabilities = {
  clientCapabilities: { textDocument: { completion: { completionItem: { resolveSupport: { properties: ["documentation", "additionalTextEdits"] } } } } },
};

/** The client's half: the last completion list the server sent, and a way to ask about one item. */
export type Completions = {
  /** Taken (and forgotten) by the source right after the list arrived. */
  take(): List | null;
  canResolve(): boolean;
  resolve(item: Item): Promise<Item>;
};

/** Lists as servers send them: an array or `{ items }`. */
export const listOf = (r: unknown): List | null => (Array.isArray(r) ? { items: r as Item[] } : r && typeof r === "object" && Array.isArray((r as List).items) ? (r as List) : null);

/** The documentation pane of an item: its signature as code, then its documentation. `null`: nothing to show. */
export function infoDom(render: (doc: Markup) => string, languageId: string, detail: string | undefined, doc: Markup | undefined): HTMLElement | null {
  const text = typeof doc === "string" ? doc : doc?.value;
  if (!detail?.trim() && !text?.trim()) return null;
  const box = document.createElement("div");
  box.className = "cm-lsp-completion-info";
  if (detail?.trim()) {
    const head = box.appendChild(document.createElement("div"));
    head.className = "cm-lsp-completion-detail cm-lsp-documentation";
    head.innerHTML = render({ kind: "markdown", value: "```" + languageId + "\n" + detail.trim() + "\n```" });
  }
  if (doc && text?.trim()) {
    const body = box.appendChild(document.createElement("div"));
    body.className = "cm-lsp-documentation";
    body.innerHTML = render(doc);
  }
  return box;
}

/** Offsets of `edits` in `doc`, or `null` if one is not inside it. */
function offsets(doc: Text, edits: Edit[]): { from: number; to: number; insert: string }[] | null {
  const at = (p: Position) => (p.line < doc.lines ? Math.min(doc.line(p.line + 1).from + p.character, doc.line(p.line + 1).to) : null);
  const out = [];
  for (const e of edits) {
    const from = at(e.range.start);
    const to = at(e.range.end);
    if (from === null || to === null) return null;
    out.push({ from, to, insert: e.newText });
  }
  return out;
}

type Apply = NonNullable<Completion["apply"]>;

/**
 * Apply `apply` now, and when the server has said more about the item, its extra edits too: only those
 * before where the completion went (imports), which typing at the completion never moves.
 */
export function applyThenResolve(apply: Apply, resolved: () => Promise<Item>): Apply {
  return (view, completion, from, to) => {
    const before = view.state.doc;
    if (typeof apply === "string") view.dispatch(insertCompletionText(view.state, apply, from, to));
    else apply(view, completion, from, to);
    void resolved().then(
      (item) => {
        const edits = item.additionalTextEdits?.length ? offsets(before, item.additionalTextEdits) : null;
        if (!edits || edits.some((e) => e.to > from)) return;
        // Untouched since: everything before the completion is as it was.
        if (view.state.doc.sliceString(0, from) !== before.sliceString(0, from)) return;
        view.dispatch({ changes: edits satisfies ChangeSpec, userEvent: "input.complete" });
      },
      () => {},
    );
  };
}

/** Give the options `@codemirror/lsp-client` made from `list` their icons, documentation and late edits. */
export function decorate(result: CompletionResult, list: List, completions: Completions, render: (doc: Markup) => string, languageId: string): CompletionResult {
  const { items } = list;
  // The library makes one option per item, in order. Anything else: leave it as it is.
  if (items.length !== result.options.length) return result;
  const canResolve = completions.canResolve();
  const options = result.options.map((o, i) => {
    const item = items[i];
    if ((o.displayLabel ?? o.label) !== item.label) return o;
    const out: Completion = { ...o, type: iconOfKind(item.kind) ?? o.type };
    let asked: Promise<Item> | null = null;
    const full = () => (asked ??= canResolve ? completions.resolve(item).then((r) => ({ ...item, ...r }), () => item) : Promise.resolve(item));
    out.info = item.documentation || !canResolve ? () => infoDom(render, languageId, item.detail, item.documentation) : () => full().then((r) => infoDom(render, languageId, r.detail, r.documentation));
    if (canResolve && !item.additionalTextEdits) out.apply = applyThenResolve(o.apply ?? o.label, full);
    return out;
  });
  return { ...result, options };
}

/** The server's completions, decorated. */
export function richCompletionSource(completions: Completions): CompletionSource {
  return async (cx) => {
    const got = await serverCompletionSource(cx);
    const list = completions.take();
    const plugin = cx.view && LSPPlugin.get(cx.view);
    if (!got || !list || !plugin) return got;
    const languageId = plugin.client.workspace.getFile(plugin.uri)?.languageId ?? "";
    return decorate(got, list, completions, (doc) => plugin.docToHTML(doc), languageId);
  };
}
