import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { NodesView } from "../nodes/NodesView";
import { buildNodeTree, activeBlocksByNode } from "../nodes/nodeTree";
import { joinCommand } from "../nodes/NodeModals";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, node, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const host = node({
  id: "h1",
  name: "pve",
  capabilities: { runner: null, providers: [{ kind: "proxmox", detail: "https://pve:8006" }] },
});
const child = node({ id: "c1", name: "sandbox-1", parent_node_id: "h1", isolation_tier: "sandboxed", provider_instance: "vm/9001" });
const off = node({ id: "o1", name: "old-box", status: "offline" });

describe("node tree helpers", () => {
  it("nests children under parents, online first", () => {
    const t = buildNodeTree([off, child, host]);
    expect(t.map((e) => e.node.name)).toEqual(["pve", "old-box"]);
    expect(t[0].children.map((e) => e.node.name)).toEqual(["sandbox-1"]);
  });
  it("maps running blocks to lease holders", () => {
    const run = block({ status: "running" });
    const m = activeBlocksByNode([
      graph([lane({ blocks: [run, block()], lease: { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 } })]),
    ]);
    expect(m.get("c1")).toEqual([run]);
  });
  it("joinCommand quotes names", () => {
    expect(joinCommand({ node_id: "n", token: "tok", hub_endpoint_id: "ep", expires_at: 0 }, "my box")).toBe(
      "turnoutd --hub ep --join-token tok --name 'my box'",
    );
  });
});

describe("NodesView", () => {
  it("renders the machine tree with capabilities and running blocks", async () => {
    const run = block({ title: "Implement auth", status: "running" });
    mockFetch({
      "GET /nodes": () => [host, child, off],
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () =>
        graph([lane({ blocks: [run], lease: { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 } })]),
    });
    render(<NodesView />);
    expect(await screen.findByText("2 of 3 online")).toBeTruthy();
    const cards = screen.getAllByTestId("node-card");
    expect(cards.map((c) => within(c).getByRole("heading").textContent)).toEqual(["pve", "sandbox-1", "old-box"]);
    expect(within(cards[0]).getByText("proxmox")).toBeTruthy();
    expect(within(cards[0]).getByText("disabled")).toBeTruthy();
    expect(within(cards[0]).getByRole("button", { name: /Provision child/ })).toBeTruthy();
    expect(within(cards[1]).getByText("Claude Code")).toBeTruthy();
    expect(await within(cards[1]).findByText("Implement auth")).toBeTruthy();
    expect(within(cards[1]).getByRole("button", { name: "Destroy" })).toBeTruthy();
  });

  it("generates a join token and shows the turnoutd command", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [host],
      "GET /projects": () => [],
      "POST /nodes/join-tokens": () => ({ node_id: "n9", token: "jt-secret", hub_endpoint_id: "hubep", expires_at: Date.now() + 3600_000 }),
    });
    render(<NodesView />);
    await screen.findByText("pve");
    await userEvent.click(screen.getByRole("button", { name: /Add node/ }));
    await userEvent.type(screen.getByLabelText("Node name"), "vm-1");
    await userEvent.selectOptions(screen.getByLabelText("Parent host"), "h1");
    await userEvent.click(screen.getByRole("button", { name: "Generate token" }));
    expect((await screen.findByTestId("join-command")).textContent).toBe("turnoutd --hub hubep --join-token jt-secret --name vm-1");
    expect(callBody(fetch, "POST /nodes/join-tokens")).toEqual({ name: "vm-1", parent_node_id: "h1" });
  });
});
