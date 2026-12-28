import { describe, expect, it } from "vitest";
import { highlight, matchScore, rankPalette, type PaletteItem } from "./palette";

const chat = (id: string, title: string, o: Partial<PaletteItem> = {}): PaletteItem => ({
  id,
  kind: "chat",
  title,
  detail: "api › main",
  href: `#/blocks/${id}`,
  status: "completed",
  at: 0,
  ...o,
});

const ids = (list: PaletteItem[]) => list.map((i) => i.id);

describe("rankPalette with an empty query", () => {
  const items: PaletteItem[] = [
    chat("old", "Old chat", { at: 1 }),
    chat("new", "New chat", { at: 9 }),
    chat("busy", "Busy chat", { status: "running", at: 2 }),
    chat("asks", "Asking chat", { status: "needs_approval", at: 0 }),
    chat("asks2", "Asking too", { status: "needs_approval", at: 5 }),
    { id: "settings", kind: "place", title: "Settings", href: "#/settings" },
    { id: "f", kind: "file", title: "main.rs", detail: "src", href: "#/projects/p1/code?branch=main&path=src%2Fmain.rs" },
  ];

  it("puts recent first in their order, then chats that need you, then running ones, then the rest by time", () => {
    const out = rankPalette(items, "", ["#/settings", "old"]);
    expect(ids(out)).toEqual(["settings", "old", "asks2", "asks", "busy", "new"]);
  });

  it("leaves files out unless visited", () => {
    expect(ids(rankPalette(items, "", []))).not.toContain("f");
    expect(ids(rankPalette(items, "", ["#/projects/p1/code?branch=main&path=src%2Fmain.rs"]))[0]).toBe("f");
  });

  it("takes one item per visited address", () => {
    const both: PaletteItem[] = [
      { id: "project:p1", kind: "project", title: "api", href: "#/projects/p1" },
      { id: "p1:timeline", kind: "place", title: "Timeline", detail: "api", href: "#/projects/p1" },
    ];
    const out = rankPalette(both, "", ["#/projects/p1"]);
    expect(ids(out)).toEqual(["project:p1", "p1:timeline"]);
    expect(out).toHaveLength(2);
  });

  it("never gives more than the limit", () => {
    const many = Array.from({ length: 80 }, (_, i) => chat(`c${i}`, `Chat ${i}`, { at: i }));
    expect(rankPalette(many, "", [])).toHaveLength(50);
    expect(rankPalette(many, "chat", [], 10)).toHaveLength(10);
  });

  it("puts settled chats after live ones", () => {
    const out = rankPalette([chat("s", "Settled", { settled: true, at: 9 }), chat("l", "Live", { at: 1 })], "", []);
    expect(ids(out)).toEqual(["l", "s"]);
  });
});

describe("rankPalette with a query", () => {
  it("prefers a piece of text over first letters over letters in order", () => {
    const items = [
      { id: "seq", kind: "branch", title: "fix-all-the-things" },
      { id: "initials", kind: "branch", title: "feat/login" },
      { id: "text", kind: "branch", title: "flaky" },
    ] satisfies PaletteItem[];
    expect(ids(rankPalette(items, "fl", []))).toEqual(["text", "initials", "seq"]);
  });

  it("is case-insensitive and finds every word anywhere", () => {
    const items: PaletteItem[] = [
      { id: "login-code", kind: "place", title: "feat/login › Code", detail: "webshop", branch: "feat/login" },
      { id: "login-chat", kind: "place", title: "feat/login › Chat", detail: "webshop", branch: "feat/login" },
      { id: "main-code", kind: "place", title: "main › Code", detail: "webshop", branch: "main" },
    ];
    expect(ids(rankPalette(items, "LOGIN code", []))[0]).toBe("login-code");
    expect(ids(rankPalette(items, "login code", []))).not.toContain("main-code");
    expect(ids(rankPalette(items, "webshop main", []))).toEqual(["main-code"]);
  });

  it("finds settled chats, a little lower than live ones", () => {
    const items = [chat("s", "Fix the login", { settled: true, at: 9 }), chat("l", "Fix the login page", { at: 1 })];
    expect(ids(rankPalette(items, "login", []))).toEqual(["l", "s"]);
    expect(ids(rankPalette([items[0]], "login", []))).toEqual(["s"]);
  });

  it("ranks pinned chats ahead of ordinary idle chats", () => {
    const items = [
      chat("idle", "Refactor auth", { at: 100 }),
      chat("pin", "Pinned auth", { pinned: true, at: 10 }),
      chat("run", "Running auth", { status: "running", at: 5 }),
    ];
    expect(ids(rankPalette(items, "", []))).toEqual(["run", "pin", "idle"]);
    expect(ids(rankPalette([items[0], items[1]], "auth", []))).toEqual(["pin", "idle"]);
  });

  it("raises recent things and breaks ties by time", () => {
    const items = [chat("a", "Login form", { at: 1 }), chat("b", "Login page", { at: 5 }), chat("c", "Login api", { at: 3 })];
    expect(ids(rankPalette(items, "login", []))).toEqual(["b", "c", "a"]);
    expect(ids(rankPalette(items, "login", ["#/blocks/a"]))).toEqual(["a", "b", "c"]);
  });

  it("weighs the title over the detail and keywords", () => {
    const items: PaletteItem[] = [
      { id: "kw", kind: "setting", title: "Git hosts", keywords: "github token" },
      { id: "title", kind: "setting", title: "GitHub", detail: "Settings" },
    ];
    expect(ids(rankPalette(items, "github", []))).toEqual(["title", "kw"]);
  });

  it("drops what doesn't match", () => {
    expect(rankPalette([chat("a", "Add JWT")], "zebra", [])).toEqual([]);
    expect(matchScore(chat("a", "Add JWT"), "")).toBe(0);
    expect(matchScore(chat("a", "Add JWT"), "jwt zz")).toBeNull();
  });
});

describe("highlight", () => {
  it("marks pieces of text, merged", () => {
    expect(highlight("feat/login › Code", "login code")).toEqual([
      [5, 10],
      [13, 17],
    ]);
    expect(highlight("Login", "log in")).toEqual([[0, 5]]);
  });

  it("marks first letters", () => {
    expect(highlight("feat/login", "fl")).toEqual([
      [0, 1],
      [5, 6],
    ]);
  });

  it("prefers the occurrence at a word start", () => {
    expect(highlight("blog login", "lo")).toEqual([[5, 7]]);
  });

  it("marks nothing for scattered letters or an empty query", () => {
    expect(highlight("Make it nice", "main")).toEqual([]);
    expect(highlight("anything", "  ")).toEqual([]);
  });
});

describe("loose matches", () => {
  it("doesn't match letters scattered through a long detail", () => {
    const items: PaletteItem[] = [
      { id: "chat", kind: "chat", title: "Update README", detail: "webshop › main" },
      { id: "set", kind: "setting", title: "Instructions", detail: "Settings › Agents", keywords: "told to every agent in every chat, read me" },
    ];
    expect(rankPalette(items, "readme", []).map((i) => i.id)).toEqual(["chat"]);
  });
});
