import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BranchGraph } from "../graph/BranchGraph";
import { ProjectView } from "../graph/ProjectView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled, settleChat } from "../../store/settled";
import { NewChatView } from "../graph/NewChatView";
import { block, callBody, graph, lane, mockFetch, pick, node, pr, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const lease = { project_id: "p1", branch: "feat/a", holder_node_id: "n-laptop", lease_epoch: 2, active_count: 1, latest_seq: 7, base_commit: null, updated_at: 1 };

function sample() {
  const chat = block({ branch: "main", kind: "chat", files_changed: 0, title: "Quick question" });
  const plan = block({ branch: "feat/a", kind: "plan", files_changed: 0, title: "Plan auth", status: "completed" });
  const big = block({ branch: "feat/a", kind: "task", files_changed: 9, lines_added: 400, title: "Implement auth", status: "running" });
  const merge = block({ branch: "feat/a-offline-laptop", kind: "merge", files_changed: 1, title: "offline work" });
  const g = graph(
    [
      lane({ branch: "main", blocks: [chat] }),
      lane({ branch: "feat/a", parent_branch: "main", blocks: [plan, big], lease, pr: pr({ branch: "feat/a", ci_status: "pending" }), behind_origin: 3 }),
      lane({ branch: "feat/a-offline-laptop", parent_branch: "feat/a", blocks: [merge] }),
    ],
    [{ parent_block_id: plan.id, child_block_id: big.id, require_approval: true }],
  );
  return { g, chat, plan, big };
}

describe("BranchGraph", () => {
  it("renders lanes, visual weights, edges, lease, PR/CI, behind and quarantine indicators", () => {
    const { g } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[node({ id: "n-laptop", name: "laptop" })]} collapseDots={false} />);
    expect(screen.getAllByTestId("lane")).toHaveLength(3);
    expect(document.querySelectorAll('[data-weight="micro_dot"]')).toHaveLength(1);
    expect(document.querySelectorAll('[data-weight="card"]')).toHaveLength(2); // dependency parent + gated child
    expect(document.querySelectorAll('[data-weight="pill"]')).toHaveLength(1);
    expect(screen.getAllByTestId("dep-edge")).toHaveLength(1);
    expect(screen.getByText("laptop")).toBeTruthy();
    expect(screen.getByText("3 behind")).toBeTruthy();
    expect(screen.getByRole("img", { name: "CI pending" })).toBeTruthy();
    expect(screen.getByText("Recovered")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Merge feat/a-offline-laptop into feat/a" })).toBeTruthy();
  });

  it("settles a chat into a quiet dot on the timeline and unsettles it", async () => {
    const { g, chat } = sample();
    render(<BranchGraph project={project()} graph={g} nodes={[]} collapseDots={false} />);
    const card = screen.getByRole("link", { name: "Quick question — Completed" });
    await userEvent.click(within(card.parentElement!).getByRole("button", { name: "Settle chat" }));
    expect(isSettled(chat.id)).toBe(true);
    const dot = screen.getByRole("link", { name: "Quick question — Settled" });
    expect(dot.hasAttribute("data-settled")).toBe(true);
    await userEvent.click(within(dot.parentElement!).getByRole("button", { name: "Unsettle" }));
    expect(isSettled(chat.id)).toBe(false);
    expect(screen.getByRole("link", { name: "Quick question — Completed" })).toBeTruthy();
  });

  it("hides settled chats when asked", () => {
    const { g, chat } = sample();
    settleChat(chat.id);
    render(<BranchGraph project={project()} graph={g} nodes={[]} collapseDots={false} hideSettled />);
    expect(screen.queryByRole("link", { name: /Quick question/ })).toBeNull();
  });

  it("force-unlocks a lease after confirmation", async () => {
    const { g } = sample();
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "POST /projects/p1/leases/force-unlock": () => ({ ...lease, lease_epoch: 3, holder_node_id: null }) });
    render(<BranchGraph project={project()} graph={g} nodes={[]} collapseDots={false} />);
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
      kind: "chat",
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
    const incus = [{ kind: "incus" as const }];
    mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [
        node({ id: "srv", name: "server", capabilities: { runner: null, providers: incus } }),
        node({ id: "box", name: "box", isolation_tier: "sandboxed", parent_node_id: "srv" }),
        node({ id: "new", name: "starting", isolation_tier: "sandboxed", parent_node_id: "srv", status: "provisioning", capabilities: { runner: null, providers: [] } }),
        node({ id: "pc", name: "pc", capabilities: { runner, providers: incus } }),
        node({ id: "old", name: "old", status: "offline" }),
      ],
      "GET /projects/p1/graph": () => g,
    });
    render(<NewChatView projectId="p1" />);
    await waitFor(() => expect(appStore.get().nodes).toHaveLength(5));
    await userEvent.click(await screen.findByRole("button", { name: /^Node: / }));
    const options = within(screen.getByRole("listbox", { name: "Node" })).getAllByRole("option");
    expect(options.slice(1).map((o) => o.textContent)).toEqual([
      "pcDirectly on pc, no isolation",
      "oldDirectly on old, no isolation · offline",
      "boxSandbox on server",
    ]);
  });

  it("a lane's New chat button starts a chat on that existing branch (no fork)", async () => {
    const fetch = mountProject();
    await screen.findByText("3 branches · 4 chats");
    await userEvent.click(screen.getByRole("button", { name: "New chat on feat/a" }));
    expect(screen.getByRole("form", { name: "New chat on feat/a" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Fix the login bug{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ kind: "chat", branch: "feat/a", parent_branch: null, prompt: "Fix the login bug" });
  });

  it.each([
    ["Plan", { kind: "plan", plan_mode: true }],
    ["Task", { kind: "task", plan_mode: false }],
  ])("the %s mode starts a session of that kind", async (mode, expected) => {
    const fetch = mountProject();
    await screen.findByText("3 branches · 4 chats");
    await userEvent.click(screen.getByRole("button", { name: "New chat on feat/a" }));
    await pick("Mode", new RegExp(`^${mode}`));
    await userEvent.type(screen.getByLabelText("Prompt"), "Add audit log{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ ...expected, branch: "feat/a", prompt: "Add audit log" });
  });
});
