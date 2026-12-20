import { describe, expect, it } from "vitest";
import { branchOfRoute, chatOf, EMPTY_MEMORY, enterBranch, parseMemory, placeHref, placeKey, placeOfRoute, projectPlaceHref, prune, remember, switchBranch, type ChatRef } from "./places";

const chats: ChatRef[] = [
  { id: "a", branch: "feat/x", at: 1 },
  { id: "b", branch: "feat/x", at: 3, settled: true },
  { id: "c", branch: "feat/x", at: 2 },
  { id: "d", branch: "feat/x", at: 9, child: true },
  { id: "e", branch: "main", at: 5 },
];

describe("places", () => {
  it("knows the branch a page is about", () => {
    expect(branchOfRoute({ name: "block", blockId: "a", tab: "session" }, { chatBranch: "feat/x" })).toBe("feat/x");
    expect(branchOfRoute({ name: "code", projectId: "p1" }, { defaultBranch: "main" })).toBe("main");
    expect(branchOfRoute({ name: "terminal", projectId: "p1", branch: "feat/y" }, { defaultBranch: "main" })).toBe("feat/y");
    expect(branchOfRoute({ name: "new-chat", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
    expect(branchOfRoute({ name: "project", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
  });

  it("names the place of a page", () => {
    expect(placeOfRoute({ name: "block", blockId: "a", tab: "screen" })).toBe("chat");
    expect(placeOfRoute({ name: "new-chat", projectId: "p" })).toBeNull();
    expect(placeOfRoute({ name: "new-chat", projectId: "p", branch: "x" })).toBe("chat");
    expect(placeOfRoute({ name: "artifacts", projectId: "p" })).toBe("artifacts");
    expect(placeOfRoute({ name: "dashboards", projectId: "p", dashboard: "x" })).toBe("dashboards");
    expect(placeOfRoute({ name: "settings" })).toBeNull();
  });

  it("remembers a branch's place, chat and Code file", () => {
    let m = remember(EMPTY_MEMORY, { name: "block", blockId: "c", tab: "session" }, "feat/x");
    expect(m).toEqual({ branch: "feat/x", branches: { "feat/x": { place: "chat", chat: "c" } } });
    m = remember(m, { name: "code", projectId: "p", branch: "feat/x", path: "src/a.ts" }, "feat/x");
    expect(m.branches["feat/x"]).toEqual({ place: "code", chat: "c", path: "src/a.ts" });
    // A commit's file is not where you were in the branch's files.
    expect(remember(m, { name: "code", projectId: "p", branch: "feat/x", path: "b.ts", commit: "abc" }, "feat/x").branches["feat/x"].path).toBe("src/a.ts");
    // Nothing new: the same object.
    expect(remember(m, { name: "code", projectId: "p", branch: "feat/x" }, "feat/x")).toBe(m);
    expect(remember(m, { name: "project", projectId: "p" }, undefined)).toBe(m);
  });

  it("remembers the project's last dashboard, whatever happens to its branches", () => {
    const m = remember(EMPTY_MEMORY, { name: "dashboards", projectId: "p", dashboard: "fan-out" }, undefined);
    expect(m).toEqual({ dashboard: "fan-out", branches: {} });
    expect(remember(m, { name: "dashboards", projectId: "p" }, undefined)).toBe(m);
    const on = remember(m, { name: "app", projectId: "p", branch: "main" }, "main");
    expect(on.dashboard).toBe("fan-out");
    expect(prune(on, { branches: new Set(), chats: new Set() })).toEqual({ dashboard: "fan-out", branches: {} });
  });

  it("opens a branch's chat: the last one, else the newest not settled and not a subagent", () => {
    expect(chatOf("feat/x", { chat: "a" }, chats)).toBe("a");
    expect(chatOf("feat/x", { chat: "gone" }, chats)).toBe("c");
    expect(chatOf("feat/x", undefined, chats.filter((c) => c.id !== "a" && c.id !== "c"))).toBe("b");
    expect(chatOf("fix/y", undefined, chats)).toBeUndefined();
  });

  it("builds the address of each place, where you were", () => {
    const m = { branches: { "feat/x": { place: "code" as const, path: "src/a.ts", chat: "a" } } };
    expect(placeHref("p", "feat/x", "chat", m, chats)).toBe("#/blocks/a");
    expect(placeHref("p", "fix/y", "chat", m, chats)).toBe("#/projects/p/new?branch=fix%2Fy");
    expect(placeHref("p", "feat/x", "code", m, chats)).toBe("#/projects/p/code?branch=feat%2Fx&path=src%2Fa.ts");
    expect(placeHref("p", "feat/x", "terminal", m, chats)).toBe("#/projects/p/terminal?branch=feat%2Fx");
    expect(placeHref("p", "feat/x", "app", m, chats)).toBe("#/projects/p/app?branch=feat%2Fx");
    expect(enterBranch("p", "feat/x", m, chats)).toBe("#/projects/p/code?branch=feat%2Fx&path=src%2Fa.ts");
    expect(enterBranch("p", "main", m, chats)).toBe("#/blocks/e");
    expect(projectPlaceHref("p", "timeline")).toBe("#/projects/p");
    expect(projectPlaceHref("p", "dashboards")).toBe("#/projects/p/dashboards");
    expect(projectPlaceHref("p", "artifacts")).toBe("#/projects/p/artifacts");
  });

  it("keeps the place when switching branch", () => {
    const m = { branches: { "feat/x": { place: "chat" as const, path: "src/a.ts" } } };
    expect(switchBranch({ name: "code", projectId: "p", branch: "main", path: "x" }, "p", "feat/x", m, chats)).toBe("#/projects/p/code?branch=feat%2Fx&path=src%2Fa.ts");
    expect(switchBranch({ name: "code", projectId: "p", branch: "main", view: "changes" }, "p", "feat/x", m, chats)).toBe("#/projects/p/code?branch=feat%2Fx&view=changes");
    expect(switchBranch({ name: "block", blockId: "e", tab: "session" }, "p", "feat/x", m, chats)).toBe("#/blocks/c");
    expect(switchBranch({ name: "new-chat", projectId: "p", branch: "main" }, "p", "feat/x", m, chats)).toBe("#/projects/p/new?branch=feat%2Fx");
    expect(switchBranch({ name: "project", projectId: "p" }, "p", "main", m, chats)).toBe("#/blocks/e");
  });

  it("takes Cmd+1…4 on a Mac and Ctrl+1…4 elsewhere", () => {
    const k = (key: string, o: Partial<KeyboardEvent> = {}) => ({ key, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...o });
    expect(placeKey(k("2", { metaKey: true }), true)).toBe(1);
    expect(placeKey(k("2", { ctrlKey: true }), true)).toBeNull();
    expect(placeKey(k("4", { ctrlKey: true }), false)).toBe(3);
    expect(placeKey(k("5", { ctrlKey: true }), false)).toBeNull();
    expect(placeKey(k("1"), false)).toBeNull();
  });

  it("forgets deleted branches and chats", () => {
    const m = { branch: "gone", branches: { gone: { place: "app" as const }, "feat/x": { place: "chat" as const, chat: "zz" } } };
    expect(prune(m, { branches: new Set(["feat/x"]), chats: new Set(["a"]) })).toEqual({ branches: { "feat/x": { place: "chat" } } });
    const ok = { branches: { "feat/x": { place: "chat" as const, chat: "a" } } };
    expect(prune(ok, { branches: new Set(["feat/x"]), chats: new Set(["a"]) })).toBe(ok);
    expect(parseMemory("nonsense")).toBe(EMPTY_MEMORY);
  });
});
