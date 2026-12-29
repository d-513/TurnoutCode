import { describe, expect, it } from "vitest";
import { initialState, mergeEvents, reduceServerEvent, type AppState } from "./reducer";
import { block, event, graph, lane, node, pr, work } from "../test/fixtures";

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

  it("a finished one-shot subagent whose branch is gone goes to `cleaned_up`, never back into a lane", () => {
    const one = block({ id: "one", branch: "par-spec", status: "running", started_by: { chat: "par", detached: false, persistent: false } });
    let s = reduceServerEvent(withGraph(graph([lane({ branch: "main" }), lane({ branch: "par-spec", blocks: [one] })])), { type: "block_upserted", block: one });
    // Its branch is deleted with the next graph; then it finishes.
    s = { ...s, graphs: { p1: { ...s.graphs.p1, lanes: [s.graphs.p1.lanes[0]] } } };
    s = reduceServerEvent(s, { type: "block_upserted", block: { ...one, status: "completed" } });
    expect(s.graphs.p1.lanes.map((l) => l.branch)).toEqual(["main"]);
    expect(s.graphs.p1.cleaned_up?.map((b) => [b.id, b.status])).toEqual([["one", "completed"]]);
    // Updated in place; deleted with the chat.
    s = reduceServerEvent(s, { type: "block_upserted", block: { ...one, status: "completed", title: "Read the spec" } });
    expect(s.graphs.p1.cleaned_up?.map((b) => b.title)).toEqual(["Read the spec"]);
    s = reduceServerEvent(s, { type: "block_deleted", block_id: "one" });
    expect(s.graphs.p1.cleaned_up).toEqual([]);
    // A persistent chat on a branch without a lane still gets one.
    const kept = block({ id: "kept", branch: "docs", status: "completed", started_by: { chat: "par", detached: false, persistent: true } });
    s = reduceServerEvent(s, { type: "block_upserted", block: kept });
    expect(s.graphs.p1.lanes.map((l) => l.branch)).toEqual(["main", "docs"]);
  });

  it("block_upserted updates a loaded detail but ignores unknown projects", () => {
    const b = block({ project_id: "other" });
    const s0: AppState = { ...initialState(), details: { [b.id]: { block: b, dependencies: [], live: [], pins: [] } } };
    const s = reduceServerEvent(s0, { type: "block_upserted", block: { ...b, status: "running" } });
    expect(s.details[b.id].block.status).toBe("running");
    expect(s.graphs).toBe(s0.graphs);
  });

  it("block_deleted removes the block, its edges, detail and events", () => {
    const a = block();
    const c = block();
    const s0 = withGraph(graph([lane({ blocks: [a, c] })], [{ parent_block_id: a.id, child_block_id: c.id, require_approval: false }]));
    s0.events[a.id] = [event(a.id, 1, { type: "user_prompt", text: "hi", attachments: [] })];
    const s = reduceServerEvent(s0, { type: "block_deleted", block_id: a.id });
    expect(s.graphs.p1.lanes[0].blocks).toEqual([c]);
    expect(s.graphs.p1.dependencies).toEqual([]);
    expect(s.events[a.id]).toBeUndefined();
  });

  it("session_event_appended merges by seq, and leaves chats that are not open alone", () => {
    let s = initialState();
    expect(reduceServerEvent(s, { type: "session_event_appended", event: event("b", 2, { type: "user_prompt", text: "2", attachments: [] }) })).toBe(s);
    s = { ...s, events: { b: [] } };
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 2, { type: "user_prompt", text: "2", attachments: [] }) });
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 1, { type: "user_prompt", text: "1", attachments: [] }) });
    s = reduceServerEvent(s, { type: "session_event_appended", event: event("b", 2, { type: "user_prompt", text: "2", attachments: [] }) });
    expect(s.events.b.map((e) => e.seq)).toEqual([1, 2]);
  });

  it("session_rewound drops what is gone, pins_changed replaces the pins", () => {
    const b = block();
    const at = (seq: number) => event(b.id, seq, { type: "user_prompt", text: String(seq), attachments: [] });
    let s: AppState = { ...initialState(), details: { [b.id]: { block: b, dependencies: [], live: [], pins: [] } }, events: { [b.id]: [at(1), at(2), at(3)] } };
    s = reduceServerEvent(s, { type: "session_rewound", block_id: b.id, removed: [at(2).id, at(3).id] });
    expect(s.events[b.id].map((e) => e.seq)).toEqual([1]);
    s = reduceServerEvent(s, { type: "pins_changed", block_id: b.id, pins: ["e1"] });
    expect(s.details[b.id].pins).toEqual(["e1"]);
  });

  it("session_rewound leaves the text of an agent alone that works on an earlier message", () => {
    const id = "b";
    const b = block({ id, status: "running", work: work(id) });
    const at = (seq: number) => event(id, seq, { type: "user_prompt", text: String(seq), attachments: [] });
    const live = [{ id: "m", part: "text" as const, text: "typing" }];
    let s: AppState = { ...initialState(), details: { [id]: { block: b, dependencies: [], live: [], pins: [] } }, events: { [id]: [at(1), at(2)] }, live: { [id]: live } };
    s = reduceServerEvent(s, { type: "session_rewound", block_id: id, removed: [at(2).id] });
    expect(s.live[id]).toBe(live);
    s = reduceServerEvent(s, { type: "session_rewound", block_id: id, removed: [at(1).id] });
    expect(s.live[id]).toEqual([]);
  });

  it("lease_changed updates the lane and matching block details", () => {
    const b = block({ branch: "main" });
    const s0 = withGraph(graph([lane({ blocks: [b] })]));
    s0.details[b.id] = { block: b, dependencies: [], lease: null, live: [], pins: [] };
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

  it("commit_ci_updated merges commit CI snapshots per project", () => {
    const ci = {
      state: "failed" as const,
      checks: [{ name: "build", state: "failed" as const, result: "failure", url: "https://example.test/1" }],
      updated_at: 42,
    };
    const s = reduceServerEvent(initialState(), {
      type: "commit_ci_updated",
      project_id: "p1",
      updates: [{ sha: "abc1234", ci }],
    });
    expect(s.commitCi.p1.abc1234).toEqual(ci);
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
    const ex = [event("b", 1, { type: "user_prompt", text: "x", attachments: [] })];
    expect(mergeEvents(ex, [])).toBe(ex);
  });
});

describe("sync_changed", () => {
  it("keeps the latest report per branch", () => {
    const view = (files_total: number) => ({
      node_id: "n1",
      node_name: "laptop",
      node_online: true,
      node_last_seen: 1,
      sync: { project_id: "p1", branch: "main", files: [], files_total, unpushed_commits: 0, waiting: false, recorded_offline: false, progress: null, synced_at: null },
    });
    let s = reduceServerEvent(initialState("t"), { type: "sync_changed", project_id: "p1", view: view(2) });
    s = reduceServerEvent(s, { type: "sync_changed", project_id: "p1", view: view(0) });
    expect(s.sync.p1.main.sync.files_total).toBe(0);
  });

  it("what runs on a branch: runs and who has the branch make the Application page ask again; output is kept only where shown", () => {
    const run = { id: "r1", project_id: "p1", branch: "main", node_id: "n", command: "dev", kind: "service", line: "x", state: "running", started_at: 1, output_len: 0 } as const;
    let s = reduceServerEvent(initialState(), { type: "app_changed", run });
    expect(s.appRevs.p1).toBe(1);
    s = reduceServerEvent(s, { type: "lease_changed", lease: { project_id: "p1", branch: "main", holder_node_id: "n", lease_epoch: 1, active_count: 0 } as never });
    expect(s.appRevs.p1).toBe(2);
    s = reduceServerEvent(s, { type: "ports_changed", block_id: "b", ports: null });
    expect(s.portsRev).toBe(1);
    const withDetail = { ...s, details: { b: { block: { id: "b" } as never, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser: null, ports: null, bg_commands: [] } } };
    const afterBg = reduceServerEvent(withDetail, {
      type: "bg_commands_changed",
      block_id: "b",
      commands: [{ id: "bg-1", command: "sleep 60", cwd: "", status: "running", exit_code: null, signal: null, started_at: 1, ended_at: null }],
    });
    expect(afterBg.details.b.bg_commands).toHaveLength(1);
    expect(afterBg.details.b.bg_commands?.[0].id).toBe("bg-1");
    // Output nobody shows is not kept.
    expect(reduceServerEvent(s, { type: "app_output", run_id: "r1", offset: 0, text: "hi" }).appOutputs).toEqual({});
    s = { ...s, appOutputs: { r1: { start: 0, text: "hi" } } };
    s = reduceServerEvent(s, { type: "app_output", run_id: "r1", offset: 2, text: "!" });
    expect(s.appOutputs.r1).toEqual({ start: 0, text: "hi!" });
    // A gap drops it, so the page asks for the end again.
    expect(reduceServerEvent(s, { type: "app_output", run_id: "r1", offset: 9, text: "x" }).appOutputs).toEqual({});
    s = reduceServerEvent(s, { type: "app_removed", project_id: "p1", run_id: "r1" });
    expect(s.appOutputs).toEqual({});
    expect(s.appRevs.p1).toBe(3);
  });

  it("terminals: a changed or removed one, and who has the branch, make the Terminal page ask again", () => {
    const terminal = { id: "t1", project_id: "p1", branch: "main", node_id: "n", number: 1, shell: "/bin/sh", state: "running", exit_code: null, reason: null, started_at: 1, ended_at: null, ports: null } as const;
    let s = reduceServerEvent(initialState(), { type: "terminal_changed", terminal });
    expect(s.terminalRevs.p1).toBe(1);
    s = reduceServerEvent(s, { type: "terminal_removed", project_id: "p1", terminal_id: "t1" });
    expect(s.terminalRevs.p1).toBe(2);
    s = reduceServerEvent(s, { type: "lease_changed", lease: { project_id: "p1", branch: "main", holder_node_id: "n", lease_epoch: 1, active_count: 0 } as never });
    expect(s.terminalRevs.p1).toBe(3);
  });
});
