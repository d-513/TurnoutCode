import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { NodesView } from "../nodes/NodesView";
import { buildNodeTree, activeBlocksByNode } from "../nodes/nodeTree";
import { joinCommand } from "../nodes/NodeModals";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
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
  it("maps running sessions to lease holders", () => {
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

const lease = { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 };

describe("NodesView", () => {
  it("renders the node tree with capabilities and running sessions", async () => {
    const run = block({ title: "Implement auth", status: "running" });
    const fetch = mockFetch({
      "GET /nodes": () => [host, child, off],
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([lane({ blocks: [run], lease })]),
      "POST /nodes/c1/destroy": () => ({ ...child, status: "destroying" }),
    });
    render(<NodesView />);
    expect(await screen.findByRole("heading", { name: "Nodes" })).toBeTruthy();
    expect(await screen.findByText("2 of 3 online")).toBeTruthy();
    const cards = screen.getAllByTestId("node-card");
    expect(cards.map((c) => within(c).getByRole("heading").textContent)).toEqual(["pve", "sandbox-1", "old-box"]);
    expect(within(cards[0]).getByText("proxmox")).toBeTruthy();
    expect(within(cards[0]).getByText("No runner")).toBeTruthy();
    expect(within(cards[0]).getByRole("button", { name: /Provision VM/ })).toBeTruthy();
    expect(within(cards[1]).getByText("claude")).toBeTruthy();
    expect(await within(cards[1]).findByText("Implement auth")).toBeTruthy();

    await userEvent.click(within(cards[1]).getByRole("button", { name: "Destroy" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /Destroy VM/ }));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/c1/destroy") && init?.method === "POST")).toBe(true);
  });

  it("shows an empty state when no nodes are connected", async () => {
    mockFetch({ "GET /nodes": () => [], "GET /projects": () => [] });
    render(<NodesView />);
    expect(await screen.findByText("No nodes connected")).toBeTruthy();
  });

  it("drains an online node", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [host, off],
      "GET /projects": () => [],
      "POST /nodes/h1/drain": () => ({ ...host, status: "draining" }),
    });
    render(<NodesView />);
    const cards = await screen.findAllByTestId("node-card");
    expect(within(cards[1]).queryByRole("button", { name: /Drain/ })).toBeNull(); // offline: no drain
    await userEvent.click(within(cards[0]).getByRole("button", { name: /Drain/ }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toMatch(/pve is draining/));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/h1/drain") && init?.method === "POST")).toBe(true);
    await waitFor(() => expect(within(screen.getAllByTestId("node-card")[0]).queryByRole("button", { name: /Drain/ })).toBeNull());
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
    expect(await screen.findByText("Connect vm-1")).toBeTruthy();
    expect((await screen.findByTestId("join-command")).textContent?.replace(/^\$ /, "")).toBe("turnoutd --hub hubep --join-token jt-secret --name vm-1");
    expect(screen.getByRole("button", { name: /Copy command/ })).toBeTruthy();
    expect(callBody(fetch, "POST /nodes/join-tokens")).toEqual({ name: "vm-1", parent_node_id: "h1" });
  });
});
