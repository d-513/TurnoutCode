import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BranchGraph } from "../graph/BranchGraph";
import { ProjectView } from "../graph/ProjectView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled, settleChat } from "../../store/settled";
import { requestNewChat } from "../../components/Layout";
import { block, callBody, graph, lane, mockFetch, node, pr, project } from "../../test/fixtures";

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
    expect(screen.getByText("Quarantine")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Merge back/ })).toBeTruthy();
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
    await userEvent.click(screen.getByTitle(/^Force unlock lease/));
    expect(screen.getByRole("dialog").textContent).toContain("epoch to 3");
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

  it("ProjectView starts an inline chat on a new branch forked from the default branch", async () => {
    const fetch = mountProject();
    expect(await screen.findByText("3 branches · 4 chats")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: /^New chat(?! on)/ }));
    expect(screen.getByRole("form", { name: "New chat on main" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Add rate limiting");
    await userEvent.click(screen.getByRole("button", { name: "New branch" }));
    await userEvent.type(screen.getByLabelText("New branch name"), "feat/rl");
    expect(screen.getByRole("form", { name: "New chat on feat/rl" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Start" }));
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
  ])("the %s mode pill starts a session of that kind", async (mode, expected) => {
    const fetch = mountProject();
    await screen.findByText("3 branches · 4 chats");
    await userEvent.click(screen.getByRole("button", { name: "New chat on feat/a" }));
    await userEvent.click(within(screen.getByRole("radiogroup", { name: "Session mode" })).getByRole("radio", { name: mode }));
    expect(screen.getByRole("radio", { name: mode }).getAttribute("aria-checked")).toBe("true");
    expect(screen.getByTestId("mode-hint")).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Add audit log{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ ...expected, branch: "feat/a", prompt: "Add audit log" });
  });

  it("opens the composer on mount when the sidebar requested a new chat from another page", async () => {
    location.hash = "#/blocks/x"; // e.g. viewing a chat
    requestNewChat("p1"); // queues the request + navigates to the timeline
    await new Promise((r) => setTimeout(r, 0)); // its event fires before the timeline is listening
    mountProject();
    expect(await screen.findByRole("form", { name: "New chat on main" })).toBeTruthy();
  });
});
