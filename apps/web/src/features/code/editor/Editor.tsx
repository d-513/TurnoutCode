// One CodeMirror for all file tabs: switching tabs swaps its state, so undo, cursor and scroll
// position stay with the file. Loaded only when the first file is opened.
import { useEffect, useLayoutEffect, useRef } from "react";
import { indentLess, indentMore, redo, undo } from "@codemirror/commands";
import { openLintPanel, setDiagnosticsEffect } from "@codemirror/lint";
import { closeSearchPanel, openSearchPanel } from "@codemirror/search";
import { EditorSelection, EditorState, StateEffect, StateField } from "@codemirror/state";
import { Decoration, EditorView, scrollPastEnd } from "@codemirror/view";
import { conflictView, nextConflict } from "./conflictView";
import { follow, lspLook, lspSlot, withoutServer } from "../lsp/extension";
import type { LspSessions } from "../lsp/sessions";
import { changeMarks, setCommitted } from "./marks";
import { baseSetup, cursorOf, External, fitTo, setAccess, textChange, type Cursor, type Fit } from "./setup";

export type EditorCommand = "undo" | "redo" | "indent" | "outdent" | "find" | "nextConflict" | "problems";

export type EditorProps = {
  /** Where states of tabs that aren't shown are kept; outlives this component. */
  views: Map<string, unknown>;
  id: string;
  path: string;
  text: string;
  readOnly: boolean;
  /** Phones read first: no keyboard until Edit is pressed. */
  typing: boolean;
  touch: boolean;
  /** The committed text, to mark what differs. `null`: nothing to compare with. */
  committed: string | null;
  reveal: { line: number; from?: number; to?: number; n: number } | null;
  /** Goes up when the editor should get the keyboard. */
  focus: number;
  /** The branch's language servers, for a file of the branch; `null`: none (a file on origin). */
  lsp?: LspSessions | null;
  onChange: (text: string) => void;
  onCursor: (c: Cursor) => void;
  onFit: (f: Fit) => void;
  onShowDiff: () => void;
  commands?: React.RefObject<((c: EditorCommand) => void) | null>;
};

type Kept = { state: EditorState; scroll: StateEffect<unknown>; fit: Fit };
/** What the extensions call. Shared by all kept states, so it lives with them. */
type Handlers = Pick<EditorProps, "onChange" | "onCursor" | "onShowDiff">;

/** The place a search result or link pointed at, until the next key. */
const setFound = StateEffect.define<{ from: number; to: number } | null>();
const found = StateField.define({
  create: () => Decoration.none,
  update(v, tr) {
    for (const e of tr.effects) if (e.is(setFound)) return e.value && e.value.to > e.value.from ? Decoration.set([Decoration.mark({ class: "cm-found" }).range(e.value.from, e.value.to)]) : Decoration.none;
    return tr.docChanged || (tr.selection && !tr.annotation(External)) ? Decoration.none : v;
  },
  provide: (f) => EditorView.decorations.from(f),
});

const COMMANDS: Record<EditorCommand, (v: EditorView) => unknown> = { undo, redo, indent: indentMore, outdent: indentLess, find: openSearchPanel, nextConflict, problems: openLintPanel };

export default function Editor(p: EditorProps) {
  const { views, id, path, text, touch } = p;
  const parent = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const shown = useRef<{ id: string; fit: Fit } | null>(null);
  const handlers = (views.get(":handlers") ?? views.set(":handlers", { current: p }).get(":handlers")) as { current: Handlers };
  useLayoutEffect(() => {
    handlers.current = p;
  });

  const extensions = () => [
    baseSetup(touch),
    touch ? [] : scrollPastEnd(),
    changeMarks(() => handlers.current.onShowDiff()),
    conflictView,
    found,
    lspSlot.of([]),
    lspLook,
    EditorView.updateListener.of((u) => {
      if (u.docChanged && !u.transactions.some((t) => t.annotation(External))) handlers.current.onChange(u.state.doc.toString());
      if (u.docChanged || u.selectionSet || u.transactions.some((t) => t.effects.some((e) => e.is(setDiagnosticsEffect)))) handlers.current.onCursor(cursorOf(u.state));
    }),
  ];

  const put = () => {
    const v = view.current;
    if (!v || !shown.current) return;
    closeSearchPanel(v);
    views.set(shown.current.id, { state: withoutServer(v.state), scroll: v.scrollSnapshot(), fit: shown.current.fit } satisfies Kept);
  };

  useLayoutEffect(() => {
    const v = new EditorView({ parent: parent.current! });
    view.current = v;
    if (p.commands) p.commands.current = (c) => void COMMANDS[c](v);
    return () => {
      put();
      if (p.commands) p.commands.current = null;
      v.destroy();
      view.current = null;
      shown.current = null;
    };
  }, []);

  // Another tab.
  useLayoutEffect(() => {
    const v = view.current!;
    put();
    const kept = views.get(id) as Kept | undefined;
    const late = (effect: StateEffect<unknown> | null) => {
      if (effect && shown.current?.id === id) view.current?.dispatch({ effects: effect });
    };
    v.setState(kept?.state ?? EditorState.create({ doc: text, extensions: extensions() }));
    const { fit, effects } = fitTo(path, v.state.doc.toString(), late);
    shown.current = { id, fit: kept?.fit ?? fit };
    v.dispatch({ effects: [...effects, setAccess(p.readOnly, p.typing)] });
    if (kept) v.dispatch({ effects: kept.scroll });
    p.onFit(shown.current.fit);
    p.onCursor(cursorOf(v.state));
  }, [id]);

  useLayoutEffect(() => {
    const v = view.current!;
    if (v.state.readOnly !== p.readOnly || v.state.facet(EditorView.editable) !== p.typing) v.dispatch({ effects: setAccess(p.readOnly, p.typing) });
    if (touch && p.typing) v.focus();
  }, [id, p.readOnly, p.typing]);

  useLayoutEffect(() => {
    const v = view.current!;
    const changes = textChange(v.state, text);
    // Taking somebody's version can be undone like any other edit.
    if (changes) v.dispatch({ changes, annotations: External.of(true) });
  }, [id, text]);

  // Language features: the server's while one answers, else the built-in checks of small languages.
  useEffect(() => follow(view.current!, p.lsp ?? null, path, touch), [id, path, p.lsp]);

  useEffect(() => {
    view.current!.dispatch({ effects: setCommitted.of(p.committed) });
  }, [id, p.committed]);

  // Both are asked for once, but an editor may come and go before it is settled (or is loaded only
  // then), so they count as done when they happened.
  useEffect(() => {
    const r = p.reveal;
    if (!r || r.n === views.get(":revealed")) return;
    const timer = setTimeout(() => {
      const v = view.current!;
      views.set(":revealed", r.n);
      const line = v.state.doc.line(Math.max(1, Math.min(r.line, v.state.doc.lines)));
      const from = Math.min(line.from + (r.from ?? 0), line.to);
      const to = Math.min(line.from + (r.to ?? r.from ?? 0), line.to);
      v.dispatch({ selection: EditorSelection.single(to, from), effects: [setFound.of({ from, to }), EditorView.scrollIntoView(from, { y: "center" })], annotations: External.of(true) });
    });
    return () => clearTimeout(timer);
  }, [id, p.reveal]);

  useEffect(() => {
    if (touch || !p.focus || views.get(":focused") === p.focus) return;
    const timer = setTimeout(() => {
      views.set(":focused", p.focus);
      view.current!.focus();
    });
    return () => clearTimeout(timer);
  }, [id, p.focus]);

  return <div ref={parent} className="code-editor min-h-0 flex-1" data-testid="editor" />;
}
