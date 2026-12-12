import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BranchGraph } from "../graph/BranchGraph";
import { ProjectView } from "../graph/ProjectView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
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

  it("force-unlocks a lease after confirmation", async () => {
    const { g } = sample();
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mockFetch({ "POST /projects/p1/leases/force-unlock": () => ({ ...lease, lease_epoch: 3, holder_node_id: null }) });
    render(<BranchGraph project={project()} graph={g} nodes={[]} collapseDots={false} />);
    await userEvent.click(screen.getByTitle("Force unlock lease"));
    expect(screen.getByRole("dialog").textContent).toContain("epoch to 3");
    await userEvent.click(screen.getByRole("button", { name: "Force unlock" }));
    expect(callBody(fetch, "POST /projects/p1/leases/force-unlock")).toEqual({ branch: "feat/a", grant_to: null });
    await waitFor(() => expect(appStore.get().graphs.p1.lanes[1].lease?.lease_epoch).toBe(3));
  });

  it("ProjectView loads the graph and creates a block", async () => {
    const { g } = sample();
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "GET /projects/p1/graph": () => g,
      "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "new-1" }),
    });
    render(<ProjectView projectId="p1" />);
    expect(await screen.findByText("3 branches · 4 blocks")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: /New block/ }));
    await userEvent.type(screen.getByLabelText("Prompt"), "Add rate limiting");
    await userEvent.type(screen.getByLabelText("New branch name"), "feat/rl");
    await userEvent.click(screen.getByRole("button", { name: "Create block" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({
      title: "Add rate limiting",
      kind: "task",
      branch: "feat/rl",
      parent_branch: "main",
      harness: "claude_code",
      prompt: "Add rate limiting",
      depends_on: [],
    });
  });
});
