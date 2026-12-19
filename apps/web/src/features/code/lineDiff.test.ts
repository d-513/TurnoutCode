import { describe, expect, it } from "vitest";
import { Text } from "@codemirror/state";
import { Chunk, diff } from "@codemirror/merge";
import { byLines, lineDiff } from "./editor/lineDiff";

const apply = (a: string, b: string, changes: ReturnType<typeof lineDiff>) => {
  let out = "";
  let pos = 0;
  for (const c of changes) {
    out += a.slice(pos, c.fromA) + b.slice(c.fromB, c.toB);
    pos = c.toA;
  }
  return out + a.slice(pos);
};

describe("lineDiff", () => {
  it("turns one text into the other", () => {
    const a = "one\ntwo\nthree\nfour\n";
    const b = "one\n2wo\nthree\nfive\nfour";
    const changes = lineDiff(a, b);
    expect(apply(a, b, changes)).toBe(b);
    // Inside a changed line only the characters that differ.
    expect(changes[0]).toMatchObject({ fromA: 4, toA: 5, fromB: 4, toB: 5 });
  });

  // A 20k-line file with an edit on every 7th line came out as one chunk from the first edit to the last.
  it("keeps a long file with many edits apart, quickly", () => {
    const old = Array.from({ length: 20000 }, (_, i) => `export type T${i % 900} = { field_${i}: number };`);
    const now = old.map((l, i) => (i % 7 === 0 ? l.replace("export", "export /*x*/") : l));
    const a = Text.of(old);
    const b = Text.of(now);
    const config = { scanLimit: 500, timeout: 50 };
    const crude = Chunk.build(a, b, config);
    const started = performance.now();
    const chunks = Chunk.build(a, b, byLines(config));
    expect(performance.now() - started).toBeLessThan(2000);
    expect(crude.length).toBeLessThan(10);
    expect(chunks.length).toBe(Math.ceil(20000 / 7));
    expect(apply(a.toString(), b.toString(), lineDiff(a.toString(), b.toString(), config))).toBe(b.toString());
    expect(diff("a", "b")).toHaveLength(1);
    // Code repeats short lines (braces, blank ones): only lines that are there once tie the texts.
    const code = old.flatMap((l) => [l, "};", ""]);
    const edited = now.flatMap((l) => [l, "};", ""]);
    expect(Chunk.build(Text.of(code), Text.of(edited), byLines(config)).length).toBe(Math.ceil(20000 / 7));
  });
});
