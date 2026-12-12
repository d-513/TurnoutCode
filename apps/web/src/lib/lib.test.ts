import { describe, expect, it } from "vitest";
import { baseWeight, isQuarantineBranch, relativeTime, slug, visualWeight } from "./format";
import { href, parseRoute } from "./router";
import { buildTimeline, diffLineClass, pendingApprovals } from "./timeline";
import { layoutGraph, orderLanes, topoBlocks } from "./graphLayout";
import { block, event, graph, lane } from "../test/fixtures";

describe("format", () => {
  it("visual weight mirrors Block::visual_weight", () => {
    expect(baseWeight({ kind: "chat", files_changed: 0, lines_added: 0, lines_deleted: 0 })).toBe("micro_dot");
    expect(baseWeight({ kind: "plan", files_changed: 0, lines_added: 0, lines_deleted: 0 })).toBe("pill");
    expect(baseWeight({ kind: "task", files_changed: 2, lines_added: 20, lines_deleted: 0 })).toBe("pill");
    expect(baseWeight({ kind: "task", files_changed: 5, lines_added: 1, lines_deleted: 0 })).toBe("card");
    expect(baseWeight({ kind: "task", files_changed: 1, lines_added: 150, lines_deleted: 50 })).toBe("card");
  });

  it("promotes dependency parents and approval gates to cards", () => {
    const a = block({ files_changed: 0, kind: "chat" });
    const c = block({ files_changed: 0, kind: "chat" });
    const deps = [{ parent_block_id: a.id, child_block_id: c.id, require_approval: true }];
    expect(visualWeight(a, deps)).toBe("card");
    expect(visualWeight(c, deps)).toBe("card");
    expect(visualWeight(c, [{ ...deps[0], require_approval: false }])).toBe("micro_dot");
    expect(visualWeight(block({ files_changed: 0, kind: "chat", status: "needs_approval" }), [])).toBe("card");
  });

  it("relativeTime / slug / quarantine", () => {
    expect(relativeTime(0)).toBe("never");
    expect(relativeTime(1000, 1000 + 5_000)).toBe("just now");
    expect(relativeTime(0 + 1, 1 + 90_000)).toBe("1m ago");
    expect(relativeTime(1, 1 + 3 * 86_400_000)).toBe("3d ago");
    expect(slug("feat/Auth_API")).toBe("feat-auth-api");
    expect(isQuarantineBranch("feat/x-offline-laptop")).toBe(true);
    expect(isQuarantineBranch("feat/offline-mode")).toBe(false);
  });
});

describe("router", () => {
  it("round-trips routes", () => {
    for (const r of [
      { name: "projects" },
      { name: "project", projectId: "p 1" },
      { name: "block", blockId: "b1", tab: "session" },
      { name: "block", blockId: "b1", tab: "terminal" },
      { name: "nodes" },
    ] as const) {
      expect(parseRoute(href(r))).toEqual(r);
    }
  });
  it("falls back to projects and the session tab", () => {
    expect(parseRoute("#/nope")).toEqual({ name: "projects" });
    expect(parseRoute("")).toEqual({ name: "projects" });
    expect(parseRoute("#/blocks/b1/bogus")).toEqual({ name: "block", blockId: "b1", tab: "session" });
  });
});

describe("timeline", () => {
  it("coalesces agent chunks, merges tool updates and pairs approvals", () => {
    const evs = [
      event("b", 1, { type: "user_prompt", text: "do it" }),
      event("b", 2, { type: "agent_msg", text: "Hel", harness: "claude_code" }),
      event("b", 3, { type: "agent_msg", text: "lo", harness: "claude_code" }),
      event("b", 4, { type: "tool_call", tool_call_id: "t1", title: "Read file", status: "in_progress", raw: {} }),
      event("b", 5, { type: "tool_call", tool_call_id: "t1", title: "", status: "completed", raw: { ok: 1 } }),
      event("b", 6, { type: "approval_req", request_id: "r1", title: "Run rm?", options: ["allow"] }),
      event("b", 7, { type: "approval_req", request_id: "r2", title: "Push?", options: [] }),
      event("b", 8, { type: "approval_res", request_id: "r1", choice: "allow" }),
    ];
    const items = buildTimeline(evs);
    expect(items.map((i) => i.kind)).toEqual(["user", "agent", "tool", "approval", "approval"]);
    expect(items[1].kind === "agent" && items[1].payload.text).toBe("Hello");
    expect(items[2]).toMatchObject({ kind: "tool", updates: 1, payload: { title: "Read file", status: "completed" } });
    expect(pendingApprovals(items).map((a) => a.payload.request_id)).toEqual(["r2"]);
  });

  it("does not coalesce across harness handoff", () => {
    const items = buildTimeline([
      event("b", 1, { type: "agent_msg", text: "a", harness: "claude_code" }),
      event("b", 2, { type: "handoff", from: "claude_code", to: "codex", context: "ctx" }),
      event("b", 3, { type: "agent_msg", text: "b", harness: "codex" }),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["agent", "handoff", "agent"]);
  });

  it("classifies diff lines", () => {
    expect(["+++ b/x", "@@ -1 +1 @@", "+a", "-b", " c"].map(diffLineClass)).toEqual(["meta", "hunk", "add", "del", "ctx"]);
  });
});

describe("graph layout", () => {
  const main = block({ branch: "main", created_at: 1, files_changed: 0, kind: "chat" });
  const parent = block({ branch: "feat/a", created_at: 2 });
  const child = block({ branch: "feat/b", created_at: 3 });
  const g = graph(
    [
      lane({ branch: "feat/b", parent_branch: "feat/a", blocks: [child] }),
      lane({ branch: "main", blocks: [main] }),
      lane({ branch: "feat/a", parent_branch: "main", blocks: [parent] }),
    ],
    [{ parent_block_id: parent.id, child_block_id: child.id, require_approval: true }],
  );

  it("orders lanes depth-first under their parent branch", () => {
    expect(orderLanes(g.lanes).map((l) => [l.lane.branch, l.depth])).toEqual([
      ["main", 0],
      ["feat/a", 1],
      ["feat/b", 2],
    ]);
  });

  it("topologically sorts and survives cycles", () => {
    const a = block({ created_at: 5 });
    const b = block({ created_at: 1 });
    expect(topoBlocks([a, b], [{ parent_block_id: a.id, child_block_id: b.id, require_approval: false }]).map((x) => x.id)).toEqual([a.id, b.id]);
    const cyc = [
      { parent_block_id: a.id, child_block_id: b.id, require_approval: false },
      { parent_block_id: b.id, child_block_id: a.id, require_approval: false },
    ];
    expect(topoBlocks([a, b], cyc)).toHaveLength(2);
  });

  it("places DAG children to the right of parents and draws edges + forks", () => {
    const l = layoutGraph(g);
    const p = l.nodes.find((n) => n.block.id === parent.id)!;
    const c = l.nodes.find((n) => n.block.id === child.id)!;
    expect(c.x).toBeGreaterThan(p.x + p.w);
    expect(p.weight).toBe("card");
    expect(l.edges).toHaveLength(1);
    expect(l.forks).toHaveLength(2);
    expect(l.height).toBe(3 * 76);
  });

  it("collapses unconnected micro-dots", () => {
    const l = layoutGraph(g, { collapseDots: true });
    expect(l.nodes.find((n) => n.block.id === main.id)).toBeUndefined();
    expect(l.lanes[0].hiddenDots).toBe(1);
  });
});
