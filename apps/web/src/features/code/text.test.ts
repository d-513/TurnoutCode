import { describe, expect, it } from "vitest";
import { findConflicts, resolution } from "./conflicts";
import { detectIndent } from "./editor/indent";
import { applyEdits, buildTree, flatten, fuzzyMatch, nameProblem, searchFiles, stickyFolders } from "./tree";

const text = `a
<<<<<<< HEAD
ours
||||||| base
old
=======
theirs
>>>>>>> feat/x
b
`;

describe("conflict markers", () => {
  it("takes one side, or both", () => {
    const [c] = findConflicts(text);
    expect([c.ours.label, c.theirs.label]).toEqual(["HEAD", "feat/x"]);
    expect(resolution(text, c, "ours")).toBe("ours\n");
    expect(resolution(text, c, "theirs")).toBe("theirs\n");
    expect(resolution(text, c, "both")).toBe("ours\ntheirs\n");
    expect(text.slice(0, c.from) + text.slice(c.to)).toBe("a\nb\n");
  });

  it("isn't fooled by a heading or half a conflict", () => {
    expect(findConflicts("Title\n=======\ntext")).toEqual([]);
    expect(findConflicts("<<<<<<< HEAD\nours\n=======\n")).toEqual([]);
  });
});

describe("file tree", () => {
  const entries = ["src/main/java/App.java", "pom.xml", "a10.ts", "a2.ts"].map((path) => ({ path }));

  it("joins folders that hold only one folder, and sorts numbers as numbers", () => {
    expect(flatten(buildTree(entries), new Set(["src/main/java"])).map((r) => r.name)).toEqual(["src/main/java", "App.java", "a2.ts", "a10.ts", "pom.xml"]);
  });

  it("keeps the folders above the first row in sight", () => {
    const rows = flatten(buildTree([..."abcdef"].flatMap((f) => [{ path: `x/y/${f}` }, { path: `x/${f}` }])), new Set(["x", "x/y"]));
    expect(stickyFolders(rows, 0, 22)).toEqual([]);
    expect(stickyFolders(rows, 66, 22).map((i) => rows[i].path)).toEqual(["x", "x/y"]);
  });

  it("shows edits before the Hub lists them", () => {
    const list = [{ path: "a.ts", change: null }, { path: "new.ts", change: "added" as const }, { path: "z/q.ts", change: null }];
    const now = applyEdits(list, [
      { op: "write", path: "a.ts", text: "x", base: "h" },
      { op: "delete", path: "new.ts" },
      { op: "rename", from: "z", to: "y" },
    ]);
    const changes = Object.fromEntries(now.map((e) => [e.path, e.change]));
    expect(changes["a.ts"]).toBe("modified");
    expect(changes).not.toHaveProperty("new.ts");
    expect(changes["y/q.ts"]).toBe("added");
  });

  it("refuses names that can't be", () => {
    expect(nameProblem("pom.xml", entries)).toContain("already");
    expect(nameProblem("pom.xml", entries, "pom.xml")).toBeNull();
    expect(nameProblem("../x", entries)).toBeTruthy();
    expect(nameProblem("pom.xml/x", entries)).toBeTruthy();
    expect(nameProblem("new/file.ts", entries)).toBeNull();
  });
});

describe("go to file", () => {
  it("ranks file names over folders over scattered letters, recent files first", () => {
    const list = ["login/a.ts", "src/login.ts", "src/lib/origin.ts", "nope.ts"].map((path) => ({ path }));
    expect(searchFiles(list, "login").map((m) => m.entry.path)).toEqual(["src/login.ts", "login/a.ts", "src/lib/origin.ts"]);
    expect(searchFiles(list, "", ["nope.ts"])[0].entry.path).toBe("nope.ts");
    expect(fuzzyMatch("zz", "a.ts")).toBeNull();
  });
});

describe("indentation", () => {
  it("reads it off the text", () => {
    expect(detectIndent("a\n  b\n    c\n  d")).toEqual({ tabs: false, size: 2 });
    expect(detectIndent("fn a() {\n    b\n}")).toEqual({ tabs: false, size: 4 });
    expect(detectIndent("a:\n\tb\n\tc")?.tabs).toBe(true);
    expect(detectIndent("a\nb")).toBeNull();
  });
});
