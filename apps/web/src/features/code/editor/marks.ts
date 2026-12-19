// Bars next to the line numbers: what differs from the last commit.
import { Chunk } from "@codemirror/merge";
import { RangeSet, RangeSetBuilder, StateEffect, StateField, Text, type Extension } from "@codemirror/state";
import { EditorView, gutter, GutterMarker } from "@codemirror/view";
import { byLines } from "./lineDiff";

/** The committed text. `null`: none, so nothing is marked. */
export const setCommitted = StateEffect.define<string | null>();

class Mark extends GutterMarker {
  constructor(readonly elementClass: string) {
    super();
  }
}
const added = new Mark("cm-mark-added");
const modified = new Mark("cm-mark-modified");
const deleted = new Mark("cm-mark-deleted");
const cut = new Mark("cm-mark-cut");

type Marks = { committed: Text | null; chunks: readonly Chunk[]; set: RangeSet<GutterMarker> };
/** Fast and imprecise beats exact and slow while typing. */
const diff = byLines({ scanLimit: 500, timeout: 50 });

function draw(chunks: readonly Chunk[], doc: Text): RangeSet<GutterMarker> {
  const b = new RangeSetBuilder<GutterMarker>();
  for (const c of chunks) {
    if (c.fromB === c.toB) {
      // Between two lines: the top of the next one, or below the last.
      if (c.fromB > doc.length) b.add(doc.line(doc.lines).from, doc.line(doc.lines).from, cut);
      else b.add(doc.lineAt(c.fromB).from, doc.lineAt(c.fromB).from, deleted);
      continue;
    }
    const mark = c.fromA === c.toA ? added : modified;
    const end = Math.min(c.toB - 1, doc.length);
    for (let l = doc.lineAt(c.fromB); ; l = doc.line(l.number + 1)) {
      b.add(l.from, l.from, mark);
      if (l.to >= end || l.number === doc.lines) break;
    }
  }
  return b.finish();
}

const field = StateField.define<Marks>({
  create: () => ({ committed: null, chunks: [], set: RangeSet.empty }),
  update(v, tr) {
    for (const e of tr.effects) {
      if (!e.is(setCommitted)) continue;
      if (e.value === null) return { committed: null, chunks: [], set: RangeSet.empty };
      const committed = Text.of(e.value.split("\n"));
      const chunks = Chunk.build(committed, tr.newDoc, diff);
      return { committed, chunks, set: draw(chunks, tr.newDoc) };
    }
    if (!tr.docChanged || !v.committed) return v;
    const chunks = Chunk.updateB(v.chunks, v.committed, tr.newDoc, tr.changes, diff);
    return { ...v, chunks, set: draw(chunks, tr.newDoc) };
  },
});

export const changeMarks = (onClick: () => void): Extension => [
  field,
  gutter({
    class: "cm-marks",
    markers: (v: EditorView) => v.state.field(field).set,
    domEventHandlers: {
      click: (v, line) => {
        let hit = false;
        v.state.field(field).set.between(line.from, line.from, () => ((hit = true), false));
        if (hit) onClick();
        return hit;
      },
    },
  }),
];
