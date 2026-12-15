import { describe, expect, it } from "vitest";
import type { Artifact } from "../../bindings";
import { parseCsv, separatorFor } from "./csv";
import { buildTree, findFolder, flatten, kindOf, matches, nameProblem, resolveLink, uniqueName, whiteboardFor } from "./files";
import { frontMatterLength, parsePlan, toggleTask, withoutFrontMatter } from "./plan";

const art = (path: string, o: Partial<Artifact> = {}): Artifact => ({
  path,
  hash: `blake3:${path}`,
  size: 10,
  kind: kindOf(path),
  title: null,
  created_at: 1,
  updated_at: 1,
  block_id: null,
  branch: null,
  node_id: null,
  ...o,
});

describe("kinds", () => {
  it("follow the Hub's rules", () => {
    expect(kindOf("plans/x.md")).toBe("plan");
    expect(kindOf("notes/plans/x.md")).toBe("markdown");
    expect(kindOf("a/b.excalidraw")).toBe("whiteboard");
    expect(kindOf("a/b.excalidraw.json")).toBe("whiteboard");
    expect(kindOf("r.HTML")).toBe("html");
    expect(kindOf("flow.mmd")).toBe("mermaid");
    expect(kindOf("x.jpeg")).toBe("image");
    expect(kindOf("doc.pdf")).toBe("pdf");
    expect(kindOf("data.tsv")).toBe("table");
    expect(kindOf("clip.webm")).toBe("video");
    expect(kindOf("a.flac")).toBe("audio");
    expect(kindOf("conf.yml")).toBe("text");
    expect(kindOf("Makefile")).toBe("other");
    expect(kindOf("blob.bin")).toBe("other");
  });
});

describe("tree", () => {
  const files = [art("uploads/b.pdf", { size: 5, updated_at: 9 }), art("plans/a.md"), art("plans/sub/c.md", { size: 3 }), art("README.md"), art("plans/b10.md"), art("plans/b2.md")];

  it("puts folders first, names in natural order, and adds up sizes", () => {
    const root = buildTree(files, ["empty"]);
    expect(root.dirs.map((d) => d.name)).toEqual(["empty", "plans", "uploads"]);
    const plans = findFolder(root, "plans")!;
    expect(plans.files.map((f) => f.path)).toEqual(["plans/a.md", "plans/b2.md", "plans/b10.md"]);
    expect(plans.size).toBe(33);
    expect(plans.count).toBe(4);
    expect(root.size).toBe(48);
    expect(findFolder(root, "uploads")!.updated).toBe(9);
    expect(findFolder(root, "empty")!.count).toBe(0);
    expect(findFolder(root, "nope")).toBeNull();
  });

  it("shows what is in open folders only", () => {
    const root = buildTree(files);
    expect(flatten(root, new Set()).map((r) => r.path)).toEqual(["plans", "uploads", "README.md"]);
    expect(flatten(root, new Set(["plans"])).map((r) => `${r.depth}:${r.path}`)).toEqual([
      "0:plans",
      "1:plans/sub",
      "1:plans/a.md",
      "1:plans/b2.md",
      "1:plans/b10.md",
      "0:uploads",
      "0:README.md",
    ]);
    expect(flatten(root, "all")).toHaveLength(9);
  });

  it("finds names and titles", () => {
    expect(matches(art("plans/login.md", { title: "Sign-in flow" }), "sign flow")).toBe(true);
    expect(matches(art("plans/login.md"), "LOGIN")).toBe(true);
    expect(matches(art("plans/login.md"), "logout")).toBe(false);
  });
});

describe("names", () => {
  it("uploads never overwrite", () => {
    const taken = new Set(["uploads/report.pdf", "uploads/report (2).pdf", "uploads/.env"]);
    expect(uniqueName("uploads/new.pdf", taken)).toBe("uploads/new.pdf");
    expect(uniqueName("uploads/report.pdf", taken)).toBe("uploads/report (3).pdf");
    expect(uniqueName("uploads/report (2).pdf", taken)).toBe("uploads/report (3).pdf");
    expect(uniqueName("uploads/.env", taken)).toBe("uploads/.env (2)");
    expect(uniqueName("notes", new Set(["notes"]))).toBe("notes (2)");
  });

  it("are refused like the Hub refuses them", () => {
    expect(nameProblem("notes/a.md")).toBeNull();
    expect(nameProblem(" ")).not.toBeNull();
    expect(nameProblem("/etc/x")).not.toBeNull();
    expect(nameProblem("a/../b")).not.toBeNull();
    expect(nameProblem(".git/config")).not.toBeNull();
    expect(nameProblem("a:b")).not.toBeNull();
  });

  it("resolve links inside the folder only", () => {
    expect(resolveLink("reports/q3/index.md", "chart.png")).toBe("reports/q3/chart.png");
    expect(resolveLink("reports/q3/index.md", "../../plans/a%20b.md#step-2")).toBe("plans/a b.md");
    expect(resolveLink("reports/q3/index.md", "./img/x.svg?raw")).toBe("reports/q3/img/x.svg");
    expect(resolveLink("a.md", "../outside.md")).toBeNull();
    expect(resolveLink("a.md", "https://example.com/x.png")).toBeNull();
    expect(resolveLink("a.md", "/abs.png")).toBeNull();
    expect(resolveLink("a.md", "#top")).toBeNull();
    expect(resolveLink("a.md", "mailto:x@y")).toBeNull();
  });

  it("a whiteboard drawn from a diagram goes next to it", () => {
    expect(whiteboardFor("diagrams/flow.mmd")).toBe("diagrams/flow.excalidraw");
    expect(whiteboardFor("x.mermaid")).toBe("x.excalidraw");
  });
});

const PLAN = `---
title: Login
kind: plan
---
# Login

Some words.

## Backend
- [x] Add the route
- [ ] Store sessions
  - [X] Pick a table

\`\`\`md
- [ ] not a step
\`\`\`

## Web
1. [ ] Form
> - [ ] quoted step
* [ ] last
- [] not a step either
`;

describe("plans", () => {
  it("count steps per section, outside code and front matter", () => {
    const p = parsePlan(PLAN);
    expect(p.total).toBe(6);
    expect(p.done).toBe(2);
    expect(p.tasks.map((t) => t.text)).toEqual(["Add the route", "Store sessions", "Pick a table", "Form", "quoted step", "last"]);
    expect(p.sections).toEqual([
      { title: "Backend", level: 2, heading: 1, done: 2, total: 3 },
      { title: "Web", level: 2, heading: 2, done: 0, total: 3 },
    ]);
  });

  it("tick and untick without touching anything else", () => {
    const ticked = toggleTask(PLAN, 1, true);
    expect(ticked).toBe(PLAN.replace("- [ ] Store sessions", "- [x] Store sessions"));
    expect(toggleTask(ticked, 1, false)).toBe(PLAN);
    expect(toggleTask(PLAN, 2, false)).toBe(PLAN.replace("[X] Pick", "[ ] Pick"));
    expect(toggleTask(PLAN, 4, true)).toBe(PLAN.replace("> - [ ] quoted", "> - [x] quoted"));
    expect(toggleTask(PLAN, 99, true)).toBe(PLAN);
  });

  it("keep Windows line ends", () => {
    const crlf = "# P\r\n- [ ] a\r\n- [ ]\r\n";
    expect(parsePlan(crlf).total).toBe(2);
    expect(toggleTask(crlf, 1, true)).toBe("# P\r\n- [ ] a\r\n- [x]\r\n");
  });

  it("front matter is not shown", () => {
    expect(frontMatterLength("# no\n---\n")).toBe(0);
    expect(withoutFrontMatter(PLAN).startsWith("# Login")).toBe(true);
    expect(withoutFrontMatter("---\r\nkind: plan\r\n---\r\nx")).toBe("x");
  });
});

describe("tables", () => {
  it("read quoted cells, line breaks inside them and both line ends", () => {
    const t = parseCsv('a,b,c\r\n1,"two, three","say ""hi"""\n"multi\nline",,x\n');
    expect(t.rows).toEqual([
      ["a", "b", "c"],
      ["1", "two, three", 'say "hi"'],
      ["multi\nline", "", "x"],
    ]);
    expect(t.more).toBe(false);
  });

  it("stop after the rows that are shown", () => {
    const t = parseCsv("h\n1\n2\n3\n4\n", ",", 3);
    expect(t.rows).toEqual([["h"], ["1"], ["2"]]);
    expect(t.more).toBe(true);
    expect(parseCsv("h\n1\n2", ",", 3).more).toBe(false);
  });

  it("find the separator", () => {
    expect(separatorFor("x.tsv", "a,b")).toBe("\t");
    expect(separatorFor("x.csv", "a;b;c\n1,2")).toBe(";");
    expect(separatorFor("x.csv", "a,b")).toBe(",");
    expect(parseCsv("﻿a\tb", "\t").rows).toEqual([["a", "b"]]);
  });
});
