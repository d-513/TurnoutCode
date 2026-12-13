import { describe, expect, it } from "vitest";
import { previewUrl } from "./preview";
import { baseWeight, isQuarantineBranch, relativeTime, slug, visualWeight } from "./format";
import { href, parseRoute } from "./router";
import { buildTimeline, diffLineClass, pendingApprovals } from "./timeline";
import {
  COMPOSER_H,
  NODE_H,
  NODE_W,
  PAD_L,
  PAD_R,
  SETTLED_W,
  TAIL_H,
  TOP_PAD,
  TRACK_H,
  layoutGraph,
  orderLanes,
  topoBlocks,
  trackY,
} from "./graphLayout";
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
  it("keeps the code browser's position in the URL, without the defaults", () => {
    const at = { name: "code", projectId: "p 1", branch: "feat/x&y", view: "commits", version: "origin", commit: "abc123", path: "src/a b?.ts" } as const;
    expect(parseRoute(href(at))).toEqual(at);
    expect(href({ name: "code", projectId: "p1", view: "files", version: "local" })).toBe("#/projects/p1/code");
    expect(parseRoute("#/projects/p1/code?view=bogus&version=bogus")).toMatchObject({ name: "code", view: "files", version: "local" });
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

  it("lays branches out as horizontal tracks on a chronological timeline", () => {
    const l = layoutGraph(g, { now: 3 });
    const m = l.nodes.find((n) => n.block.id === main.id)!;
    const p = l.nodes.find((n) => n.block.id === parent.id)!;
    const c = l.nodes.find((n) => n.block.id === child.id)!;
    // One track per branch, depth-first; y = track centre.
    expect(l.lanes.map((x) => [x.lane.branch, x.column, x.y])).toEqual([
      ["main", 0, trackY(0)],
      ["feat/a", 1, trackY(1)],
      ["feat/b", 2, trackY(2)],
    ]);
    expect([m.y, p.y, c.y]).toEqual([trackY(0), trackY(1), trackY(2)]);
    // X is chronological and chats never overlap across the canvas.
    expect(m.x).toBeGreaterThanOrEqual(PAD_L);
    expect(p.x).toBeGreaterThan(m.x);
    expect(c.x).toBeGreaterThan(p.x);
    expect(p.weight).toBe("card");
    expect([m.w, p.w, c.w, p.h]).toEqual([NODE_W.micro_dot, NODE_W.card, NODE_W.card, NODE_H]);
    // Default branch rail spans the whole canvas to Now; children fork off after their parent.
    expect(l.lanes[0].spanStart).toBe(PAD_L);
    expect(l.lanes.every((x) => x.spanEnd === l.nowX && x.tipX === l.nowX)).toBe(true);
    expect(l.lanes[2].spanStart).toBeGreaterThan(l.lanes[1].spanStart);
    expect(l.lanes[1].spanStart).toBeLessThan(p.x);
    expect(l.nowX).toBeGreaterThan(c.x + c.w);
    expect(l.forks.map((f) => [f.from, f.to])).toEqual([
      [0, 1],
      [1, 2],
    ]);
    expect(l.merges).toHaveLength(0);
    expect(l.edges).toHaveLength(1);
    expect(l.ticks.at(-1)).toEqual({ x: l.nowX, label: "Now", now: true });
    expect(l.width).toBe(l.nowX + PAD_R);
    expect(l.height).toBe(TOP_PAD + 3 * TRACK_H + TAIL_H);
  });

  it("merged branches curve back into their parent instead of running to Now", () => {
    const merged = graph(
      g.lanes.map((x) => (x.branch === "feat/b" ? { ...x, pr: { state: "merged" } as never } : x)),
      g.dependencies,
    );
    const l = layoutGraph(merged);
    const b = l.lanes.find((x) => x.lane.branch === "feat/b")!;
    expect(b.tipX).toBeNull();
    expect(b.spanEnd).toBeLessThan(l.nowX);
    expect(l.merges).toEqual([expect.objectContaining({ from: b.index, to: b.parent })]);
  });

  it("draws a merge into a branch other than the parent", () => {
    const into = { head: "feat/b", base: "main", commit: "abc", merged_at: 4 };
    const l = layoutGraph(graph(g.lanes.map((x) => (x.branch === "feat/b" ? { ...x, merged_into: into } : x)), g.dependencies));
    expect(l.merges).toEqual([expect.objectContaining({ from: 2, to: 0 })]);
  });

  it("collapses settled chats to compact dots (or hides them)", () => {
    const full = layoutGraph(g);
    const l = layoutGraph(g, { settled: new Set([parent.id]) });
    const p = l.nodes.find((n) => n.block.id === parent.id)!;
    expect(p).toMatchObject({ settled: true, w: SETTLED_W, h: SETTLED_W });
    expect(l.lanes[1].settledCount).toBe(1);
    // Compact sizing: settling the newest chat pulls the Now column left.
    expect(layoutGraph(g, { settled: new Set([child.id]) }).nowX).toBeLessThan(full.nowX);
    const hidden = layoutGraph(g, { settled: new Set([parent.id]), hideSettled: true });
    expect(hidden.nodes.find((n) => n.block.id === parent.id)).toBeUndefined();
    expect(hidden.lanes[1]).toMatchObject({ hiddenDots: 1, settledCount: 1 });
    expect(hidden.edges).toHaveLength(0);
  });

  it("floats the composer at the Now column and previews a new-branch fork track", () => {
    const base = layoutGraph(g);
    const plain = layoutGraph(g, { composer: { branch: "feat/a", fork: null } });
    expect(plain.composer).toMatchObject({ lane: 1, column: 1, h: COMPOSER_H, forkPath: null, ghost: null });
    expect(plain.composer!.x).toBeGreaterThan(plain.nowX);
    expect(plain.width).toBeGreaterThanOrEqual(plain.composer!.x + plain.composer!.w);
    expect(plain.height).toBeGreaterThanOrEqual(base.height);
    const forked = layoutGraph(g, { composer: { branch: "main", fork: "feat/new" } });
    expect(forked.composer?.forkPath).toBeTruthy();
    expect(forked.composer?.column).toBe(3); // ghost track below the last branch
    expect(forked.composer?.ghost).toMatchObject({ y: trackY(3), name: "feat/new", x2: forked.nowX });
    expect(forked.height).toBeGreaterThan(base.height);
    // Forking onto an existing branch name is not a fork preview.
    expect(layoutGraph(g, { composer: { branch: "main", fork: "feat/a" } }).composer?.forkPath).toBeNull();
  });

  it("synthesises the default branch track for an empty project", () => {
    const l = layoutGraph(graph([], []), { defaultBranch: "main", composer: { branch: "main" } });
    expect(l.lanes).toHaveLength(1);
    expect(l.lanes[0]).toMatchObject({ synthetic: true, column: 0 });
    expect(l.composer).toMatchObject({ lane: 0 });
  });

  it("collapses unconnected micro-dots", () => {
    const l = layoutGraph(g, { collapseDots: true });
    expect(l.nodes.find((n) => n.block.id === main.id)).toBeUndefined();
    expect(l.lanes[0].hiddenDots).toBe(1);
  });
});

describe("preview address", () => {
  const b = { branch: "feat/Auth" };
  const p = { name: "My API" };
  it("needs no setup when the Hub is on this computer", () => {
    expect(previewUrl(b, p, null, { protocol: "http:", hostname: "127.0.0.1", port: "7878" })).toBe("http://feat-auth.my-api.localhost:7878/");
  });
  it("uses the Hub's preview domain otherwise", () => {
    const remote = { protocol: "https:", hostname: "hub.example.com", port: "" };
    expect(previewUrl(b, p, "preview.example.com", remote)).toBe("https://feat-auth.my-api.preview.example.com/");
    expect(previewUrl(b, p, null, remote)).toBeNull();
  });
});
