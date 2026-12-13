import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { NodesView } from "../nodes/NodesView";
import { activeSessionsByNode, groupNodes } from "../nodes/nodeTree";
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
const child = node({
  id: "c1",
  name: "sandbox-1",
  parent_node_id: "h1",
  isolation_tier: "sandboxed",
  provider_instance: "vm/9001",
});
const off = node({ id: "o1", name: "old-box", status: "offline" });
const incus = { kind: "incus" as const, detail: "/run/incus" };
const pc = node({ id: "pc", name: "pc", capabilities: { ...off.capabilities, providers: [incus] } });
const lost = node({ id: "l1", name: "lost", parent_node_id: "gone", isolation_tier: "sandboxed" });
const bare = node({ id: "b1", name: "bare", capabilities: { runner: null, providers: [] } });

describe("node roles", () => {
  it("splits runners from providers, a dual computer in both, and loses no node", () => {
    const g = groupNodes([off, lost, child, host, pc, bare]);
    expect(g.runners.map((n) => n.name)).toEqual(["pc", "old-box"]);
    expect(g.providers.map((p) => [p.node.name, p.sandboxes.map((n) => n.name)])).toEqual([
      ["bare", []],
      ["pc", []],
      ["pve", ["sandbox-1"]],
    ]);
    expect(g.orphans.map((n) => n.name)).toEqual(["lost"]);
  });
  it("keeps sandboxes under a computer whose provider role was switched off", () => {
    const laptop = node({ id: "h1", name: "laptop" });
    expect(groupNodes([laptop, child]).providers).toEqual([{ node: laptop, sandboxes: [child] }]);
  });
  it("maps running sessions to lease holders", () => {
    const run = block({ status: "running" });
    const m = activeSessionsByNode([
      graph([lane({ blocks: [run, block()], lease: { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 } })]),
    ]);
    expect(m.get("c1")).toEqual([run]);
  });
  it("joinCommand quotes names and switches off the roles not wanted", () => {
    const t = { node_id: "n", token: "tok", hub_endpoint_id: "ep", expires_at: 0 };
    expect(joinCommand(t, "my box", { chats: true, sandboxes: true })).toBe("turnoutd --hub ep --join-token tok --name 'my box'");
    expect(joinCommand(t, "a", { chats: true, sandboxes: false })).toBe("turnoutd --hub ep --join-token tok --name a --no-provider");
    expect(joinCommand(t, "a", { chats: false, sandboxes: true })).toBe("turnoutd --hub ep --join-token tok --name a --no-runner");
  });
});

const lease = { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 };

describe("NodesView", () => {
  const section = (name: string) => within(screen.getByRole("region", { name }));
  const card = (name: string) => screen.getByRole("article", { name });

  it("shows sandboxes inside their provider, and no chat features on a provider-only node", async () => {
    const run = block({ title: "Implement auth", status: "running" });
    const fetch = mockFetch({
      "GET /nodes": () => [host, child, off],
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([lane({ blocks: [run], lease })]),
      "POST /nodes/c1/destroy": () => ({ ...child, status: "destroying" }),
    });
    render(<NodesView />);
    expect(await screen.findByText("2 of 3 online")).toBeTruthy();
    expect(section("Runners").getAllByRole("article").map((a) => a.getAttribute("aria-label"))).toEqual(["Runner old-box"]);

    const pve = card("Provider pve");
    expect(section("Sandbox providers").getAllByTestId("provider-card")).toEqual([pve]);
    const head = within(pve.querySelector("header")!);
    expect(head.getByText("Proxmox")).toBeTruthy();
    expect(head.getByText(/Runs no chats itself/)).toBeTruthy();
    expect(within(pve).getByRole("button", { name: "New sandbox" })).toBeTruthy();

    const sandbox = within(pve).getByRole("article", { name: "Runner sandbox-1" });
    expect(within(sandbox).getByText("claude")).toBeTruthy();
    expect(await within(sandbox).findByText("Implement auth")).toBeTruthy();
    expect(within(sandbox).getByText("1 running chat")).toBeTruthy();
    // Drain and agents belong to the runner inside, not to the provider.
    expect(within(pve).getAllByRole("button", { name: "Drain" })).toHaveLength(1);
    expect(within(pve).getAllByText("Agents")).toHaveLength(1);

    await userEvent.click(within(sandbox).getByRole("button", { name: "Destroy" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /Destroy sandbox/ }));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/c1/destroy") && init?.method === "POST")).toBe(true);
  });

  it("removes a computer that is gone, but only while it is offline", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [pc, off],
      "GET /projects": () => [],
      [`POST /nodes/${off.id}/destroy`]: () => ({ ...off, status: "destroying" }),
    });
    render(<NodesView />);
    await screen.findByText("1 of 2 online");
    expect(within(card("Runner pc")).queryByRole("button", { name: "Remove" })).toBeNull();
    await userEvent.click(within(card("Runner old-box")).getByRole("button", { name: "Remove" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove node" }));
    expect(fetch.mock.calls.some(([u]) => String(u).endsWith(`/nodes/${off.id}/destroy`))).toBe(true);
  });

  it("lists a computer with both roles twice, cross-linked, each with its own actions", async () => {
    mockFetch({ "GET /nodes": () => [pc, lost], "GET /projects": () => [] });
    render(<NodesView />);
    await screen.findByText("2 of 2 online");
    const runner = within(card("Runner pc"));
    const provider = within(card("Provider pc"));
    expect(runner.queryByText("Incus")).toBeNull();
    expect(runner.queryByRole("button", { name: "New sandbox" })).toBeNull();
    expect(runner.queryByRole("button", { name: "Destroy" })).toBeNull();
    expect(provider.queryByText("claude")).toBeNull();
    expect(provider.queryByRole("button", { name: "Drain" })).toBeNull();
    await userEvent.click(runner.getByRole("button", { name: "Also launches sandboxes" }));
    expect(document.activeElement).toBe(card("Provider pc"));
    expect(section("Sandboxes without a provider").getByRole("article", { name: "Runner lost" })).toBeTruthy();
  });

  it("explains how to get each role when there are no nodes", async () => {
    mockFetch({ "GET /nodes": () => [], "GET /projects": () => [] });
    render(<NodesView />);
    expect(await screen.findByText("No runners")).toBeTruthy();
    expect(screen.getByText("No sandbox providers")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Add provider" }));
    expect((screen.getByRole("checkbox", { name: "Run chats on it" }) as HTMLInputElement).checked).toBe(false);
    expect((screen.getByRole("checkbox", { name: "Launch sandboxes on it" }) as HTMLInputElement).checked).toBe(true);
  });

  it("says once why a runner can't launch sandboxes", async () => {
    const why = { available: false, vms: false, detail: "Launching sandboxes is turned off on this node", hint: "Turn it on." };
    mockFetch({
      "GET /nodes": () => [node({ id: "r1", name: "laptop" })],
      "GET /projects": () => [],
      "GET /nodes/r1/providers": () => ["incus", "firecracker", "proxmox"].map((kind) => ({ kind, ...why })),
    });
    render(<NodesView />);
    await userEvent.click(await screen.findByRole("button", { name: "What is missing on laptop?" }));
    expect(await screen.findAllByText(why.detail)).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Create sandbox" })).toBeNull();
  });

  it("drains an online runner", async () => {
    const laptop = node({ id: "r1", name: "laptop" });
    const fetch = mockFetch({
      "GET /nodes": () => [laptop, off],
      "GET /projects": () => [],
      "POST /nodes/r1/drain": () => ({ ...laptop, status: "draining" }),
    });
    render(<NodesView />);
    await screen.findByText("1 of 2 online");
    expect(within(card("Runner old-box")).queryByRole("button", { name: "Drain" })).toBeNull(); // offline: no drain
    await userEvent.click(within(card("Runner laptop")).getByRole("button", { name: "Drain" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toMatch(/laptop is draining/));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/r1/drain") && init?.method === "POST")).toBe(true);
    await waitFor(() => expect(within(card("Runner laptop")).queryByRole("button", { name: "Drain" })).toBeNull());
  });

  it("asks what a node is for and puts it in the command", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [host],
      "GET /projects": () => [],
      "POST /nodes/join-tokens": () => ({ node_id: "n9", token: "jt-secret", hub_endpoint_id: "hubep", expires_at: Date.now() + 3600_000 }),
    });
    render(<NodesView />);
    await screen.findByText("pve");
    await userEvent.click(screen.getByRole("button", { name: "Add node" }));
    await userEvent.type(screen.getByLabelText("Node name"), "vm-1");
    const get = screen.getByRole("button", { name: "Get command" }) as HTMLButtonElement;
    await userEvent.click(screen.getByRole("checkbox", { name: "Run chats on it" }));
    expect(get.disabled).toBe(true); // no role left
    await userEvent.click(screen.getByRole("checkbox", { name: "Launch sandboxes on it" }));
    await userEvent.click(get);
    expect(await screen.findByText("Connect vm-1")).toBeTruthy();
    expect((await screen.findByTestId("join-command")).textContent?.replace(/^\$ /, "")).toBe(
      "turnoutd --hub hubep --join-token jt-secret --name vm-1 --no-runner",
    );
    expect(screen.getByRole("button", { name: /Copy command/ })).toBeTruthy();
    expect(callBody(fetch, "POST /nodes/join-tokens")).toEqual({ name: "vm-1", parent_node_id: null });
  });
});
