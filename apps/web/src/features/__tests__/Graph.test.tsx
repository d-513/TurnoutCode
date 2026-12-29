import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BranchGraph } from "../graph/BranchGraph";
import { ProjectView } from "../graph/ProjectView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled, settleChat } from "../../store/settled";
import { NewChatView } from "../graph/NewChatView";
import { block, callBody, graph, lane, mockFetch, openRunSettings, pick, node, pr, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const lease = { project_id: "p1", branch: "feat/a", holder_node_id: "n-laptop", lease_epoch: 2, active_count: 1, latest_seq: 7, base_commit: null, updated_at: 1 };

/** A chat from just now, so its branch counts as current. */
const recent = (o: Parameters<typeof block>[0]) => block({ created_at: Date.now() - 60_000, updated_at: Date.now() - 30_000, ...o });

function sample() {
  const chat = recent({ branch: "main", files_changed: 0, title: "Quick question" });
  const plan = recent({ branch: "feat/a", files_changed: 0, title: "Plan auth", status: "completed", created_at: Date.now() - 6 * 3_600_000 });
  const big = recent({ branch: "feat/a", files_changed: 9, lines_added: 400, title: "Implement auth", status: "running" });
  const merge = recent({ branch: "feat/a-offline-laptop", reconciling: true, files_changed: 1, title: "offline work", created_at: Date.now() - 6 * 3_600_000 });
  const g = graph(
    [
      lane({ branch: "main", blocks: [chat] }),
      lane({ branch: "feat/a", parent_branch: "main", blocks: [plan, big], lease, pr: pr({ branch: "feat/a", ci_status: "pending" }), behind_origin: 3, incoming: { commits: 3, authors: ["Anna"], way: null, can_rebase: false } }),
      lane({ branch: "feat/a-offline-laptop", parent_branch: "feat/a", blocks: [merge] }),
    ],
    [{ parent_block_id: plan.id, child_block_id: big.id, require_approval: true }],
  );
  return { g, chat, plan, big };
}

/** The "+" at a branch's Now offers a new chat first. */
async function newChatOn(branch: string) {
  await userEvent.click(screen.getByRole("button", { name: `Go on with ${branch}` }));
  await userEvent.click(within(screen.getByRole("menu", { name: `Go on with ${branch}` })).getByRole("menuitem", { name: /New chat/ }));
}

describe("BranchGraph", () => {
  it("renders branches, chats, edges, lease, PR/CI, behind and quarantine indicators", () => {
    const { g } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[node({ id: "n-laptop", name: "laptop" })]} />);
    expect(screen.getAllByTestId("lane")).toHaveLength(3);
    expect(screen.getAllByTestId("sheet")).toHaveLength(4);
    expect(screen.getAllByTestId("loops")).toHaveLength(1); // the plan and the task ran at the same time
    expect(screen.getAllByTestId("dep-edge")).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Bring 3 new commits by Anna into feat/a" })).toBeTruthy();
    expect(screen.getByRole("img", { name: "checks running" })).toBeTruthy();
    expect(screen.getByText("Recovered")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Merge feat/a-offline-laptop into feat/a" })).toBeTruthy();
  });

  it("settles a chat into a quiet mark on the timeline and unsettles it", async () => {
    const { g, chat } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    const card = screen.getByRole("link", { name: "Quick question, Answered" });
    await userEvent.click(within(card.parentElement!).getByRole("button", { name: "Settle chat" }));
    expect(isSettled(chat.id)).toBe(true);
    const dot = screen.getByRole("link", { name: "Quick question, Settled" });
    expect(dot.hasAttribute("data-settled")).toBe(true);
    await userEvent.click(within(dot.parentElement!).getByRole("button", { name: "Bring back" }));
    expect(isSettled(chat.id)).toBe(false);
    expect(screen.getByRole("link", { name: "Quick question, Answered" })).toBeTruthy();
  });

  it("settles and unsettles the chat the arrow keys are at with S", async () => {
    const { g, chat } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    screen.getByRole("region", { name: "Branch timeline" }).focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByTestId("peek").textContent).toContain("S settles it");
    await userEvent.keyboard("s");
    expect(isSettled(chat.id)).toBe(true);
    expect(screen.getByRole("link", { name: "Quick question, Settled" })).toBeTruthy();
    expect(screen.getByTestId("peek").textContent).toContain("S brings it back");
    await userEvent.keyboard("s");
    expect(isSettled(chat.id)).toBe(false);
  });

  it("offers Settle chat and Bring back in a menu on the chat, without hovering", async () => {
    const { g, chat } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    const card = screen.getByRole("link", { name: "Quick question, Answered" });
    fireEvent.contextMenu(card);
    await userEvent.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: /Settle chat/ }));
    expect(isSettled(chat.id)).toBe(true);
  });

  it("hides settled chats when asked", () => {
    const { g, chat } = sample();
    settleChat(chat.id);
    render(<BranchGraph project={project()} graph={g} nodes={[]} hideSettled />);
    expect(screen.queryByRole("link", { name: /Quick question/ })).toBeNull();
  });

  it("force-unlocks a lease after confirmation", async () => {
    const { g } = sample();
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "POST /projects/p1/leases/force-unlock": () => ({ ...lease, lease_epoch: 3, holder_node_id: null }) });
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Actions for feat/a" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Force unlock…" }));
    expect(screen.getByRole("dialog").textContent).toContain("feat/a-offline-<node>");
    await userEvent.click(screen.getByRole("button", { name: "Force unlock" }));
    expect(callBody(fetch, "POST /projects/p1/leases/force-unlock")).toEqual({ branch: "feat/a", grant_to: null });
    await waitFor(() => expect(appStore.get().graphs.p1.lanes[1].lease?.lease_epoch).toBe(3));
  });

  function mountProject() {
    const { g } = sample();
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "GET /projects/p1/graph": () => g,
      "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "new-1" }),
    });
    render(<ProjectView projectId="p1" />);
    return fetch;
  }

  it("the New chat page starts a chat on a new branch typed into the message bar", async () => {
    localStorage.clear();
    const { g } = sample();
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [node()],
      "GET /projects/p1/graph": () => g,
      "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "new-1" }),
    });
    render(<NewChatView projectId="p1" />);
    expect(await screen.findByRole("form", { name: "New chat on main" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Add rate limiting");
    await userEvent.click(screen.getByRole("button", { name: "Branch: main" }));
    await userEvent.keyboard("feat/rl");
    await userEvent.click(screen.getByRole("option", { name: /feat\/rl/ }));
    expect(screen.getByRole("form", { name: "New chat on feat/rl" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Starts from: main" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Start chat" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({
      title: "Add rate limiting",
      step: null,
      branch: "feat/rl",
      parent_branch: "main",
      harness: "claude_code",
      prompt: "Add rate limiting",
      depends_on: [],
    });
  });

  it("offers only runners as nodes and says where each one is", async () => {
    localStorage.clear();
    const { g } = sample();
    const runner = node().capabilities.runner;
    const ociVm = [{ kind: "oci" as const, available: true, capabilities: { containers: true, vms: true }, detail: "Podman (krun)" }];
    mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [
        node({ id: "srv", name: "server", capabilities: { runner: null, built_in: ociVm } }),
        node({ id: "box", name: "box", isolation_tier: "sandboxed", sandbox_backend: "srv/oci" }),
        node({ id: "new", name: "starting", isolation_tier: "sandboxed", sandbox_backend: "lab", status: "provisioning", capabilities: { runner: null, built_in: [] } }),
        node({ id: "pc", name: "pc", capabilities: { runner, built_in: ociVm } }),
        node({ id: "old", name: "old", status: "offline" }),
      ],
      "GET /projects/p1/graph": () => g,
    });
    render(<NewChatView projectId="p1" />);
    await waitFor(() => expect(appStore.get().nodes).toHaveLength(5));
    await inPanel();
    await userEvent.click(await screen.findByRole("button", { name: /^Node: / }));
    const options = within(screen.getByRole("listbox", { name: "Node" })).getAllByRole("option");
    expect(options.slice(1).map((o) => o.textContent)).toEqual([
      "pcStandalone computer, no isolation",
      "oldoffline",
      "boxShared sandbox",
    ]);
  });

  /** The node is chosen in the panel behind the agent button. */
  const inPanel = async () => {
    await screen.findByRole("button", { name: /^Agent and how it works/ });
    await openRunSettings();
  };

  describe("default node", () => {
    const win = window as { __TAURI_INTERNALS__?: unknown };
    afterEach(() => {
      delete win.__TAURI_INTERNALS__;
    });
    const open = (ids: string[]) => {
      mockFetch({
        "GET /projects": () => [project()],
        "GET /nodes": () => ids.map((id) => node({ id, name: id })),
        "GET /projects/p1/graph": () => sample().g,
      });
      return render(<NewChatView projectId="p1" />);
    };

    it("is this computer in the desktop app, until another is chosen, which is remembered", async () => {
      win.__TAURI_INTERNALS__ = { invoke: async (cmd: string) => (cmd === "daemon_status" ? { node_id: "mac" } : null) };
      // What the message bar saved before anyone chose a node.
      localStorage.setItem("turnout.composer.v1", JSON.stringify({ harness: "codex", permission: "", node: "" }));
      const first = open(["desk", "mac"]);
      await inPanel();
      await screen.findByRole("button", { name: "Node: mac" });
      await pick("Node", /^desk/);
      first.unmount();
      const second = open(["desk", "mac"]);
      await inPanel();
      await screen.findByRole("button", { name: "Node: desk" });
      await pick("Node", /^Any node/);
      second.unmount();
      open(["desk", "mac"]);
      await waitFor(() => expect(appStore.get().nodes).toHaveLength(2));
      await inPanel();
      expect(await screen.findByRole("button", { name: "Node: Any node" })).toBeTruthy();
    });

    it("goes back to this computer when the chosen node is gone", async () => {
      win.__TAURI_INTERNALS__ = { invoke: async () => ({ node_id: "mac" }) };
      localStorage.setItem("turnout.composer.v1", JSON.stringify({ node: "removed" }));
      open(["desk", "mac"]);
      await inPanel();
      expect(await screen.findByRole("button", { name: "Node: mac" })).toBeTruthy();
    });

    it("in a browser is the only computer, or any node when there are several", async () => {
      const one = open(["mac"]);
      await inPanel();
      await screen.findByRole("button", { name: "Node: mac" });
      one.unmount();
      resetAppStore();
      open(["desk", "mac"]);
      await waitFor(() => expect(appStore.get().nodes).toHaveLength(2));
      await inPanel();
      expect(await screen.findByRole("button", { name: "Node: Any node" })).toBeTruthy();
    });
  });

  it("a lane's New chat button starts a chat on that existing branch (no fork)", async () => {
    const fetch = mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    await newChatOn("feat/a");
    expect(screen.getByRole("form", { name: "New chat on feat/a" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Fix the login bug{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ step: null, branch: "feat/a", parent_branch: null, prompt: "Fix the login bug" });
  });

  it("a step goes with the first message, and the text stays the user's own", async () => {
    const fetch = mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    await newChatOn("feat/a");
    await pick("Step", /^Plan/);
    expect((screen.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("");
    expect(screen.getByRole("group", { name: "Plan step" }).textContent).toContain("writes a plan");
    await userEvent.type(screen.getByLabelText("Prompt"), "Add audit log{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({
      step: "plan",
      step_input: { plan: null, base: null, problems: [] },
      branch: "feat/a",
      prompt: "Add audit log",
    });
  });

  it("typing /build chooses the Build step", async () => {
    const fetch = mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    await newChatOn("feat/a");
    await userEvent.type(screen.getByLabelText("Prompt"), "/build ");
    expect(screen.getByRole("button", { name: /^Step: / }).textContent).toContain("Build");
    expect((screen.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("");
    await userEvent.type(screen.getByLabelText("Prompt"), "the login{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ step: "build", step_input: { plan: null }, prompt: "the login" });
  });

  it("creates a branch without a prompt and selects it on the timeline", async () => {
    const { g } = sample();
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "GET /projects/p1/graph": () => g,
      "POST /projects/p1/branches": (b) => lane({ branch: (b as { name: string }).name, parent_branch: "feat/a", on_hub: true, created_at: Date.now(), last_activity_at: Date.now() }),
    });
    render(<ProjectView projectId="p1" />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for feat/a" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "New branch from here…" }));
    const create = () => screen.getByRole("button", { name: "Create branch" }) as HTMLButtonElement;
    const name = screen.getByLabelText("Name");
    await userEvent.type(name, "feat/a");
    expect(screen.getByText("There is already a branch called feat/a.")).toBeTruthy();
    expect(create().disabled).toBe(true);
    await userEvent.clear(name);
    await userEvent.type(name, "fix the login ");
    expect(screen.getByText("fix-the-login")).toBeTruthy();
    await userEvent.click(create());
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(callBody(fetch, "POST /projects/p1/branches")).toEqual({ name: "fix-the-login", from: "feat/a" });
    expect(screen.getByRole("button", { name: "Branch fix-the-login" }).getAttribute("aria-pressed")).toBe("true");
  });

  it("signals uncommitted work at the tip and on the name, and opens quick-commit with a link to inspect diffs", async () => {
    const dirty = { files: 3, node_name: "laptop", node_online: false, synced_at: Date.now() - 120_000 };
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/d", parent_branch: "main", blocks: [recent({ branch: "feat/d", created_at: Date.now() - 6 * 3_600_000 })], dirty })]);
    mockFetch({
      "GET /projects/p1/code/diff": () => ({ commit: null, truncated: false, files: [] }),
      "POST /projects/p1/code/commit/suggest": () => ({ message: "Save work", agent: null, groups: [] }),
    });
    const before = location.hash;
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    expect(screen.getAllByTestId("uncommitted-tip")).toHaveLength(1);
    const badge = screen.getByTestId("uncommitted");
    expect(badge.textContent).toBe("3 uncommittedoffline");
    // On the timeline its words are for the read-out, not the browser's tooltip.
    expect(badge.title).toBe("");
    expect(badge.dataset.peek).toContain("laptop is offline");
    // Clicking opens the unified quick-commit popover instead of redirecting to Code.
    await userEvent.click(badge);
    expect(location.hash).toBe(before);
    const dialog = await screen.findByRole("dialog", { name: "Commit on feat/d" });
    expect(within(dialog).getByRole("link", { name: "Inspect diff" }).getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fd&view=changes");
  });

  it("says what git left unfinished, and hands it to an agent on that branch", async () => {
    const dirty = { files: 4, node_name: "pc", node_online: true, synced_at: Date.now(), unfinished: { kind: "merge" as const, theirs: "main", conflicts: ["src/a.ts", "src/b.ts"] } };
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/d", parent_branch: "main", blocks: [recent({ branch: "feat/d", harness: "codex", created_at: Date.now() - 3 * 3_600_000 })], dirty })]);
    const fetch = mockFetch({ "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "fin-1" }) });
    render(<BranchGraph project={project()} graph={g} nodes={[node({ id: "n-pc", name: "pc" })]} />);
    const note = within(screen.getByTestId("unfinished"));
    expect(note.getByText("Merge of main unfinished, 2 conflicts")).toBeTruthy();
    expect(note.getByRole("link", { name: "See conflicts" }).getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fd&view=changes");
    await userEvent.click(note.getByRole("button", { name: "Let an agent finish it" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/fin-1"));
    const body = callBody(fetch, "POST /projects/p1/blocks") as { prompt: string };
    expect(body).toMatchObject({ branch: "feat/d", step: null, harness: "codex", target_node_id: "n-pc", title: "Finish the merge of main" });
    for (const part of ["- src/a.ts", "- src/b.ts", "both sides", "git commit --no-edit", "Don't abort"]) expect(body.prompt).toContain(part);
  });

  it("keeps the chats of a deleted branch in sight, without anything to do on it", () => {
    const g = graph([lane({ branch: "main", on_hub: true }), lane({ branch: "feat/gone", parent_branch: "main", on_hub: false, on_origin: false, blocks: [recent({ branch: "feat/gone", title: "Old try" })] })]);
    render(<BranchGraph project={project()} graph={g} nodes={[]} panel />);
    expect(screen.getByRole("button", { name: "Branch feat/gone, deleted" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "Old try, Answered" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Go on with feat/gone" })).toBeNull();
    expect(screen.getByText("Deleted")).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "Actions for feat/gone" })).toHaveLength(1); // "Show on the timeline", in the list
  });

  it("zooms with keys and buttons, and remembers it per project", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<BranchGraph project={project()} graph={sample().g} nodes={[]} />);
      // The zoom is saved 300 ms after it stops moving, and it eases there over many animation frames.
      // One frame per act: the ease reads what the last frame rendered.
      const settle = async () => {
        for (let i = 0; i < 100; i++) await act(() => vi.advanceTimersByTimeAsync(16));
      };
      const key = "turnout.timeline.zoom.p1";
      await userEvent.keyboard("+");
      await settle();
      expect(Number(localStorage.getItem(key))).toBeGreaterThan(100);
      await userEvent.keyboard("0");
      await settle();
      expect(localStorage.getItem(key)).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Zoom out" }));
      await settle();
      expect(Number(localStorage.getItem(key))).toBeLessThan(80);
    } finally {
      vi.useRealTimers();
    }
  });

  it("moves between branches and chats with the arrow keys", async () => {
    const { g, big } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    screen.getByRole("region", { name: "Branch timeline" }).focus();
    await userEvent.keyboard("{ArrowDown}");
    // What the keys are at says the read-out next to it; the bar names the branch.
    expect(screen.getByTestId("peek").textContent).toContain("Quick question");
    expect(screen.getByTestId("peek").textContent).toContain("Enter opens it");
    expect(screen.getByTestId("readout").textContent).toContain("main");
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByTestId("peek").textContent).toMatch(/Plan auth|Implement auth/);
    await userEvent.keyboard("{ArrowRight}{ArrowRight}{Enter}");
    expect(location.hash).toBe(`#/blocks/${big.id}`);
  });

  it("shows that a branch is being reconciled and blocks pushing while origin is ahead", async () => {
    const fix = recent({ id: "fix-1", branch: "feat/m", reconciling: true, status: "running" });
    const reconcile = { block_id: "fix-1", source: "origin/feat/m", from: null, paths: ["src/a.ts"], approve: false, then: [], since: Date.now() };
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/m", parent_branch: "main", blocks: [fix], on_origin: true, behind_origin: 2, ahead_origin: 1, reconcile })]);
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    expect(screen.getByRole("link", { name: "Reconciling" }).getAttribute("href")).toBe("#/blocks/fix-1");
    await userEvent.click(screen.getByRole("button", { name: "Actions for feat/m" }));
    expect((screen.getByRole("menuitem", { name: "Push to origin (pull first)" }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByRole("menuitem", { name: "Bring in 2 new commits…" })).toBeTruthy();
  });

  it("offers what to do when origin rewrote a branch, without own commits to put on top", async () => {
    const rewritten = (mine: number) =>
      graph([lane({ branch: "main" }), lane({ branch: "feat/m", parent_branch: "main", on_origin: true, origin_rewritten: { here: false, mine, theirs: 1, dropped: 1 } })]);
    const items = () => screen.getAllByRole("menuitem").map((m) => m.textContent);
    const { rerender } = render(<BranchGraph project={project()} graph={rewritten(2)} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Actions for feat/m" }));
    expect(items()).toEqual(expect.arrayContaining(["Take origin's, put my 2 commits on top", "Take origin's (keep mine aside)", "Keep mine (replace origin's)"]));
    await userEvent.keyboard("{Escape}");
    rerender(<BranchGraph project={project()} graph={rewritten(0)} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Actions for feat/m" }));
    expect(items().filter((t) => t?.includes("origin's"))).toEqual(["Take origin's", "Keep mine (replace origin's)"]);
  });

  it("brings in new commits the other way, and hands it to an agent when both sides clash", async () => {
    const incoming = { commits: 2, authors: ["Anna", "Ben"], way: "rebase" as const, can_rebase: true };
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/m", parent_branch: "main", blocks: [recent({ branch: "feat/m", harness: "codex" })], on_origin: true, behind_origin: 2, ahead_origin: 1, incoming })]);
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const chat = recent({ id: "fix-2", branch: "feat/m", reconciling: true, status: "running" });
    const fetch = mockFetch({
      "POST /projects/p1/branches/pull": (b) => ({
        outcome: "conflicts",
        conflicts: ["src/a.ts"],
        commit: null,
        merged: [],
        stopped_at: "origin/feat/m",
        remaining: [],
        chat: (b as { reconcile: unknown }).reconcile ? chat : null,
      }),
    });
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Bring 2 new commits by Anna and Ben into feat/m" }));
    expect(screen.getByRole("dialog").textContent).toContain("Anna and Ben added 2 commits");
    expect((screen.getByRole("radio", { name: /Put this branch's commits on top/ }) as HTMLInputElement).checked).toBe(true);
    await userEvent.click(screen.getByRole("radio", { name: /Merge them/ }));
    expect(screen.getByRole("dialog").textContent).toContain("in this project from now on");
    await userEvent.click(screen.getByRole("button", { name: "Bring in" }));
    expect(await screen.findByText("src/a.ts")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Reconcile them" }));
    expect((await screen.findByRole("link", { name: "Open the chat" })).getAttribute("href")).toBe("#/blocks/fix-2");
    const bodies = fetch.mock.calls.map(([, i]) => JSON.parse(String(i?.body)));
    expect(bodies).toEqual([
      { branch: "feat/m", reconcile: null, way: "merge" },
      { branch: "feat/m", reconcile: { chat: null, harness: "codex", approve: false }, way: "merge" },
    ]);
  });

  it("draws no line for a merge that isn't finished, and says on the branch when it needs you", () => {
    const fix = recent({ id: "fix-3", branch: "main", reconciling: true, status: "completed" });
    const reconcile = { block_id: "fix-3", source: "feat/x", from: "feat/x", paths: ["src/a.ts"], approve: false, then: [], since: Date.now() };
    const g = graph([lane({ branch: "main", blocks: [fix], reconcile }), lane({ branch: "feat/x", parent_branch: "main", blocks: [recent({ branch: "feat/x" })] })]);
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    expect(screen.queryAllByTestId("merge-edge")).toHaveLength(0);
    expect(screen.getByRole("link", { name: "Merge needs you" }).getAttribute("href")).toBe("#/blocks/fix-3");
  });

  it("every branch end can be brought into another branch, not only those at Now", async () => {
    const old = Date.now() - 3 * 86_400_000;
    const g = graph([
      lane({ branch: "main", blocks: [recent({ branch: "main" })] }),
      lane({ branch: "feat/old", parent_branch: "main", blocks: [block({ branch: "feat/old", created_at: old, updated_at: old })] }),
    ]);
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "POST /projects/p1/branches/merge/preview": () => [], "GET /projects/p1/graph": () => g });
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Bring feat/old into another branch" }));
    expect(screen.getByRole("dialog", { name: "Bring together" })).toBeTruthy();
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/branches/merge/preview")).toEqual({ heads: ["feat/old"], base: "main" }));
  });

  it("keeps a branch up to date with its base, and a conflict there needs you", async () => {
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/k", parent_branch: "main", blocks: [recent({ branch: "feat/k" })] })]);
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "PUT /projects/p1/branches/follow": () => null, "GET /projects/p1/graph": () => g, "POST /projects/p1/branches/merge/preview": () => [] });
    const { rerender } = render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Actions for feat/k" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Keep up to date with main" }));
    await waitFor(() => expect(callBody(fetch, "PUT /projects/p1/branches/follow")).toEqual({ branch: "feat/k", base: "main" }));

    const stuck = graph([lane({ branch: "main" }), lane({ branch: "feat/k", parent_branch: "main", blocks: [recent({ branch: "feat/k" })], follow: { base: "main", conflicts: ["src/a.ts"] } })]);
    rerender(<BranchGraph project={project()} graph={stuck} nodes={[]} />);
    await userEvent.click(screen.getByRole("button", { name: "Needs you" }));
    expect(screen.getByRole("dialog", { name: "Bring together" })).toBeTruthy();
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/branches/merge/preview")).toEqual({ heads: ["main"], base: "feat/k" }));
  });

  it("moves a branch whose parent was squashed onto main, and shows tags", async () => {
    const g = graph([lane({ branch: "main" }), lane({ branch: "feat/b", parent_branch: "feat/a", blocks: [recent({ branch: "feat/b" })], restack: { parent: "feat/a", onto: "main", commits: 2 } })]);
    g.tags = [{ name: "v1.2", commit: "abc", branch: "main", at: Date.now() - 60_000 }];
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "POST /projects/p1/branches/restack": () => ({ outcome: "merged", conflicts: [], commit: "def", chat: null }), "GET /projects/p1/graph": () => g });
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    expect(screen.getByTestId("tag").textContent).toBe("v1.2");
    await userEvent.click(screen.getByRole("button", { name: "Move onto main" }));
    expect(screen.getByRole("dialog").textContent).toContain("Its own 2 commits go on top of main");
    await userEvent.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    const [, init] = fetch.mock.calls.find(([u]) => String(u).includes("restack"))!;
    expect(JSON.parse(String(init?.body)).branch).toBe("feat/b");
  });

  it("lists every branch in one panel; a mark on the timeline opens it at its branches", async () => {
    const old = Date.now() - 200 * 86_400_000;
    const tip = (subject: string) => ({ sha: "abc1234", subject, body: "", author: "Ana", committed_at: old, parents: [], on_origin: true });
    const many = Array.from({ length: 500 }, (_, i) => lane({ branch: `old/${i}`, on_hub: false, on_origin: true, tip: tip(`Change ${i}`), last_activity_at: old }));
    mockFetch({ "GET /projects": () => [project()], "GET /nodes": () => [], "GET /projects/p1/graph": () => graph([lane({ branch: "main", blocks: [recent({ created_at: Date.now(), updated_at: Date.now() })] }), ...many]) });
    render(<ProjectView projectId="p1" />);
    await userEvent.click(await screen.findByRole("button", { name: /^500 quiet branches/ }));
    expect(screen.getAllByTestId("lane")).toHaveLength(1);
    const panel = within(screen.getByRole("region", { name: "All branches" }));
    expect(panel.getByText(/^500 quiet branches/)).toBeTruthy();
    expect(panel.getAllByRole("listitem").length).toBeLessThan(60);
    await userEvent.type(panel.getByRole("searchbox", { name: "Search branches" }), "change 321");
    expect(panel.getAllByRole("listitem")).toHaveLength(1);
    expect(panel.getByText("Only on origin")).toBeTruthy();
    await userEvent.click(panel.getByRole("button", { name: "Show old/321 on the timeline" }));
    expect(screen.getAllByTestId("lane").map((l) => l.dataset.branch)).toEqual(["main", "old/321"]);
  });

  it("shows each branch's commits below its line; one opens in the Code page, a gathering lists them", async () => {
    const t = Date.now();
    const tipOf = (sha: string) => ({ sha, subject: "x", body: "", author: "Ana", committed_at: t - 60_000, parents: [], on_origin: false });
    const g = graph([
      lane({ branch: "main", tip: tipOf("m1") }),
      lane({ branch: "feat/c", parent_branch: "main", created_at: t - 3 * 3_600_000, tip: tipOf("c3"), blocks: [recent({ branch: "feat/c", created_at: t - 2 * 3_600_000 })] }),
    ]);
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const commit = (sha: string, ago: number, subject: string) => ({ sha: `${sha}00000000`, parents: [], author: "Ana", subject, at: t - ago });
    const fetch = mockFetch({
      "POST /projects/p1/graph/commits": () => [
        // Two at once gather; one long before stands alone.
        { branch: "feat/c", more: false, commits: [commit("c3", 60_000, "Third"), commit("c2", 61_000, "Second"), commit("c1", 2.5 * 3_600_000, "First")] },
      ],
    });
    render(<BranchGraph project={project()} graph={g} nodes={[]} />);
    const one = await screen.findByRole("button", { name: /^Commit on feat\/c: First, Ana/ });
    expect(callBody(fetch, "POST /projects/p1/graph/commits")).toEqual({ branches: ["main", "feat/c"], limit: null });
    // What it is shows next to it, not in the browser's tooltip.
    expect(one.title).toBe("");
    act(() => one.focus());
    expect(screen.getByTestId("peek").textContent).toContain("First");
    expect(screen.getByTestId("peek").textContent).toContain("Enter shows it on the Code page");
    act(() => one.blur());
    expect(screen.queryByTestId("peek")).toBeNull();
    await userEvent.click(one);
    expect(location.hash).toBe("#/projects/p1/code?branch=feat%2Fc&commit=c100000000");
    await userEvent.click(screen.getByRole("button", { name: /^2 commits on feat\/c/ }));
    const list = within(screen.getByRole("menu", { name: "2 commits on feat/c" }));
    expect(list.getAllByRole("menuitem").map((b) => b.textContent)).toEqual([expect.stringContaining("Third"), expect.stringContaining("Second"), "Zoom in on them"]);
    await userEvent.click(list.getByRole("menuitem", { name: /Second/ }));
    expect(location.hash).toBe("#/projects/p1/code?branch=feat%2Fc&commit=c200000000");
  });

  it("the + of a branch offers a new chat, a new branch and more", async () => {
    const fetch = mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    await userEvent.click(screen.getByRole("button", { name: "Go on with feat/a" }));
    const menu = within(screen.getByRole("menu", { name: "Go on with feat/a" }));
    expect(menu.getAllByRole("menuitem").map((b) => b.textContent)).toEqual(["New chatC", "New branch from here…B", "Merge into main…"]);
    await userEvent.keyboard("b");
    expect(screen.getByRole("dialog", { name: "New branch" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Name"), "feat/a2");
    expect(screen.getByRole("button", { name: "Starts from: feat/a" })).toBeTruthy();
    expect(() => callBody(fetch, "POST /projects/p1/blocks")).toThrow();
  });

  it("the message bar floats by the +, takes no room, and Esc closes it with the draft kept", async () => {
    mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    const canvas = () => screen.getByRole("region", { name: "Branch timeline" }).firstElementChild as HTMLElement;
    const before = canvas().style.width;
    await newChatOn("feat/a");
    const bar = screen.getByTestId("floating-composer");
    expect(within(bar).getByRole("form", { name: "New chat on feat/a" })).toBeTruthy();
    // Outside the canvas: nothing on the timeline moves for it.
    expect(canvas().contains(bar)).toBe(false);
    expect(canvas().style.width).toBe(before);
    await userEvent.type(screen.getByLabelText("Prompt"), "Half a thought");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByTestId("floating-composer")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Go on with feat/a" })));
    await newChatOn("feat/a");
    expect((screen.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Half a thought");
  });

  it("refreshes from origin on demand and says when it last did", async () => {
    const fetch = mountProject();
    await screen.findByRole("button", { name: "All branches (3)" });
    fetch.mockImplementationOnce(async () => new Response(JSON.stringify({ prs_synced: true, updated_prs: [], updated_branches: [] }), { status: 200 }));
    await userEvent.click(screen.getByRole("button", { name: "Refresh from origin" }));
    expect(await screen.findByText("synced just now")).toBeTruthy();
    expect(callBody(fetch, "POST /projects/p1/sync")).toBeUndefined();
  });
});
