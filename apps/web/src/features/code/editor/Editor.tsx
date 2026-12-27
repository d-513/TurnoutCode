// One CodeMirror for all file tabs: switching tabs swaps its state, so undo, cursor and scroll
// position stay with the file. Loaded only when the first file is opened.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { indentLess, indentMore, redo, selectAll, undo } from "@codemirror/commands";
import { diagnosticCount, openLintPanel, setDiagnosticsEffect } from "@codemirror/lint";
import { closeSearchPanel, openSearchPanel } from "@codemirror/search";
import { EditorSelection, EditorState, StateEffect, StateField } from "@codemirror/state";
import { Decoration, EditorView, scrollPastEnd } from "@codemirror/view";
import { copyText } from "../../../lib/clipboard";
import { notify } from "../../../store/app";
import { keys } from "../keys";
import { effectiveWrap, setLayout, useCodeLayout } from "../layout";
import { ContextMenu, useContextMenu, type Action } from "../parts";
import {
  lspCapabilities,
  runFindReferences,
  runFormatDocument,
  runGoToDefinition,
  runGoToImplementation,
  runGoToTypeDefinition,
  runRenameSymbol,
} from "../lsp/client";
import { follow, lspLook, lspSlot, withoutServer } from "../lsp/extension";
import type { LspSessions } from "../lsp/sessions";
import { conflictView, nextConflict } from "./conflictView";
import { changeMarks, setCommitted } from "./marks";
import { baseSetup, cursorOf, External, fitTo, isWrapped, setAccess, setWrapping, textChange, type Cursor, type Fit } from "./setup";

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
  /** Explicit word-wrap override; `undefined` follows the persisted code layout (auto: prose wraps, code doesn't). */
  wrap?: boolean;
  onToggleWrap?: (next: boolean) => void;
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
type Handlers = Pick<EditorProps, "onChange" | "onCursor" | "onShowDiff"> & { onToggleWrap: (next: boolean) => void };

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

function selectedText(state: EditorState): string {
  return state.selection.ranges
    .filter((r) => !r.empty)
    .map((r) => state.sliceDoc(r.from, r.to))
    .join("\n");
}

function buildMenuActions(v: EditorView, readOnly: boolean, onToggleWrap: (next: boolean) => void): Action[] {
  const actions: Action[] = [];
  const caps = lspCapabilities(v);
  if (caps.connected) {
    const lsp: Action[] = [];
    if (caps.definition) lsp.push({ label: "Go to Definition", shortcut: "F12", onSelect: () => { v.focus(); runGoToDefinition(v); } });
    if (caps.typeDefinition) lsp.push({ label: "Go to Type Definition", onSelect: () => { v.focus(); runGoToTypeDefinition(v); } });
    if (caps.implementation) lsp.push({ label: "Go to Implementation", onSelect: () => { v.focus(); runGoToImplementation(v); } });
    if (caps.references) lsp.push({ label: "Find All References", shortcut: keys("Shift+F12"), onSelect: () => { v.focus(); runFindReferences(v); } });
    if (caps.rename) lsp.push({ label: "Rename Symbol", shortcut: "F2", disabled: readOnly, onSelect: () => { v.focus(); runRenameSymbol(v); } });
    if (caps.format) lsp.push({ label: "Format Document", shortcut: keys("Shift+Alt+F"), disabled: readOnly, onSelect: () => { v.focus(); runFormatDocument(v); } });
    if (lsp.length) actions.push(...lsp, "separator");
  }

  actions.push(
    {
      label: "Cut",
      shortcut: keys("Mod+X"),
      disabled: readOnly,
      onSelect: () => {
        if (v.state.readOnly) return;
        const hasSelection = v.state.selection.ranges.some((r) => !r.empty);
        const content = hasSelection ? selectedText(v.state) : `${v.state.doc.lineAt(v.state.selection.main.head).text}\n`;
        void copyText(content).then((ok) => {
          if (!ok) return notify("error", "This browser doesn't allow copying here");
          if (hasSelection) {
            v.dispatch(v.state.replaceSelection(""), { userEvent: "delete.cut" });
          } else {
            const line = v.state.doc.lineAt(v.state.selection.main.head);
            const to = line.number < v.state.doc.lines ? line.to + 1 : line.to;
            const from = line.number === v.state.doc.lines && line.from > 0 ? line.from - 1 : line.from;
            v.dispatch({ changes: { from, to }, userEvent: "delete.cut" });
          }
          v.focus();
        });
      },
    },
    {
      label: "Copy",
      shortcut: keys("Mod+C"),
      onSelect: () => {
        const content = selectedText(v.state) || v.state.doc.lineAt(v.state.selection.main.head).text;
        void copyText(content).then((ok) => ok || notify("error", "This browser doesn't allow copying here"));
        v.focus();
      },
    },
    {
      label: "Paste",
      shortcut: keys("Mod+V"),
      disabled: readOnly,
      onSelect: () => {
        if (v.state.readOnly) return;
        if (!navigator.clipboard?.readText) {
          notify("warn", `Use ${keys("Mod+V")} to paste in this browser`);
          v.focus();
          return;
        }
        void navigator.clipboard.readText().then(
          (clip) => {
            if (!v.state.readOnly && clip) v.dispatch(v.state.replaceSelection(clip), { scrollIntoView: true, userEvent: "input.paste" });
            v.focus();
          },
          () => {
            notify("warn", `Use ${keys("Mod+V")} to paste in this browser`);
            v.focus();
          },
        );
      },
    },
    {
      label: "Select All",
      shortcut: keys("Mod+A"),
      onSelect: () => {
        selectAll(v);
        v.focus();
      },
    },
    "separator",
    {
      label: "Find…",
      shortcut: keys("Mod+F"),
      onSelect: () => {
        v.focus();
        openSearchPanel(v);
      },
    },
    {
      label: "Toggle Word Wrap",
      shortcut: keys("Alt+Z"),
      onSelect: () => {
        const next = !isWrapped(v.state);
        v.dispatch({ effects: setWrapping(next) });
        onToggleWrap(next);
        v.focus();
      },
    },
  );

  if (diagnosticCount(v.state) > 0) {
    actions.push({
      label: "Show Problems",
      shortcut: keys("Mod+Shift+M"),
      onSelect: () => {
        v.focus();
        openLintPanel(v);
      },
    });
  }

  return actions;
}

export default function Editor(p: EditorProps) {
  const { views, id, path, text, touch } = p;
  const layout = useCodeLayout();
  const wrap = p.wrap !== undefined ? p.wrap : layout.wrap;
  const onToggleWrap = p.onToggleWrap ?? ((next: boolean) => setLayout({ wrap: next }));
  const parent = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const shown = useRef<{ id: string; fit: Fit } | null>(null);
  const [menu, setMenu] = useState<{ at: { x: number; y: number }; actions: Action[] } | null>(null);
  const handlers = (views.get(":handlers") ?? views.set(":handlers", { current: { ...p, onToggleWrap } }).get(":handlers")) as { current: Handlers };
  useLayoutEffect(() => {
    handlers.current = { ...p, onToggleWrap };
  });

  const extensions = () => [
    baseSetup(touch, true, (next) => handlers.current.onToggleWrap(next)),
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
    setMenu(null);
    const kept = views.get(id) as Kept | undefined;
    const late = (effect: StateEffect<unknown> | null) => {
      if (effect && shown.current?.id === id) view.current?.dispatch({ effects: effect });
    };
    v.setState(kept?.state ?? EditorState.create({ doc: text, extensions: extensions() }));
    const { fit, effects } = fitTo(path, v.state.doc.toString(), late, wrap);
    shown.current = { id, fit: kept?.fit ?? fit };
    v.dispatch({ effects: [...effects, setAccess(p.readOnly, p.typing)] });
    if (kept) v.dispatch({ effects: kept.scroll });
    p.onFit(shown.current.fit);
    p.onCursor(cursorOf(v.state));
  }, [id]);

  useLayoutEffect(() => {
    const v = view.current!;
    const shouldWrap = effectiveWrap(wrap, path);
    if (isWrapped(v.state) !== shouldWrap) v.dispatch({ effects: setWrapping(shouldWrap) });
  }, [id, path, wrap]);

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

  const contextBind = useContextMenu((at) => {
    const v = view.current;
    if (!v) return;
    const pos = v.posAtCoords({ x: at.x, y: at.y });
    if (pos !== null) {
      const inside = v.state.selection.ranges.some((r) => pos >= r.from && pos <= r.to);
      if (!inside) v.dispatch({ selection: EditorSelection.cursor(pos) });
    }
    setMenu({ at, actions: buildMenuActions(v, p.readOnly, handlers.current.onToggleWrap) });
  });

  const editorEvents = touch
    ? {}
    : {
        ...contextBind,
        onContextMenu: (e: React.MouseEvent) => {
          if (e.target instanceof Element && e.target.closest(".cm-panels, .cm-tooltip")) return;
          contextBind.onContextMenu(e);
        },
      };

  return (
    <>
      <div ref={parent} className="code-editor min-h-0 flex-1" data-testid="editor" {...editorEvents} />
      {menu ? <ContextMenu at={menu.at} label="Editor actions" actions={menu.actions} onClose={() => setMenu(null)} /> : null}
    </>
  );
}
