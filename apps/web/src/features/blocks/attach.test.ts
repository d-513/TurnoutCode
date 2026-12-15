import { describe, expect, it } from "vitest";
import type { Artifact } from "../../bindings";
import { cleanName, folders, kindOf, pastedName, preview, search, treeRows, uploadPath } from "./attach";
import { attach, changeDraft, drafts, dropDraft } from "./drafts";

const file = (path: string, o: Partial<Artifact> = {}): Artifact => ({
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

describe("uploads", () => {
  it("names files so that every node can hold them", () => {
    expect(cleanName("a/b\\c.png")).toBe("a-b-c.png");
    expect(cleanName('what? "now": <1>|*.txt')).toBe("what- -now-- -1---.txt");
    expect(cleanName(" .. ")).toBe("file");
    expect(cleanName(".GIT")).toBe("file");
    expect(cleanName("tab\there.md")).toBe("tab-here.md");
  });

  it("never takes a name that is there, whatever its case", () => {
    const taken = new Set(["uploads/shot.png", "uploads/shot (2).png", "uploads/notes"]);
    expect(uploadPath("Shot.PNG", taken)).toBe("uploads/Shot (3).PNG");
    expect(uploadPath("shot.png", taken)).toBe("uploads/shot (4).png");
    expect(uploadPath("notes", taken)).toBe("uploads/notes (2)");
    expect(uploadPath(".env", taken)).toBe("uploads/.env");
    expect(uploadPath(".env", taken)).toBe("uploads/.env (2)");
    expect(taken.has("uploads/shot (3).png")).toBe(true);
  });

  it("gives pasted pictures the time, and leaves real names alone", () => {
    const at = new Date(2026, 11, 15, 9, 5, 7);
    expect(pastedName(new File(["x"], "image.png"), at)).toBe("pasted 2026-12-15 09.05.07.png");
    expect(pastedName(new File(["x"], "diagram.png"), at)).toBe("diagram.png");
  });

  it("knows kinds like the Hub does", () => {
    expect(kindOf("plans/login.md")).toBe("plan");
    expect(kindOf("notes/login.md")).toBe("markdown");
    expect(kindOf("a/b.excalidraw")).toBe("whiteboard");
    expect(kindOf("uploads/Shot.PNG")).toBe("image");
    expect(kindOf("r.html")).toBe("html");
    expect(kindOf("uploads/data.v1/Makefile")).toBe("other");
  });
});

describe("preview", () => {
  it("takes the title from front matter or the first heading, then the first lines without marks", () => {
    expect(preview("---\ntitle: Login\nkind: plan\n---\n# Login\n\n- [x] **Hub** side\n- [ ] [UI](x.md)\n- tests\n- more")).toEqual({
      title: "Login",
      lines: ["Hub side", "UI", "tests"],
    });
    expect(preview("# Plan\n\nFirst `step`.\n```sh\n# not a heading\n```\nLast")).toEqual({ title: "Plan", lines: ["First step.", "# not a heading", "Last"] });
    expect(preview("a,b\n1,2")).toEqual({ title: null, lines: ["a,b", "1,2"] });
  });
});

describe("picker", () => {
  const files = [
    file("plans/login.md", { title: "Login with OAuth", updated_at: 5 }),
    file("plans/old/a.md", { updated_at: 1 }),
    file("uploads/shot.png", { updated_at: 9 }),
    file("README.md", { title: "Notes", updated_at: 3 }),
  ];

  it("finds every word in the path or the title, newest first", () => {
    expect(search(files, "md").map((f) => f.path)).toEqual(["plans/login.md", "README.md", "plans/old/a.md"]);
    expect(search(files, "oauth plans").map((f) => f.path)).toEqual(["plans/login.md"]);
    expect(search(files, "  ")).toEqual([]);
  });

  it("lists folders first, and only open ones with what is in them", () => {
    const rows = (open: string[]) => treeRows(files, new Set(open)).map((r) => `${"  ".repeat(r.depth)}${r.file ? r.name : `${r.name}/ ${r.count}`}`);
    expect(rows([])).toEqual(["plans/ 2", "uploads/ 1", "README.md"]);
    expect(rows(["plans", "plans/old"])).toEqual(["plans/ 2", "  old/ 1", "    a.md", "  login.md", "uploads/ 1", "README.md"]);
    expect([...folders(files)].sort()).toEqual(["plans", "plans/old", "uploads"]);
  });
});

describe("drafts", () => {
  it("keeps attachments once each, in order, next to the text", () => {
    changeDraft("b1", { text: "Build it" });
    attach("b1", ["plans/a.md", "uploads/x.png"]);
    attach("b1", ["uploads/x.png", "plans/b.md"]);
    expect(drafts.get().b1).toEqual({ text: "Build it", quotes: [], step: null, attachments: ["plans/a.md", "uploads/x.png", "plans/b.md"], uploads: [] });
    dropDraft("b1");
    expect(drafts.get().b1).toBeUndefined();
  });
});
