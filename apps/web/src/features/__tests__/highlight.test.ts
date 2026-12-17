import { describe, expect, it } from "vitest";
import { highlight, type Token } from "../code/highlight";

const of = (path: string, src: string, kind: NonNullable<Token["kind"]>) => highlight(path, src).filter((t) => t.kind === kind).map((t) => t.text);

describe("highlight", () => {
  const lossless: [string, string][] = [
    ["a.html", `<!doctype html>\n<!-- hi -->\n<a href="x" class='y'>don't 3</a>\n`],
    ["a.xml", `<?xml version="1.0"?>\n<root a="1"><b/></root>`],
    ["a.md", "# Title\n\n- one\n1. two\n> quote\n\n```ts\nconst a = 1;\n```\nuse `x` here <!-- c -->\n"],
    ["a.css", "@media (min-width: 1px) {\n  a:hover { color: #fff; margin: 0 !important }\n}\n/* c */"],
    ["a.json", `{"a": [1, true, null], "b": "x"}`],
    ["a.yaml", "# c\nname: x\nlist:\n  - key: 'v'\n  - 3\n"],
    ["a.toml", "# c\n[server]\nport = 80\nname = \"x\"\n[[bin]]\n"],
    ["a.sh", `# c\nif [ -f "$A" ]; then echo 'x'; fi\n`],
    ["a.sql", "-- c\nSELECT a FROM t WHERE b = 'x' ORDER BY a;"],
    ["a.py", `@dec.x\ndef f(a):\n    """doc"""\n    return 'x'  # c\n`],
    ["a.go", "package main\nfunc main() { s := `raw`; _ = 'a' }"],
    ["a.cpp", `#include <vector>\nint main() { auto x = "s"; /* c */ }`],
    ["A.java", `@Override\npublic class A { String s = "x"; // c\n}`],
    ["a.kt", `@JvmStatic\nfun main() { val s = """raw"""; // c\n}`],
    ["Dockerfile", `FROM node:20 AS build\nRUN echo "x" # c\n`],
  ];
  it.each(lossless)("keeps every character of %s", (path, src) => {
    expect(highlight(path, src).map((t) => t.text).join("")).toBe(src);
  });

  it("colours markup: tags, attribute values, comments", () => {
    const src = `<!-- c -->\n<a href="x" id='y'>don't 3 "q"</a>`;
    expect(of("a.html", src, "keyword")).toEqual(["<a", ">", "</a", ">"]);
    expect(of("a.html", src, "comment")).toEqual(["<!-- c -->"]);
    expect(of("a.svg", src, "string")).toContain('"x"');
    expect(of("a.html", src, "number")).toEqual([]);
  });

  it("colours Markdown: headings, list markers, code", () => {
    const src = "# Title 1\n\n- one 2\n\n```js\nlet a = 1;\n```\nand `code`";
    expect(of("a.md", src, "keyword")).toEqual(["# Title 1", "-"]);
    expect(of("a.md", src, "string")).toEqual(["```js\nlet a = 1;\n```", "`code`"]);
    expect(of("a.md", "use # not a heading", "keyword")).toEqual([]);
  });

  it("colours CSS: at-rules, properties, colours, but not pseudo-classes", () => {
    const src = "@media (x) { a:hover { color: #fff; margin: 0 !important } }";
    expect(of("a.css", src, "keyword")).toEqual(["@media", "color", "margin", "!important"]);
    expect(of("a.css", src, "number")).toEqual(["#fff", "0"]);
    expect(of("a.scss", "// c\na { b: 1 }", "comment")).toEqual(["// c"]);
  });

  it("colours JSON, YAML and TOML", () => {
    expect(of("a.json", `{"a": [1, true], "b": "x"}`, "keyword")).toEqual(["true"]);
    expect(of("a.yml", "# c\nname: x\nlist:\n  - key: 'v'\n  - yes\n", "keyword")).toEqual(["name", "list", "key", "yes"]);
    expect(of("a.yml", "a: http://x", "keyword")).toEqual(["a"]);
    expect(of("a.toml", "[server]\nport = 80\n[[bin]]\n", "keyword")).toEqual(["[server]", "port", "[[bin]]"]);
    expect(of("a.toml", "port = 80", "number")).toEqual(["80"]);
  });

  it("colours shell, SQL and Dockerfile", () => {
    expect(of("a.sh", `# c\nif true; then echo 'x'; fi`, "keyword")).toEqual(["if", "then", "echo", "fi"]);
    expect(of("a.sql", "select a from t where b = 'x'", "keyword")).toEqual(["select", "from", "where"]);
    expect(of("a.sql", "SELECT DISTINCT a FROM t GROUP BY a HAVING 1", "keyword")).toEqual(["SELECT", "DISTINCT", "FROM", "GROUP", "BY", "HAVING"]);
    expect(of("Dockerfile", "FROM node AS b\nRUN x", "keyword")).toEqual(["FROM", "AS", "RUN"]);
  });

  it("colours Python, Go, C/C++, Java and Kotlin", () => {
    expect(of("a.py", "@app.get\ndef f(): return None", "keyword")).toEqual(["@app.get", "def", "return", "None"]);
    expect(of("a.go", "func main() { go f() }", "keyword")).toEqual(["func", "go"]);
    expect(of("a.cpp", `#include <x>\nstatic_assert(true); nullptr`, "keyword")).toEqual(["#include", "static_assert", "true", "nullptr"]);
    expect(of("a.h", "#  define X 1\n", "keyword")).toEqual(["#  define"]);
    expect(of("A.java", "@Override\nsynchronized void f() {}", "keyword")).toEqual(["@Override", "synchronized", "void"]);
    expect(of("a.kt", "@Test\nfun f() { val x = null }", "keyword")).toEqual(["@Test", "fun", "val", "null"]);
    expect(of("a.kt", `val s = """a "b" c"""`, "string")).toEqual([`"""a "b" c"""`]);
  });

  it("colours without losing a character", () => {
    const src = `// don't "stop"\nconst s = 'it\\'s'; /* a\nb */ let n = 0x1f + "//no";\n`;
    const tokens = highlight("a.ts", src);
    expect(tokens.map((t) => t.text).join("")).toBe(src);
    expect(tokens.filter((t) => t.kind === "comment").map((t) => t.text)).toEqual([`// don't "stop"`, "/* a\nb */"]);
    expect(tokens.filter((t) => t.kind === "string").map((t) => t.text)).toEqual(["'it\\'s'", '"//no"']);
    expect(highlight("notes.txt", src)).toEqual([{ text: src }]);
  });

  it("leaves unknown files and huge ones alone", () => {
    expect(highlight("notes.txt", "# a")).toEqual([{ text: "# a" }]);
    expect(highlight("a.md", "x".repeat(200_001))).toHaveLength(1);
  });
});
