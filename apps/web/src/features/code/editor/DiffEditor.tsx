// Two versions of a text: next to each other, or as one with the old lines in between. The newer
// side can be edited when `readOnly` is off.
import { useEffect, useLayoutEffect, useRef } from "react";
import { getChunks, goToNextChunk, goToPreviousChunk, MergeView, originalDocChangeEffect, getOriginalDoc, unifiedMergeView } from "@codemirror/merge";
import { Compartment, EditorState, RangeSetBuilder, type Extension } from "@codemirror/state";
import { Decoration, EditorView, GutterMarker, keymap, gutterWidgetClass, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";
import { byLines } from "./lineDiff";
import { baseSetup, cursorOf, External, fitTo, setAccess, textChange, wrapped, type Cursor, type Fit } from "./setup";

export type DiffProps = {
  path: string;
  old: string;
  text: string;
  mode: "split" | "inline";
  readOnly: boolean;
  touch: boolean;
  /** Undo single changes. */
  revert: boolean;
  onChange: (text: string) => void;
  onCursor?: (c: Cursor) => void;
  onFit?: (f: Fit) => void;
  steps?: React.RefObject<((dir: 1 | -1) => void) | null>;
};

const collapseUnchanged = { margin: 3, minSize: 6 };
const diffConfig = byLines({ scanLimit: 2000, timeout: 400 });

const whole = Decoration.line({ class: "cm-whole" });

/** Lines that are new from end to end: the stronger tint of single words would only repeat the line's. */
const wholeLines = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = this.draw(view);
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged || getChunks(u.startState)?.chunks !== getChunks(u.state)?.chunks) this.decorations = this.draw(u.view);
    }
    draw({ state, viewport }: EditorView) {
      const b = new RangeSetBuilder<Decoration>();
      const found = getChunks(state);
      const old = found?.side === "a";
      let last = -1;
      for (const c of found?.chunks ?? []) {
        const base = old ? c.fromA : c.fromB;
        if (base > viewport.to) break;
        for (const change of c.changes) {
          const from = base + (old ? change.fromA : change.fromB);
          const to = Math.min(state.doc.length, base + (old ? change.toA : change.toB), viewport.to);
          for (let at = Math.max(from, viewport.from); at <= to; ) {
            const line = state.doc.lineAt(at);
            if (line.from >= from && line.to <= to && line.length && line.from > last) b.add((last = line.from), line.from, whole);
            at = line.to + 1;
          }
        }
      }
      return b.finish();
    }
  },
  { decorations: (p) => p.decorations },
);

/** Carries the bar of unchanged lines on through the gutter. */
const collapsedNumber = new (class extends GutterMarker {
  elementClass = "cm-collapsed-gutter";
})();

const shared: Extension = [wrapped, wholeLines, gutterWidgetClass.of((_view, widget) => ("lines" in widget ? collapsedNumber : null))];

const inline = new Compartment();

const unified = (original: string, revert: boolean) =>
  unifiedMergeView({
    original,
    collapseUnchanged,
    diffConfig,
    gutter: true,
    mergeControls: revert
      ? (type, action) => {
          if (type === "accept") return document.createElement("span");
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className = "code-undo";
          btn.textContent = "Undo";
          btn.title = "Undo this change";
          btn.onmousedown = action;
          return btn;
        }
      : false,
  });

function revertButton(): HTMLElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "code-revert";
  b.title = "Undo this change";
  b.setAttribute("aria-label", "Undo this change");
  b.innerHTML = `<svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7h8M7.5 3.5 11 7l-3.5 3.5"/></svg>`;
  return b;
}

export default function DiffEditor(p: DiffProps) {
  const parent = useRef<HTMLDivElement>(null);
  const views = useRef<{ a?: EditorView; b: EditorView } | null>(null);
  const now = useRef(p);
  useLayoutEffect(() => {
    now.current = p;
  });

  useLayoutEffect(() => {
    const { path, old, text, mode, touch, revert } = p;
    const el = parent.current!;
    const listener = EditorView.updateListener.of((u) => {
      if (u.docChanged && !u.transactions.some((t) => t.annotation(External))) now.current.onChange(u.state.doc.toString());
      if (u.docChanged || u.selectionSet) now.current.onCursor?.(cursorOf(u.state));
    });
    const steps = keymap.of([{ key: "Alt-F5", run: goToNextChunk, shift: goToPreviousChunk }]);
    const b: Extension = [baseSetup(touch, false), shared, listener, steps];
    let destroy: () => void;
    if (mode === "split") {
      const m = new MergeView({
        a: { doc: old, extensions: [baseSetup(touch, false), shared, EditorState.readOnly.of(true)] },
        b: { doc: text, extensions: b },
        parent: el,
        collapseUnchanged,
        diffConfig,
        gutter: true,
        ...(revert ? { revertControls: "a-to-b" as const, renderRevertControl: revertButton } : {}),
      });
      views.current = { a: m.a, b: m.b };
      destroy = () => m.destroy();
    } else {
      // The lines that are gone are coloured once, when they are drawn, so the grammar comes first.
      const v = new EditorView({ doc: text, extensions: [b, inline.of([])], parent: el });
      views.current = { b: v };
      destroy = () => v.destroy();
    }
    const { a, b: main } = views.current;
    let live = true;
    // Start at the first change.
    const begin = () => {
      const first = getChunks(main.state)?.chunks[0];
      if (!first) return;
      const at = Math.min(first.fromB, main.state.doc.length);
      main.dispatch({ selection: { anchor: at }, effects: EditorView.scrollIntoView(at, { y: "center" }), annotations: External.of(true) });
    };
    const compare = () => {
      if (mode !== "inline" || !live) return;
      main.dispatch({ effects: inline.reconfigure(unified(now.current.old, revert)) });
      begin();
    };
    const adapt = (v: EditorView) => {
      const { effects, fit, waits } = fitTo(path, text || old, (effect) => {
        if (!live) return;
        if (effect) v.dispatch({ effects: effect });
        if (v === main) compare();
      });
      v.dispatch({ effects });
      if (v === main && !waits) compare();
      return fit;
    };
    if (a) adapt(a);
    p.onFit?.(adapt(main));
    begin();
    main.dispatch({ effects: setAccess(p.readOnly, !p.readOnly || !touch) });
    p.onCursor?.(cursorOf(main.state));
    if (p.steps)
      p.steps.current = (dir) => {
        (dir > 0 ? goToNextChunk : goToPreviousChunk)(main);
        main.focus();
      };
    return () => {
      live = false;
      if (p.steps) p.steps.current = null;
      destroy();
      views.current = null;
    };
  }, [p.path, p.mode, p.touch, p.revert]);

  useEffect(() => {
    views.current?.b.dispatch({ effects: setAccess(p.readOnly, !p.readOnly || !p.touch) });
  }, [p.readOnly]);

  useLayoutEffect(() => {
    const b = views.current?.b;
    const changes = b && textChange(b.state, p.text);
    if (changes) b.dispatch({ changes, annotations: External.of(true) });
  }, [p.text]);

  useLayoutEffect(() => {
    const v = views.current;
    if (!v) return;
    if (v.a) {
      const changes = textChange(v.a.state, p.old);
      if (changes) v.a.dispatch({ changes });
      return;
    }
    if (!getChunks(v.b.state)) return;
    const original = EditorState.create({ doc: getOriginalDoc(v.b.state) });
    const changes = textChange(original, p.old);
    if (changes) v.b.dispatch({ effects: originalDocChangeEffect(v.b.state, original.changes(changes)) });
  }, [p.old]);

  return <div ref={parent} data-testid="diff" className={`code-editor min-h-0 min-w-0 flex-1 ${p.mode === "split" ? "overflow-y-auto" : ""}`} />;
}
