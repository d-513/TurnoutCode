// Conflict markers in the editor: who wrote which part, and one click to take it.
import { StateField, type EditorState, type Extension, type Range } from "@codemirror/state";
import { Decoration, EditorView, WidgetType, type DecorationSet } from "@codemirror/view";
import { findConflicts, resolution, type Conflict, type Take } from "../conflicts";

const CHOICES: [Take, string][] = [
  ["ours", "Take ours"],
  ["theirs", "Take theirs"],
  ["both", "Take both"],
];

class Head extends WidgetType {
  constructor(
    readonly index: number,
    readonly count: number,
    readonly names: string,
  ) {
    super();
  }
  eq(o: Head) {
    return o.index === this.index && o.count === this.count && o.names === this.names;
  }
  get estimatedHeight() {
    return 24;
  }
  ignoreEvent() {
    return true;
  }
  toDOM(view: EditorView) {
    const el = document.createElement("div");
    el.className = "cm-conflict-head";
    const n = el.appendChild(document.createElement("span"));
    n.className = "cm-conflict-count";
    n.textContent = this.count > 1 ? `Conflict ${this.index + 1} of ${this.count}` : "Conflict";
    if (view.state.readOnly) return el;
    for (const [take, label] of CHOICES) {
      const b = el.appendChild(document.createElement("button"));
      b.type = "button";
      b.textContent = label;
      b.title = this.names;
      b.onclick = () => resolve(view, this.index, take);
    }
    return el;
  }
}

function resolve(view: EditorView, index: number, take: Take) {
  const text = view.state.doc.toString();
  const c = findConflicts(text)[index];
  if (!c) return;
  view.dispatch({ changes: { from: c.from, to: c.to, insert: resolution(text, c, take) }, selection: { anchor: c.from }, userEvent: "input.resolve" });
  view.focus();
}

const line = (cls: string) => Decoration.line({ class: cls });
const marker = line("cm-conflict-marker");
const PART = { ours: line("cm-conflict-ours"), base: line("cm-conflict-base"), theirs: line("cm-conflict-theirs") };

function decorate(state: EditorState, found: Conflict[]): DecorationSet {
  const out: Range<Decoration>[] = [];
  const { doc } = state;
  found.forEach((c, i) => {
    const names = `Ours: ${c.ours.label || "this branch"}. Theirs: ${c.theirs.label || "the other branch"}`;
    out.push(Decoration.widget({ widget: new Head(i, found.length, names), block: true, side: -1 }).range(c.from));
    const parts = [
      { p: c.ours, d: PART.ours },
      { p: c.base, d: PART.base },
      { p: c.theirs, d: PART.theirs },
    ];
    for (let l = doc.lineAt(c.from); l.from < c.to || l.from === c.from; l = doc.line(l.number + 1)) {
      const part = parts.find(({ p }) => p && l.from >= p.from && l.from < p.to);
      out.push((part?.d ?? marker).range(l.from));
      if (l.number === doc.lines) break;
    }
  });
  return Decoration.set(out, true);
}

type Value = { found: Conflict[]; deco: DecorationSet };
const read = (state: EditorState): Value => {
  const found = findConflicts(state.doc.toString());
  return { found, deco: found.length ? decorate(state, found) : Decoration.none };
};

const field = StateField.define<Value>({
  create: read,
  update(v, tr) {
    if (!tr.docChanged) return tr.startState.readOnly === tr.state.readOnly ? v : read(tr.state);
    if (v.found.length) return read(tr.state);
    // Most files have none, so only look when a marker comes in.
    let marks = false;
    tr.changes.iterChanges((_a, _b, _c, _d, text) => {
      marks ||= text.length >= 7 && /<<<<<<<|>>>>>>>/.test(text.toString());
    });
    return marks ? read(tr.state) : v;
  },
  provide: (f) => EditorView.decorations.from(f, (v) => v.deco),
});

export const conflictView: Extension = field;

export function nextConflict(view: EditorView) {
  const { found } = view.state.field(field);
  const at = view.state.selection.main.head;
  const c = found.find((x) => x.from > at) ?? found[0];
  if (!c) return;
  view.dispatch({ selection: { anchor: c.from }, effects: EditorView.scrollIntoView(c.from, { y: "start", yMargin: 60 }) });
  view.focus();
}
