import { describe, expect, it } from "vitest";
import type { BranchLane } from "../../bindings";
import { block, graph, lane } from "../../test/fixtures";
import { buildModel, layout, SETTLED_W } from ".";

const NOW = new Date(2026, 5, 17, 16, 0).getTime();
const MIN = 60_000;
const chat = (branch: string, from: number, to: number | undefined, o = {}) =>
  block({ branch, title: `${from}`, created_at: NOW - from * MIN, updated_at: NOW - (to ?? 0) * MIN, status: to === undefined ? "running" : "completed", ...o });
const under = (chat: string) => ({ started_by: { chat, detached: false } });
const build = (lanes: BranchLane[], hideSettled = false) => buildModel(graph(lanes), { defaultBranch: "main", now: NOW, hideSettled });

describe("subagents on the timeline", () => {
  const parent = chat("main", 60, undefined, { id: "parent" });
  const kids = [chat("main", 40, undefined, { id: "k1", ...under("parent") }), chat("main", 30, 10, { id: "k2", ...under("parent") }), chat("main", 20, undefined, { id: "k3", ...under("k1"), status: "needs_approval" })];

  it("folds the subagents on its branch into the parent: no sheets, no passing loop", () => {
    const m = build([lane({ branch: "main", blocks: [parent, ...kids] })]);
    expect(m.chats.map((c) => c.block.id)).toEqual(["parent"]);
    expect(m.chats[0].subs.map((b) => b.id).sort()).toEqual(["k1", "k2", "k3"]);
    expect(m.lanes[0].loops).toEqual([]);
  });

  it("gives a subagent on another branch a compact mark of its own, also while it works", () => {
    const away = chat("feat/x", 25, undefined, { id: "away", ...under("parent") });
    const m = build([lane({ branch: "main", blocks: [parent] }), lane({ branch: "feat/x", parent_branch: "main", blocks: [away] })]);
    const c = m.chats.find((x) => x.block.id === "away")!;
    expect([c.sub, c.compact, c.live, c.settled]).toEqual([true, true, true, false]);
    const l = layout(m, { zoom: 8 });
    expect(l.chats.find((x) => x.block.id === "away")!.w).toBeLessThanOrEqual(SETTLED_W);
  });

  it("a chat that is only settled is compact only when it is not working", () => {
    const m = buildModel(graph([lane({ branch: "main", blocks: [chat("main", 10, undefined, { id: "w" }), chat("main", 90, 80, { id: "d" })] })]), { defaultBranch: "main", now: NOW, settled: new Set(["w", "d"]) });
    const by = Object.fromEntries(m.chats.map((c) => [c.block.id, c.compact]));
    expect(by).toEqual({ w: false, d: true });
  });

  it("the layout does not change with what is folded: same chats, same places", () => {
    const a = layout(build([lane({ branch: "main", blocks: [parent, ...kids] })]), { zoom: 8 });
    const b = layout(build([lane({ branch: "main", blocks: [parent] })]), { zoom: 8 });
    expect(a.chats.map((c) => [c.x, c.w, c.y])).toEqual(b.chats.map((c) => [c.x, c.w, c.y]));
  });

  it("hiding the parent hides what it carries", () => {
    const m = buildModel(graph([lane({ branch: "main", blocks: [parent, ...kids] })]), { defaultBranch: "main", now: NOW, hideSettled: true, settled: new Set(["parent"]) });
    expect(m.chats).toEqual([]);
  });
});
