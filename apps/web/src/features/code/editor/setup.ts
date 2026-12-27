// The extensions every editor on the Code page shares.
import { acceptCompletion, autocompletion, closeBrackets, closeBracketsKeymap, completeAnyWord, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentLess, indentMore, insertTab } from "@codemirror/commands";
import { bracketMatching, codeFolding, foldGutter, foldKeymap, indentOnInput, indentUnit } from "@codemirror/language";
import { forEachDiagnostic, lintKeymap, previousDiagnostic } from "@codemirror/lint";
import { gotoLine, highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { Annotation, Compartment, EditorSelection, EditorState, Facet, RangeSetBuilder, type Extension, type StateEffect } from "@codemirror/state";
import {
  crosshairCursor,
  Decoration,
  drawSelection,
  dropCursor,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
  rectangularSelection,
  ViewPlugin,
  type DecorationSet,
  type ViewUpdate,
} from "@codemirror/view";
import { isMac } from "../../../lib/tauri";
import { effectiveWrap, isProsePath } from "../layout";
import { createFindPanel } from "./FindPanel";
import { detectIndent, type Indent } from "./indent";
import { languageName, loadLanguage } from "./language";
import { look } from "./theme";

/** Text that came from outside, not from the keyboard. */
export const External = Annotation.define<boolean>();

const language = new Compartment();
const indentation = new Compartment();
const access = new Compartment();
const wrapping = new Compartment();

const any = { combine: (v: readonly boolean[]) => v.includes(true) };
const wraps = Facet.define<boolean, boolean>(any);
/** The rest of a broken line of code is moved in a little; prose keeps its edge. */
const isProse = Facet.define<boolean, boolean>(any);
/** Break long lines instead of scrolling sideways. */
export const wrapped: Extension = [EditorView.lineWrapping, wraps.of(true)];
const LIST = /^\s*(?:[-*+]|\d+[.)])\s+/;
export const setWrapping = (on: boolean) => wrapping.reconfigure(on ? wrapped : []);
export const isWrapped = (state: EditorState) => state.facet(wraps);

/** Where the cursor is, and the file's problems (a language server's diagnostics). */
export type Cursor = { line: number; col: number; selected: number; cursors: number; errors: number; warnings: number };

export function cursorOf(state: EditorState): Cursor {
  const { main, ranges } = state.selection;
  const line = state.doc.lineAt(main.head);
  let errors = 0;
  let warnings = 0;
  forEachDiagnostic(state, (d) => {
    if (d.severity === "error") errors++;
    else if (d.severity === "warning") warnings++;
  });
  return { line: line.number, col: main.head - line.from + 1, selected: ranges.reduce((n, r) => n + r.to - r.from, 0), cursors: ranges.length, errors, warnings };
}

const guideCache = new Map<number, Decoration>();
/** `hang`: columns by which the rest of a wrapped line is moved in. */
const guideLine = (n: number, hang: number) => {
  const key = n * 1000 + hang;
  let d = guideCache.get(key);
  if (!d) guideCache.set(key, (d = Decoration.line({ attributes: { class: hang ? "cm-guides cm-hang" : "cm-guides", style: `--guides:${n};--hang:${hang}` } })));
  return d;
};

/** Indent guides for the lines on screen. Empty lines carry on the ones around them. */
const guides = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = this.draw(view);
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged || u.startState.facet(indentUnit) !== u.state.facet(indentUnit) || u.startState.facet(wraps) !== u.state.facet(wraps)) this.decorations = this.draw(u.view);
    }
    draw(view: EditorView) {
      const b = new RangeSetBuilder<Decoration>();
      const { state } = view;
      const { tabSize } = state;
      const unit = state.facet(indentUnit);
      const step = unit === "\t" ? tabSize : unit.length;
      const { doc } = state;
      const wrap = state.facet(wraps);
      const width = (text: string) => {
        let n = 0;
        for (const ch of text) {
          if (ch === " ") n++;
          else if (ch === "\t") n += tabSize - (n % tabSize);
          else return n;
        }
        return -1;
      };
      for (const { from, to } of view.visibleRanges) {
        let before = 0;
        for (let l = doc.lineAt(from); ; l = doc.line(l.number + 1)) {
          let w = width(l.text);
          // Not with tabs: their stops would move as well.
          const hang = !wrap || w < 0 || l.text[0] === "\t" ? 0 : Math.min(state.facet(isProse) ? (LIST.exec(l.text)?.[0].length ?? w) : w + 2, 26);
          if (w < 0) {
            let after = 0;
            for (let n = l.number + 1; n <= Math.min(doc.lines, l.number + 20); n++) {
              const x = width(doc.line(n).text);
              if (x >= 0) {
                after = x;
                break;
              }
            }
            w = Math.min(before, after);
          } else before = w;
          const n = Math.ceil(w / step);
          if (n > 0 || hang) b.add(l.from, l.from, guideLine(n, hang));
          if (l.to >= to || l.number === doc.lines) break;
        }
      }
      return b.finish();
    }
  },
  { decorations: (p) => p.decorations },
);

const tab = { key: "Tab", run: (v: EditorView) => acceptCompletion(v) || (v.state.selection.ranges.some((r) => !r.empty) ? indentMore(v) : insertUnit(v)), shift: indentLess };

/** To the next stop, with the file's own kind of indentation. */
function insertUnit(view: EditorView): boolean {
  const { state } = view;
  const unit = state.facet(indentUnit);
  if (unit === "\t") return insertTab(view);
  if (state.readOnly) return false;
  const change = state.changeByRange((r) => {
    const n = unit.length - ((r.head - state.doc.lineAt(r.head).from) % unit.length);
    return { changes: { from: r.head, insert: " ".repeat(n) }, range: EditorSelection.cursor(r.head + n) };
  });
  view.dispatch(state.update(change, { scrollIntoView: true, userEvent: "input.indent" }));
  return true;
}

function foldMarker(open: boolean) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("width", "12");
  svg.setAttribute("height", "12");
  svg.setAttribute("viewBox", "0 0 12 12");
  svg.setAttribute("class", open ? "cm-fold-open" : "cm-fold-closed");
  const p = svg.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "path"));
  p.setAttribute("d", open ? "M2.5 4.5 6 8l3.5-3.5" : "M4.5 2.5 8 6 4.5 9.5");
  p.setAttribute("fill", "none");
  p.setAttribute("stroke", "currentColor");
  p.setAttribute("stroke-width", "1.25");
  return svg as unknown as HTMLElement;
}

export function baseSetup(touch: boolean, folding = true, onToggleWrap?: (next: boolean) => void): Extension {
  const toggleWrap = (v: EditorView) => {
    const next = !v.state.facet(wraps);
    v.dispatch({ effects: setWrapping(next) });
    onToggleWrap?.(next);
    return true;
  };
  return [
    lineNumbers(),
    folding ? [codeFolding({ placeholderText: "…" }), touch ? [] : foldGutter({ markerDOM: foldMarker })] : [],
    highlightActiveLineGutter(),
    highlightSpecialChars(),
    history(),
    // Phones select text with their own handles.
    touch ? wrapped : [drawSelection(), dropCursor(), rectangularSelection(), crosshairCursor()],
    EditorState.allowMultipleSelections.of(true),
    indentOnInput(),
    bracketMatching(),
    closeBrackets(),
    touch ? [] : autocompletion({ maxRenderedOptions: 60 }),
    EditorState.languageData.of(() => [{ autocomplete: completeAnyWord }]),
    highlightActiveLine(),
    highlightSelectionMatches({ minSelectionLength: 2 }),
    search({ top: true, createPanel: createFindPanel }),
    guides,
    look,
    EditorView.contentAttributes.of({ spellcheck: "false", autocapitalize: "off", autocorrect: "off" }),
    keymap.of([
      ...closeBracketsKeymap,
      ...searchKeymap.filter((k) => k.run !== gotoLine && (isMac() || k.key !== "Mod-g")),
      ...completionKeymap,
      ...foldKeymap,
      // F8 / Shift-F8: the next and previous problem; Ctrl-Shift-M: all of them.
      ...lintKeymap,
      { key: "Shift-F8", run: previousDiagnostic },
      ...historyKeymap,
      ...defaultKeymap,
      tab,
      { key: "Alt-z", run: toggleWrap },
    ]),
    language.of([]),
    indentation.of([]),
    access.of([]),
    wrapping.of([]),
  ];
}

const indentExtension = (i: Indent): Extension => [
  indentUnit.of(i.tabs ? "\t" : " ".repeat(i.size)),
  EditorState.tabSize.of(i.size),
  EditorView.editorAttributes.of({ style: `--step:${i.size}` }),
];

/** What the status bar says about a file. */
export type Fit = { indent: Indent; language: string };

/** Effects that fit an editor to one file. If it `waits`, the grammar arrives through `late` (`null`: there is none after all). */
export function fitTo(path: string, text: string, late: (effect: StateEffect<unknown> | null) => void, wrap?: boolean): { fit: Fit; effects: StateEffect<unknown>[]; waits: boolean } {
  const indent = detectIndent(text) ?? { tabs: /(^|\/)(Makefile|.*\.(go|mk))$/.test(path), size: /\.(rs|py|c|h|cc|cpp|hpp|java|kt|cs|go|mk)$/.test(path) ? 4 : 2 };
  const { now, later } = loadLanguage(path);
  void later?.then((l) => late(l && language.reconfigure(l)));
  const prose = isProsePath(path);
  return {
    fit: { indent, language: languageName(path) },
    effects: [indentation.reconfigure([indentExtension(indent), isProse.of(prose)]), language.reconfigure(now ?? []), setWrapping(effectiveWrap(wrap, path))],
    waits: !!later,
  };
}

/** `typing: false`: no keyboard on phones either, the file is only read. */
export const setAccess = (readOnly: boolean, typing: boolean) => access.reconfigure([EditorState.readOnly.of(readOnly), EditorView.editable.of(typing)]);

/** The smallest change that turns the editor's text into `text`, so that the cursor and marks stay. */
export function textChange(state: EditorState, text: string) {
  const old = state.doc.toString();
  if (old === text) return null;
  let from = 0;
  const max = Math.min(old.length, text.length);
  while (from < max && old.charCodeAt(from) === text.charCodeAt(from)) from++;
  let end = 0;
  while (end < max - from && old.charCodeAt(old.length - 1 - end) === text.charCodeAt(text.length - 1 - end)) end++;
  return { from, to: old.length - end, insert: text.slice(from, text.length - end) };
}
