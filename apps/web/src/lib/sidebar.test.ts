import { describe, expect, it } from "vitest";
import { block, lane } from "../test/fixtures";
import { projectTree, unfolded } from "./sidebar";

describe("the sidebar's tree", () => {
  const chats = [
    block({ id: "a", branch: "feat/x", status: "completed", updated_at: 10 }),
    block({ id: "b", branch: "feat/x", status: "completed", updated_at: 50 }),
    block({ id: "c", branch: "feat/y", status: "completed", updated_at: 30 }),
    block({ id: "kid", branch: "feat/y", status: "needs_approval", updated_at: 31, started_by: { chat: "c", detached: false, persistent: true } }),
    block({ id: "old", branch: "fix/z", status: "completed", updated_at: 99 }),
  ];
  const lanes = [
    lane({ branch: "main", on_hub: true }),
    lane({ branch: "feat/x", on_hub: true }),
    lane({ branch: "feat/y", on_hub: true }),
    lane({ branch: "fix/z", on_hub: true, archived_at: 5 }),
    lane({ branch: "only-origin", on_hub: false, on_origin: true }),
  ];

  it("lists branches newest work first, archived apart, without origin-only ones", () => {
    const t = projectTree({ lanes, chats, settled: new Set(), defaultBranch: "main" });
    expect(t.branches.map((n) => n.branch)).toEqual(["feat/x", "feat/y", "main"]);
    expect(t.archived.map((n) => n.branch)).toEqual(["fix/z"]);
    expect(t.branches[0].chats.map((c) => c.id)).toEqual(["b", "a"]);
  });

  it("rolls a subagent's question up to its branch, and keeps subagents out of the branch's own list", () => {
    const t = projectTree({ lanes, chats, settled: new Set() });
    const y = t.branches.find((n) => n.branch === "feat/y")!;
    expect(y.chats.map((c) => c.id)).toEqual(["c"]);
    expect(y.needs).toBe(true);
    expect(t.branches.find((n) => n.branch === "feat/x")!.needs).toBe(false);
  });

  it("puts settled chats apart, and a settled family says nothing", () => {
    const t = projectTree({ lanes, chats, settled: new Set(["a", "c"]) });
    const x = t.branches.find((n) => n.branch === "feat/x")!;
    expect(x.chats.map((c) => c.id)).toEqual(["b"]);
    expect(x.settled.map((c) => c.id)).toEqual(["a"]);
    expect(t.branches.find((n) => n.branch === "feat/y")!.needs).toBe(false);
  });

  it("unfolds the page's branch and branches with live chats, unless the user chose", () => {
    const t = projectTree({ lanes, chats, settled: new Set(["a", "b"]), defaultBranch: "main" });
    const x = t.branches.find((n) => n.branch === "feat/x")!;
    expect(unfolded(x, {})).toBe(false);
    expect(unfolded(x, { current: "feat/x" })).toBe(true);
    expect(unfolded(t.branches.find((n) => n.branch === "feat/y")!, { chosen: false })).toBe(false);
  });
});
