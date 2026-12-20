import { describe, expect, it } from "vitest";
import { block } from "../test/fixtures";
import { branchOfRoute, branchPlaces, currentPlace, tabChats } from "./places";

describe("places of a branch", () => {
  const a = block({ id: "a", branch: "feat/x", created_at: 1, title: "First" });
  const b = block({ id: "b", branch: "feat/x", created_at: 2, title: "Second" });
  const sub = block({ id: "s", branch: "feat/x", created_at: 3, started_by: { chat: "a", detached: false, persistent: false } });
  const other = block({ id: "o", branch: "main", created_at: 0 });

  it("knows the branch a page is about", () => {
    expect(branchOfRoute({ name: "block", blockId: "a", tab: "session" }, { chatBranch: "feat/x" })).toBe("feat/x");
    expect(branchOfRoute({ name: "code", projectId: "p1" }, { defaultBranch: "main" })).toBe("main");
    expect(branchOfRoute({ name: "terminal", projectId: "p1", branch: "feat/y" }, { defaultBranch: "main" })).toBe("feat/y");
    expect(branchOfRoute({ name: "new-chat", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
    expect(branchOfRoute({ name: "project", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
  });

  it("gives the branch's own chats a tab, oldest first; subagents and settled ones only while open", () => {
    const chats = [b, sub, other, a];
    expect(tabChats(chats, "feat/x", { settled: new Set() }).map((c) => c.id)).toEqual(["a", "b"]);
    expect(tabChats(chats, "feat/x", { settled: new Set(["b"]) }).map((c) => c.id)).toEqual(["a"]);
    expect(tabChats(chats, "feat/x", { settled: new Set(["b"]), open: "b" }).map((c) => c.id)).toEqual(["a", "b"]);
    expect(tabChats(chats, "feat/x", { settled: new Set(), open: "s" }).map((c) => c.id)).toEqual(["a", "b", "s"]);
  });

  it("puts the open chat's screen and browser right after it, and the branch's places last", () => {
    const p = branchPlaces({ projectId: "p1", branch: "feat/x", route: { name: "block", blockId: "b", tab: "screen" }, chats: [a, b], screen: "Screen: Notes", browser: "example.com" });
    expect(p.chats.map((g) => g.map((x) => x.kind))).toEqual([["chat"], ["chat", "screen", "browser"]]);
    expect(p.chats[1][1]).toMatchObject({ current: true, href: "#/blocks/b/screen", hint: "Screen: Notes" });
    expect(p.chats[1][0].current).toBe(false);
    expect(p.branch.map((x) => [x.label, x.href])).toEqual([
      ["Code", "#/projects/p1/code?branch=feat%2Fx"],
      ["Terminal", "#/projects/p1/terminal?branch=feat%2Fx"],
      ["Application", "#/projects/p1/app?branch=feat%2Fx"],
    ]);
    expect(p.newChat).toBe("#/projects/p1/new?branch=feat%2Fx");
    expect(currentPlace(p)?.kind).toBe("screen");
  });

  it("has no screen or browser tab for a chat without one, and a draft tab while writing a new chat", () => {
    const p = branchPlaces({ projectId: "p1", branch: "feat/x", route: { name: "new-chat", projectId: "p1", branch: "feat/x" }, chats: [a] });
    expect(p.chats).toHaveLength(1);
    expect(p.chats[0]).toHaveLength(1);
    expect(currentPlace(p)?.kind).toBe("new-chat");
    const t = branchPlaces({ projectId: "p1", branch: "feat/x", route: { name: "terminal", projectId: "p1", branch: "feat/x" }, chats: [a] });
    expect(currentPlace(t)?.label).toBe("Terminal");
  });
});
