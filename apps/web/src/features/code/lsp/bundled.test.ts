import { ensureSyntaxTree } from "@codemirror/language";
import { EditorState } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { describeLanguage } from "../editor/language";
import { bundledChecks, hasBundledChecks, syntaxProblems } from "./bundled";

async function state(path: string, text: string) {
  const support = await describeLanguage(path)!.load();
  const s = EditorState.create({ doc: text, extensions: [support] });
  ensureSyntaxTree(s, s.doc.length, 5000);
  return s;
}
const problems = async (path: string, text: string) => syntaxProblems(await state(path, text));

describe("checks that need no server", () => {
  it("find broken JSON and leave good JSON alone", async () => {
    expect(await problems("a.json", '{"a": 1, "b": [1, 2]}\n')).toEqual([]);
    const bad = await problems("a.json", '{"a": 1,, "b": }\n');
    expect(bad.length).toBeGreaterThan(0);
    expect(bad[0]).toMatchObject({ severity: "error" });
    expect(bad.every((d) => d.from < d.to)).toBe(true);
  });

  it("find broken CSS, HTML and YAML, and leave good ones alone", async () => {
    expect(await problems("a.css", "a { color: red; }\n@media (min-width: 1px) { b { margin: 0 } }\n")).toEqual([]);
    expect((await problems("a.css", "a { color: red; \n")).length).toBeGreaterThan(0);
    expect(await problems("a.html", "<!doctype html><div class=a><p>hi</p><img src=x></div>\n")).toEqual([]);
    const html = await problems("a.html", "<div><span>hi</div>\n");
    expect(html.length).toBeGreaterThan(0);
    expect(html[0].message).toMatch(/^Syntax error/);
    expect(await problems("a.yaml", "a: 1\nb:\n  - x\n  - y: z\n")).toEqual([]);
    expect((await problems("a.yaml", "a: [1, 2\nb: : :\n")).length).toBeGreaterThan(0);
  });

  it("stay inside the document and are few", async () => {
    const many = await problems("a.json", "{" + ",,".repeat(500));
    expect(many.length).toBeLessThanOrEqual(50);
    expect(many.every((d) => d.to <= 1001)).toBe(true);
  });

  it("are for the small languages only", () => {
    expect(hasBundledChecks("a.json")).toBe(true);
    expect(hasBundledChecks("a.scss")).toBe(true);
    expect(hasBundledChecks("a.rs")).toBe(false);
    expect(hasBundledChecks("a.ts")).toBe(false);
    expect(bundledChecks("a.rs")).toEqual([]);
    // JSON that allows comments is not JSON to the grammar.
    expect(hasBundledChecks("tsconfig.json")).toBe(false);
    expect(hasBundledChecks(".vscode/settings.json")).toBe(false);
  });
});
