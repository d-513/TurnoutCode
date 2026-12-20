import { describe, expect, it } from "vitest";
import { branchOfRoute, branchPlaces } from "./places";

describe("places of a branch", () => {
  it("knows the branch a page is about", () => {
    expect(branchOfRoute({ name: "block", blockId: "a", tab: "session" }, { chatBranch: "feat/x" })).toBe("feat/x");
    expect(branchOfRoute({ name: "code", projectId: "p1" }, { defaultBranch: "main" })).toBe("main");
    expect(branchOfRoute({ name: "terminal", projectId: "p1", branch: "feat/y" }, { defaultBranch: "main" })).toBe("feat/y");
    expect(branchOfRoute({ name: "new-chat", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
    expect(branchOfRoute({ name: "project", projectId: "p1" }, { defaultBranch: "main" })).toBeUndefined();
  });

  it("offers the open chat's screen and browser first, then the branch's places", () => {
    const p = branchPlaces({ projectId: "p1", branch: "feat/x", route: { name: "block", blockId: "b", tab: "screen" }, screen: "Screen: Notes", browser: "example.com" });
    expect(p.map((x) => x.kind)).toEqual(["screen", "browser", "new-chat", "code", "terminal", "app"]);
    expect(p[0]).toMatchObject({ current: true, href: "#/blocks/b/screen", hint: "Screen: Notes" });
    expect(p.slice(2).map((x) => x.href)).toEqual([
      "#/projects/p1/new?branch=feat%2Fx",
      "#/projects/p1/code?branch=feat%2Fx",
      "#/projects/p1/terminal?branch=feat%2Fx",
      "#/projects/p1/app?branch=feat%2Fx",
    ]);
  });

  it("has no screen or browser for a chat without one", () => {
    const p = branchPlaces({ projectId: "p1", branch: "feat/x", route: { name: "terminal", projectId: "p1", branch: "feat/x" } });
    expect(p.map((x) => x.kind)).toEqual(["new-chat", "code", "terminal", "app"]);
    expect(p.find((x) => x.current)?.label).toBe("Terminal");
  });
});
