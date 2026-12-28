import { describe, expect, it } from "vitest";
import { block, lane, node } from "../test/fixtures";
import { filterBranchNodes, flatChats, groupedChats, parseSidebarView, projectTree, sidebarViewSummary, unfolded } from "./sidebar";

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

describe("subagents, settled and archived in the sidebar's tree", () => {
  const sub = (id: string, o: Partial<Parameters<typeof block>[0]> & { parent: string; persistent?: boolean }) =>
    block({ id, ...o, started_by: { chat: o.parent, detached: false, persistent: !!o.persistent } });
  const lanes = [
    lane({ branch: "main", on_hub: true }),
    lane({ branch: "feat/x", on_hub: true }),
    lane({ branch: "main-rust-demo", on_hub: true }),
    lane({ branch: "main-persistent", on_hub: true }),
    lane({ branch: "old", on_hub: true, archived_at: 5 }),
  ];

  it("gives a branch a subagent made no row of its own: the subagent is under its parent", () => {
    const chats = [
      block({ id: "p", branch: "main", status: "completed", updated_at: 10 }),
      sub("s", { branch: "main-rust-demo", status: "running", updated_at: 20, parent: "p" }),
      sub("q", { branch: "main-persistent", status: "completed", updated_at: 21, parent: "p", persistent: true }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set(), defaultBranch: "main" });
    const names = t.branches.map((n) => n.branch);
    expect(names).not.toContain("main-rust-demo");
    expect(names).not.toContain("main-persistent");
    expect(t.archived.map((n) => n.branch)).toEqual(["old"]);
    // Its work rolls up to the parent's branch, where it is shown.
    const main = t.branches.find((n) => n.branch === "main")!;
    expect(main.chats.map((c) => c.id)).toEqual(["p"]);
    expect(main.working).toBe(true);
  });

  it("lets finished one-shots and their tidied branches go", () => {
    const chats = [
      block({ id: "p", branch: "main", status: "completed", updated_at: 10 }),
      // Its branch was deleted by Turnout (`cleaned_up`): no lane.
      sub("gone", { branch: "main-tidied", status: "completed", updated_at: 30, parent: "p" }),
      sub("done", { branch: "main-rust-demo", status: "completed", updated_at: 31, parent: "p" }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set(), defaultBranch: "main" });
    const names = [...t.branches, ...t.archived].map((n) => n.branch);
    expect(names).not.toContain("main-tidied");
    expect(names).not.toContain("main-rust-demo");
    expect(t.branches.find((n) => n.branch === "main")!.working).toBe(false);
  });

  it("does not make a row for a subagent's branch when its chat is open; it does on that branch's Code", () => {
    const chats = [block({ id: "p", branch: "main", updated_at: 10 }), sub("s", { branch: "main-rust-demo", status: "running", updated_at: 20, parent: "p" })];
    expect(projectTree({ lanes, chats, settled: new Set(), current: "main-rust-demo", currentChat: "s" }).branches.map((n) => n.branch)).not.toContain("main-rust-demo");
    expect(projectTree({ lanes, chats, settled: new Set(), current: "main-rust-demo" }).branches.map((n) => n.branch)).toContain("main-rust-demo");
  });

  it("keeps an archived branch in the Archived group, also while the page is on it", () => {
    const chats = [block({ id: "a", branch: "old", updated_at: 10 })];
    const t = projectTree({ lanes, chats, settled: new Set(), current: "old", currentChat: "a" });
    expect(t.branches.map((n) => n.branch)).not.toContain("old");
    expect(t.archived.map((n) => n.branch)).toEqual(["old"]);
  });

  it("puts a branch the Hub has no lane for away, unless an agent works there", () => {
    const quiet = projectTree({ lanes, chats: [block({ id: "a", branch: "vanished", status: "completed" })], settled: new Set() });
    expect(quiet.branches.map((n) => n.branch)).not.toContain("vanished");
    expect(quiet.archived.map((n) => n.branch)).toContain("vanished");
    // A chat just made on a new branch, before the graph has it.
    const fresh = projectTree({ lanes, chats: [block({ id: "a", branch: "brand-new", status: "queued_for_lease" })], settled: new Set() });
    expect(fresh.branches.map((n) => n.branch)).toContain("brand-new");
  });

  it("lists exactly a branch's settled chats under its \"N settled\", subagents of a settled chat with it", () => {
    const chats = [
      block({ id: "p", branch: "main", status: "completed", updated_at: 10 }),
      block({ id: "x1", branch: "feat/x", status: "completed", updated_at: 11 }),
      sub("s", { branch: "main-rust-demo", status: "completed", updated_at: 40, parent: "p", persistent: true }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set(["p", "x1"]), defaultBranch: "main" });
    const main = t.branches.find((n) => n.branch === "main")!;
    expect(main.chats).toEqual([]);
    expect(main.settled.map((c) => c.id)).toEqual(["p"]);
    expect(t.branches.find((n) => n.branch === "feat/x")!.settled.map((c) => c.id)).toEqual(["x1"]);
    expect(t.branches.map((n) => n.branch)).not.toContain("main-rust-demo");
  });

  it("says needs you on the parent's branch when a subagent elsewhere asks", () => {
    const chats = [
      block({ id: "x1", branch: "feat/x", status: "completed", updated_at: 11 }),
      sub("s", { branch: "main-rust-demo", status: "needs_approval", updated_at: 40, parent: "x1" }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set() });
    expect(t.branches.find((n) => n.branch === "feat/x")!.needs).toBe(true);
    expect(t.branches.find((n) => n.branch === "main")!.needs).toBe(false);
  });

  it("collects pinned chats newest-pinned first, floats them to the top of their branch, and excludes settled ones", () => {
    const chats = [
      block({ id: "a", branch: "feat/x", status: "completed", updated_at: 100 }),
      block({ id: "b", branch: "feat/x", status: "completed", updated_at: 10, pinned_at: 500 }),
      block({ id: "c", branch: "main", status: "completed", updated_at: 20, pinned_at: 900 }),
      block({ id: "d", branch: "main", status: "completed", updated_at: 30, pinned_at: 800 }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set(["d"]), defaultBranch: "main" });
    expect(t.pinned.map((c) => c.id)).toEqual(["c", "b"]);
    expect(t.branches.find((n) => n.branch === "feat/x")!.chats.map((c) => c.id)).toEqual(["b", "a"]);
  });

  it("supports flat, status, agent, and node groupings plus active/needs_you filters without leaking archived branches", () => {
    const laptop = node({ id: "n1", name: "macbook" });
    const sandbox = node({ id: "n2", name: "api-vm", isolation_tier: "sandboxed" });
    const chats = [
      block({ id: "a", branch: "main", status: "completed", harness: "claude_code", target_node_id: "n1", updated_at: 10 }),
      block({ id: "b", branch: "feat/x", status: "running", harness: "codex", target_node_id: "n2", updated_at: 50 }),
      block({ id: "c", branch: "feat/x", status: "needs_approval", harness: "claude_code", target_node_id: null, updated_at: 30 }),
      block({ id: "d", branch: "main", status: "failed", harness: "codex", target_node_id: "n1", updated_at: 40, pinned_at: 999 }),
      block({ id: "arch", branch: "old", status: "running", harness: "claude_code", updated_at: 200 }),
    ];
    const t = projectTree({ lanes, chats, settled: new Set(), defaultBranch: "main" });

    // Flat: pinned first, then newest first; archived branch excluded.
    expect(flatChats(t, "all").chats.map((c) => c.id)).toEqual(["d", "b", "c", "a"]);
    expect(flatChats(t, "active").chats.map((c) => c.id)).toEqual(["d", "b", "c"]);
    expect(flatChats(t, "needs_you").chats.map((c) => c.id)).toEqual(["c"]);

    // Filtered branch nodes drop branches without matching chats.
    expect(filterBranchNodes(t, "needs_you").map((n) => n.branch)).toEqual(["feat/x"]);

    // Status grouping orders Needs you -> Working -> Failed -> Ready.
    const byStatus = groupedChats(t, "status", "all", [laptop, sandbox]);
    expect(byStatus.groups.map((g) => [g.label, g.chats.map((c) => c.id)])).toEqual([
      ["Needs you", ["c"]],
      ["Working", ["b"]],
      ["Failed", ["d"]],
      ["Ready", ["a"]],
    ]);

    // Agent grouping orders by most recent activity in each harness.
    const byAgent = groupedChats(t, "agent", "all", [laptop, sandbox]);
    expect(byAgent.groups.map((g) => [g.key, g.chats.map((c) => c.id)])).toEqual([
      ["codex", ["d", "b"]],
      ["claude_code", ["c", "a"]],
    ]);

    // Node grouping puts assigned nodes newest-first and unassigned last.
    const byNode = groupedChats(t, "node", "all", [laptop, sandbox]);
    expect(byNode.groups.map((g) => [g.label, g.key, g.chats.map((c) => c.id)])).toEqual([
      ["api-vm", "sandbox", ["b"]],
      ["macbook", "host", ["d", "a"]],
      ["Unassigned", "any", ["c"]],
    ]);

    // View parsing & summaries.
    expect(parseSidebarView("bad json")).toEqual({ groupBy: "branch", filter: "all" });
    expect(sidebarViewSummary({ groupBy: "branch", filter: "all" })).toBeNull();
    expect(sidebarViewSummary({ groupBy: "flat", filter: "needs_you" })).toBe("Flat · Needs you");
    expect(sidebarViewSummary({ groupBy: "status", filter: "all" })).toBe("By status");
  });
});
