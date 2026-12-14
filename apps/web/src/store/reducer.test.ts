import { describe, expect, it } from "vitest";
import { initialState, mergeEvents, reduceServerEvent, type AppState } from "./reducer";
import { block, event, graph, lane, node, pr } from "../test/fixtures";

const withGraph = (g = graph([lane({ branch: "main" })])): AppState => ({ ...initialState("t"), graphs: { p1: g } });

describe("reduceServerEvent", () => {
  it("hello records the hub version", () => {
    expect(reduceServerEvent(initialState(), { type: "hello", hub_version: "1.2.3" }).hubVersion).toBe("1.2.3");
  });

  it("block_upserted inserts, updates and moves blocks between lanes", () => {
    const b = block({ branch: "main", title: "a" });
    let s = reduceServerEvent(withGraph(), { type: "block_upserted", block: b });
    expect(s.graphs.p1.lanes[0].blocks).toEqual([b]);

    s = reduceServerEvent(s, { type: "block_upserted", block: { ...b, title: "b" } });
    expect(s.graphs.p1.lanes[0].blocks.map((x) => x.title)).toEqual(["b"]);

    s = reduceServerEvent(s, { type: "block_upserted", block: { ...b, branch: "feat/x", parent_branch: "main" } });
    expect(s.graphs.p1.lanes[0].blocks).toEqual([]);
    expect(s.graphs.p1.lanes[1]).toMatchObject({ branch: "feat/x", parent_branch: "main", behind_origin: 0 });
    expect(s.graphs.p1.lanes[1].blocks).toHaveLength(1);
  });

  it("block_upserted updates a loaded detail but ignores unknown projects", () => {
    const b = block({ project_id: "other" });
    const s0: AppState = { ...initialState(), details: { [b.id]: { block: b, dependencies: [], live: [] } } };
    const s = reduceServerEvent(s0, { type: "block_upserted", block: { ...b, status: "running" } });
    expect(s.details[b.id].block.status).toBe("running");
    expect(s.graphs).toBe(s0.graphs);
  });

  it("block_deleted removes the block, its edges, detail and events", () => {
    const a = block();
    const c = block();
    const s0 = withGraph(graph([lane({ blocks: [a, c] })], [{ parent_block_id: a.id, child_block_id: c.id, require_approval: false }]));
    s0.events[a.id] = [event(a.id, 1, { type: "user_prompt", text: "hi" })];
    const s = reduceServerEvent(s0, { type: "block_deleted", block_id: a.id });
    expect(s.graphs.p1.lanes[0].blocks).toEqual([c]);
    expect(s.graphs.p1.dependencies).toEqual([]);
    expect(s.events[a.id]).toBeUndefined();
  });

  it("session_event_appended merges by seq", () => {
    let s = initialState();
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 2, { type: "user_prompt", text: "2" }) });
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 1, { type: "user_prompt", text: "1" }) });
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 2, { type: "user_prompt", text: "2" }) });
    expect(s.events.b.map((e) => e.seq)).toEqual([1, 2]);
  });

  it("lease_changed updates the lane and matching block details", () => {
    const b = block({ branch: "main" });
    const s0 = withGraph(graph([lane({ blocks: [b] })]));
    s0.details[b.id] = { block: b, dependencies: [], lease: null, live: [] };
    const lease = { project_id: "p1", branch: "main", holder_node_id: "n1", lease_epoch: 3, active_count: 1, latest_seq: 9, base_commit: null, updated_at: 1 };
    const s = reduceServerEvent(s0, { type: "lease_changed", lease });
    expect(s.graphs.p1.lanes[0].lease).toEqual(lease);
    expect(s.details[b.id].lease).toEqual(lease);
  });

  it("pr_updated binds the PR to its lane and upserts the PR list", () => {
    const s0 = { ...withGraph(graph([lane({ branch: "feat/x" })])), prs: { p1: [pr({ ci_status: "pending" })] } };
    const s = reduceServerEvent(s0, { type: "pr_updated", pr: pr({ ci_status: "failure" }) });
    expect(s.graphs.p1.lanes[0].pr?.ci_status).toBe("failure");
    expect(s.prs.p1).toHaveLength(1);
    expect(s.prs.p1[0].ci_status).toBe("failure");
  });

  it("node_upserted / node_removed maintain the node list", () => {
    const a = node({ id: "n1", status: "offline" });
    let s = reduceServerEvent(initialState(), { type: "node_upserted", node: a });
    s = reduceServerEvent(s, { type: "node_upserted", node: { ...a, status: "online" } });
    expect(s.nodes).toEqual([{ ...a, status: "online" }]);
    s = reduceServerEvent(s, { type: "node_removed", node_id: "n1" });
    expect(s.nodes).toEqual([]);
  });

  it("notice pushes a toast, keeping at most five", () => {
    let s = initialState();
    for (let i = 0; i < 7; i++) s = reduceServerEvent(s, { type: "notice", level: "warn", message: `m${i}` });
    expect(s.notices.map((n) => n.message)).toEqual(["m2", "m3", "m4", "m5", "m6"]);
  });
});

describe("mergeEvents", () => {
  it("returns existing when nothing new", () => {
    const ex = [event("b", 1, { type: "user_prompt", text: "x" })];
    expect(mergeEvents(ex, [])).toBe(ex);
  });
});
