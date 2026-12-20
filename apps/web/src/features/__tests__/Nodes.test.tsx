import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { SandboxBackend } from "../../bindings";
import { NodesView } from "../nodes/NodesView";
import { activeSessionsByNode, builtinLabel, chatPlaces, linkWords, mapNodes, nodeState, oddBuilds, routeNodes, summary } from "../nodes/nodeTree";
import { hubAddressForCommand, joinCommand } from "../../lib/join";
import { createBody, draftErrors, draftOf, emptyDraft, updateBody } from "../nodes/backendForm";
import { setToken } from "../../api/client";
import { hubLink, NEEDS_HUB } from "../../api/hub";
import { appStore, resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, node, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const fc = { kind: "firecracker" as const, available: true, capabilities: { containers: false, vms: true }, detail: "/usr/bin/firecracker" };

const backend = (o: Partial<SandboxBackend> = {}): SandboxBackend => ({
  id: "lab",
  name: "lab",
  kind: "incus",
  family: "connected",
  description: "",
  route: { kind: "direct" },
  host_node: null,
  status: "ok",
  reason: null,
  capabilities: { containers: true, vms: true },
  settings: {},
  secrets_set: [],
  sandbox_count: 0,
  created_at: 1,
  ...o,
});

// pve: a computer that only runs Firecracker; gw: a runner that forwards the Hub to Proxmox.
const pve = node({ id: "h1", name: "pve", capabilities: { runner: null, built_in: [fc] } });
const gw = node({ id: "gw", name: "gateway" });
const off = node({ id: "o1", name: "old-box", status: "offline" });
const bare = node({ id: "b1", name: "bare", capabilities: { runner: null, built_in: [] } });
const lab = backend({ sandbox_count: 1 });
const prox = backend({
  id: "px",
  name: "proxmox",
  kind: "proxmox",
  route: { kind: "via_node", node_id: "gw", target: "10.0.0.2:8006" },
  settings: { url: "https://pve.lan:8006", token_id: "root@pam!turnout", node: "pve", template: "9000", full_clone: false, insecure_tls: false, hub_url: null },
  secrets_set: ["token_secret"],
  capabilities: { containers: false, vms: true },
});
const micro = backend({ id: "h1/firecracker", name: "Firecracker", kind: "firecracker", family: "built_in", route: null, host_node: "h1", capabilities: { containers: false, vms: true } });
const box = node({ id: "c1", name: "sandbox-1", isolation_tier: "sandboxed", sandbox_backend: "lab", provider_instance: "tc-sandbox-1" });
const vm = node({ id: "c2", name: "vm-1", isolation_tier: "sandboxed", sandbox_backend: "h1/firecracker" });
const lost = node({ id: "l1", name: "lost", isolation_tier: "sandboxed", sandbox_backend: "gone" });

describe("links", () => {
  it("says in words how the Hub reaches a node", () => {
    expect(linkWords({ node_id: "gw", path: "direct", via: "192.168.1.20:4242", rtt_ms: 0 })).toEqual({
      text: "Direct, under 1 ms",
      title: "Straight to 192.168.1.20:4242",
    });
    expect(linkWords({ node_id: "gw", path: "relay", via: "euc1-1.relay.n0.iroh.link", rtt_ms: 48 }).text).toBe("Through a relay, 48 ms");
  });
  it("shows it on the card of a connected node, never on an offline one", async () => {
    mockFetch({
      "GET /nodes": () => [gw, off],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      "GET /nodes/links": () => [
        { node_id: "gw", path: "relay", via: "euc1-1.relay.n0.iroh.link", rtt_ms: 48 },
        { node_id: "o1", path: "direct", via: "10.0.0.9:1", rtt_ms: 1 },
      ],
    });
    render(<NodesView />);
    const card = within(await screen.findByRole("article", { name: "Computer gateway" }));
    expect((await card.findByText("Through a relay, 48 ms")).getAttribute("title")).toMatch(/euc1-1/);
    expect(within(screen.getByRole("article", { name: "Computer old-box" })).queryByText(/Direct/)).toBeNull();
  });
});

describe("node map", () => {
  it("lists every computer once with its built-in types, connected backends with their sandboxes, and loses no node", () => {
    const g = mapNodes([off, lost, box, vm, pve, gw, bare], [micro, prox, lab]);
    expect(g.computers.map((c) => c.node.name)).toEqual(["bare", "gateway", "pve", "old-box"]);
    const host = g.computers.find((c) => c.node.id === "h1")!;
    expect(host.builtins.map((b) => [b.kind, b.backend?.id, b.sandboxes.map((n) => n.name)])).toEqual([["firecracker", "h1/firecracker", ["vm-1"]]]);
    expect(g.computers.find((c) => c.node.id === "gw")!.routes.map((b) => b.id)).toEqual(["px"]);
    expect(g.connected.map((a) => [a.backend.name, a.sandboxes.map((n) => n.name)])).toEqual([
      ["lab", ["sandbox-1"]],
      ["proxmox", []],
    ]);
    expect(g.orphans.map((n) => n.name)).toEqual(["lost"]);
  });
  it("shows a built-in type the computer can't use, and kinds it doesn't know, usable ones first", () => {
    const oci = { kind: "oci", available: false, capabilities: { containers: true, vms: false }, detail: "No podman", hint: null } as unknown as typeof fc;
    const pc = node({ id: "h1", name: "pc", capabilities: { runner: null, built_in: [oci, fc] } });
    const [c] = mapNodes([pc], [micro]).computers;
    expect(c.builtins.map((b) => [b.kind, !!b.backend, b.capability?.detail])).toEqual([
      ["firecracker", true, "/usr/bin/firecracker"],
      ["oci", false, "No podman"],
    ]);
    expect(["firecracker", "oci", "wasm"].map(builtinLabel)).toEqual(["Firecracker microVMs", "Containers", "Wasm"]);
  });
  it("without backends every sandbox is one without a source", () => {
    expect(mapNodes([gw, box]).orphans).toEqual([box]);
  });
  it("offers computers that run chats, then sandboxes, as places for a chat", () => {
    const p = chatPlaces([box, pve, off, gw]);
    expect(p.computers.map((n) => n.name)).toEqual(["gateway", "old-box"]);
    expect(p.sandboxes).toEqual([box]);
  });
  it("only online computers can be routes, never sandboxes", () => {
    expect(routeNodes([off, box, gw, pve]).map((n) => n.name)).toEqual(["gateway", "pve"]);
  });
  it("counts computers and sandboxes apart", () => {
    expect(summary([])).toBeUndefined();
    expect(summary([gw, off, box, vm])).toBe("1 of 2 computers online, 2 sandboxes");
    expect(summary([gw])).toBe("1 of 1 computer online");
    expect(summary([box])).toBe("No computers, 1 sandbox");
  });
  it("says a node's state in words, and a sandbox that never connected wants a look", () => {
    const now = 10 * 3600_000;
    expect(nodeState(gw, now)).toEqual({ text: "Online", warn: false, busy: false });
    expect(nodeState({ ...off, last_seen_at: now - 3 * 3600_000 }, now).text).toBe("Offline for 3 h");
    expect(nodeState({ ...box, status: "provisioning", last_seen_at: now - 60_000 }, now)).toEqual({ text: "Starting", warn: false, busy: true });
    expect(nodeState({ ...box, status: "provisioning", last_seen_at: now - 25 * 60_000 }, now)).toEqual({ text: "Not connected after 25 min", warn: true, busy: false });
    expect(nodeState({ ...gw, status: "draining" }, now).warn).toBe(true);
  });
  it("flags nodes on another build than most, never on a tie or offline", () => {
    const b = (id: string, build: string | null, status: "online" | "offline" = "online") =>
      node({ id, status, capabilities: { runner: null, built_in: [], build } });
    expect([...oddBuilds([b("a", "1+x"), b("b", "1+x"), b("c", "1+y"), b("d", null)])]).toEqual(["c"]);
    expect([...oddBuilds([b("a", "1+x"), b("c", "1+y")])]).toEqual([]);
    expect([...oddBuilds([b("a", "1+x"), b("b", "1+x"), b("c", "1+y", "offline")])]).toEqual([]);
  });
  it("maps running sessions to lease holders", () => {
    const run = block({ status: "running" });
    const m = activeSessionsByNode([
      graph([lane({ blocks: [run, block()], lease: { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 } })]),
    ]);
    expect(m.get("c1")).toEqual([run]);
  });
  it("joinCommand is `turnoutd join <hub> --join-token`, quotes names and switches off the roles not wanted", () => {
    const t = { node_id: "n", token: "tok", hub_endpoint_id: "ep", expires_at: 0 };
    const hub = "https://turnout.example.com/";
    expect(joinCommand(t, "my box", { chats: true, executors: true }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name 'my box'");
    expect(joinCommand(t, "a", { chats: true, executors: false }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name a --host-sandboxes off");
    expect(joinCommand(t, "a", { chats: false, executors: true }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name a --run-chats off");
  });
  it("joinCommand doesn't point another computer at localhost", () => {
    for (const url of ["http://localhost:7878", "http://127.0.0.1:7878", "http://[::1]:7878", "http://turnout.localhost:7878"]) {
      expect(hubAddressForCommand(url)).toBe("<hub-url>");
    }
    expect(hubAddressForCommand("http://192.168.1.5:7878")).toBe("http://192.168.1.5:7878");
    const t = { node_id: "n", token: "tok", hub_endpoint_id: "ep", expires_at: 0 };
    expect(joinCommand(t, "", { chats: true, executors: true }, "http://localhost:7878")).toBe("turnoutd join '<hub-url>' --join-token tok");
  });
});

describe("backend form", () => {
  it("builds a direct Incus over its local socket without secrets", () => {
    const d = { ...emptyDraft("incus"), name: " lab " };
    expect(draftErrors(d)).toEqual({});
    expect(createBody(d)).toEqual({
      name: "lab",
      kind: "incus",
      route: { kind: "direct" },
      settings: { url: null, socket: null, project: null, profile: null, image: null, vm_image: null, server_cert: null, insecure_tls: false, hub_url: null },
      secrets: {},
    });
  });
  it("needs the client certificate for Incus over HTTPS through a computer, and refuses masked values", () => {
    const d = { ...emptyDraft("incus"), name: "lab", route: "via_node" as const, routeNode: "gw", target: "10.0.0.5:8443" };
    expect(draftErrors(d)).toEqual({ client_cert: "Needed", client_key: "Needed" });
    const typed = { ...d, secrets: { client_cert: "CERT", client_key: "ab•••cd" } };
    expect(Object.keys(draftErrors(typed))).toEqual(["client_key"]);
    const ok = { ...d, secrets: { client_cert: " CERT ", client_key: "KEY" } };
    expect(createBody(ok)).toMatchObject({ route: { kind: "via_node", node_id: "gw", target: "10.0.0.5:8443" }, secrets: { client_cert: "CERT", client_key: "KEY" } });
    // A socket needs no certificate.
    expect(draftErrors({ ...d, target: "/var/lib/incus/unix.socket" })).toEqual({});
  });
  it("keeps set secrets unless typed or removed, and never sends them back", () => {
    const d = draftOf(prox);
    expect(d.secrets).toEqual({});
    expect(draftErrors(d, prox.secrets_set)).toEqual({});
    expect(updateBody(d, prox).secrets).toEqual({});
    expect(updateBody({ ...d, secrets: { token_secret: "new" } }, prox).secrets).toEqual({ token_secret: "new" });
    const removed = { ...d, remove: ["token_secret"] };
    expect(draftErrors(removed, prox.secrets_set)).toEqual({ token_secret: "Needed" });
    expect(updateBody({ ...removed, secrets: { token_secret: "other" } }, prox).secrets).toEqual({ token_secret: "other" });
  });
  it("drops secrets a backend no longer uses", () => {
    const https = backend({ settings: { url: "https://incus:8443" }, secrets_set: ["client_cert", "client_key"] });
    const d = { ...draftOf(https), incusLink: "socket" as const };
    expect(updateBody(d, https).secrets).toEqual({ client_cert: null, client_key: null });
  });
});

const lease = { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 };

/** Opens a node's ⋯ menu and picks an item. */
async function pickAction(row: HTMLElement, item: RegExp) {
  await userEvent.click(within(row).getAllByRole("button", { name: /^Actions for / })[0]);
  await userEvent.click(screen.getByRole("menuitem", { name: item }));
}

describe("NodesView", () => {
  const section = (name: string) => within(screen.getByRole("region", { name }));
  const card = (name: string) => screen.getByRole("article", { name });

  it("lists computers with their built-in sandboxes, connected backends with theirs, cross-linked", async () => {
    const run = block({ title: "Implement auth", status: "running" });
    const fetch = mockFetch({
      "GET /nodes": () => [pve, gw, box, vm, off],
      "GET /sandbox-backends": () => [lab, prox, micro],
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([lane({ blocks: [run], lease })]),
      "POST /nodes/c1/destroy": () => ({ ...box, status: "destroying" }),
    });
    render(<NodesView />);
    expect(await screen.findByText("2 of 3 computers online, 2 sandboxes")).toBeTruthy();
    expect(section("Computers").getAllByTestId("computer-row").map((a) => a.getAttribute("aria-label"))).toEqual([
      "Computer gateway",
      "Computer pve",
      "Computer old-box",
    ]);

    const incus = within(await screen.findByRole("article", { name: "Backend lab" }));
    expect(incus.getByText("Incus")).toBeTruthy();
    expect(incus.getByText("Direct from the Hub")).toBeTruthy();
    expect(incus.getByText("Ready")).toBeTruthy();
    const sandbox = incus.getByRole("article", { name: "Sandbox sandbox-1" });
    expect(await within(sandbox).findByText("Implement auth")).toBeTruthy();

    // Firecracker is built in: under its computer, made there, never changed on the Hub.
    const host = within(card("Computer pve"));
    expect(host.getByText("Runs no chats itself")).toBeTruthy();
    const fcGroup = within(host.getByRole("group", { name: "Built-in Firecracker microVMs on pve" }));
    expect(fcGroup.getByRole("article", { name: "Sandbox vm-1" })).toBeTruthy();
    expect(fcGroup.getByRole("button", { name: "New sandbox" })).toBeTruthy();
    expect(host.queryByRole("button", { name: "Change" })).toBeNull();

    await userEvent.click(within(card("Backend proxmox")).getByRole("button", { name: "gateway" }));
    expect(document.activeElement).toBe(card("Computer gateway"));
    await userEvent.click(within(card("Computer gateway")).getByRole("button", { name: "proxmox" }));
    expect(document.activeElement).toBe(card("Backend proxmox"));

    await pickAction(sandbox, /Destroy sandbox/);
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /Destroy sandbox/ }));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/c1/destroy") && init?.method === "POST")).toBe(true);
  });

  it("says the state of a backend in words and makes sandboxes only on a ready one", async () => {
    const down = backend({ id: "d", name: "down", route: { kind: "via_node", node_id: "o1", target: "/var/lib/incus/unix.socket" }, status: "route_offline" });
    const broken = backend({ id: "u", name: "broken", status: "unreachable", reason: "connection refused" });
    const fetch = mockFetch({
      "GET /nodes": () => [off],
      "GET /sandbox-backends": () => [down, broken, lab],
      "GET /projects": () => [],
      "POST /sandbox-backends/lab/provision": () => ({ ...box, status: "provisioning" }),
    });
    render(<NodesView />);
    const d = within(await screen.findByRole("article", { name: "Backend down" }));
    expect(d.getByText("old-box is offline")).toBeTruthy();
    expect((d.getByRole("button", { name: "New sandbox" }) as HTMLButtonElement).disabled).toBe(true);
    const b = within(card("Backend broken"));
    expect(b.getByText("Unreachable")).toBeTruthy();
    expect(b.getByText("connection refused")).toBeTruthy();

    await userEvent.click(within(card("Backend lab")).getByRole("button", { name: "New sandbox" }));
    const dialog = within(screen.getByRole("dialog"));
    await userEvent.click(dialog.getByRole("radio", { name: /VM/ }));
    await userEvent.type(dialog.getByLabelText("Name"), "box-2");
    await userEvent.click(dialog.getByRole("button", { name: "Create sandbox" }));
    await waitFor(() => expect(callBody(fetch, "POST /sandbox-backends/lab/provision")).toEqual({ name: "box-2", template: null, vm: true }));
  });

  it("explains both lists when there is nothing yet", async () => {
    mockFetch({ "GET /nodes": () => [], "GET /sandbox-backends": () => [], "GET /projects": () => [] });
    render(<NodesView />);
    expect(await screen.findByText("No computers yet")).toBeTruthy();
    expect(await screen.findByText("Nothing connected")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add computer" })).toBeNull(); // only the empty state's
    await userEvent.click(screen.getByRole("button", { name: "Add a computer" }));
    expect((screen.getByRole("checkbox", { name: "Run chats on it" }) as HTMLInputElement).checked).toBe(true);
  });

  it("tests a backend and shows the result", async () => {
    mockFetch({
      "GET /nodes": () => [],
      "GET /sandbox-backends": () => [lab],
      "GET /projects": () => [],
      "POST /sandbox-backends/lab/test": () => ({ ok: false, reason: "certificate not trusted", capabilities: { containers: false, vms: false } }),
    });
    render(<NodesView />);
    await userEvent.click(within(await screen.findByRole("article", { name: "Backend lab" })).getByRole("button", { name: "Test" }));
    expect(await screen.findByText("Doesn't work: certificate not trusted")).toBeTruthy();
  });

  it("connects a backend through a computer, says what forwarding the socket means, and sends the settings", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [gw, off, box, pve],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      "POST /sandbox-backends": (body) => backend({ name: (body as { name: string }).name }),
    });
    render(<NodesView />);
    expect(await screen.findByText("Nothing connected")).toBeTruthy();
    await userEvent.click(section("Connected").getByRole("button", { name: "Connect Incus or Proxmox" }));
    const dialog = within(screen.getByRole("dialog"));
    await userEvent.type(dialog.getByLabelText("Name"), "home");
    await userEvent.click(dialog.getByRole("radio", { name: /Through a computer/ }));
    // Online computers only, never a sandbox.
    await userEvent.click(screen.getByRole("button", { name: /^Computer: / }));
    const options = within(screen.getByRole("listbox", { name: "Computer" })).getAllByRole("option");
    expect(options.map((o) => o.textContent)).toEqual(["gateway", "pve"]);
    await userEvent.click(options[0]);
    await userEvent.type(dialog.getByLabelText("Forwards to"), "/var/lib/incus/unix.socket");
    expect(dialog.getByRole("note").textContent).toMatch(/gives the Hub root on gateway/);
    await userEvent.click(dialog.getByRole("button", { name: "Connect" }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /sandbox-backends")).toEqual({
        name: "home",
        kind: "incus",
        route: { kind: "via_node", node_id: "gw", target: "/var/lib/incus/unix.socket" },
        settings: { url: null, socket: null, project: null, profile: null, image: null, vm_image: null, server_cert: null, insecure_tls: false, hub_url: null },
        secrets: {},
      }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("changes a Proxmox backend without echoing its secret, and can't disconnect one with sandboxes", async () => {
    const used = { ...prox, sandbox_count: 2 };
    const fetch = mockFetch({
      "GET /nodes": () => [gw],
      "GET /sandbox-backends": () => [used],
      "GET /projects": () => [],
      "PATCH /sandbox-backends/px": () => used,
    });
    render(<NodesView />);
    await userEvent.click(within(await screen.findByRole("article", { name: "Backend proxmox" })).getByRole("button", { name: "Change" }));
    const dialog = within(screen.getByRole("dialog"));
    const secret = dialog.getByLabelText("Token secret") as HTMLInputElement;
    expect(secret.value).toBe("");
    expect(dialog.getByText(/^Set\. Leave empty to keep it/)).toBeTruthy();
    expect((dialog.getByRole("button", { name: "Disconnect" }) as HTMLButtonElement).disabled).toBe(true);
    expect(dialog.getByText(/It still has 2 sandboxes/)).toBeTruthy();

    await userEvent.clear(dialog.getByLabelText("Template VM ID"));
    await userEvent.type(dialog.getByLabelText("Template VM ID"), "9001");
    await userEvent.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/sandbox-backends/px") && init?.method === "PATCH")).toBe(true));
    const body = callBody(fetch, "PATCH /sandbox-backends/px") as { secrets: unknown; settings: { template: string }; route: unknown };
    expect(body.secrets).toEqual({});
    expect(body.settings.template).toBe("9001");
    expect(body.route).toEqual(prox.route);
  });

  it("removes a computer that is gone, but only while it is offline", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [gw, off],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      [`POST /nodes/${off.id}/destroy`]: () => ({ ...off, status: "destroying" }),
    });
    render(<NodesView />);
    await screen.findByText("1 of 2 computers online");
    await userEvent.click(within(card("Computer gateway")).getByRole("button", { name: "Actions for gateway" }));
    expect(screen.queryByRole("menuitem", { name: /Remove/ })).toBeNull();
    await userEvent.keyboard("{Escape}");
    await pickAction(card("Computer old-box"), /Remove/);
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove computer" }));
    expect(fetch.mock.calls.some(([u]) => String(u).endsWith(`/nodes/${off.id}/destroy`))).toBe(true);
  });

  it("lists a computer that runs chats and sandboxes once, and sandboxes whose source is gone", async () => {
    const both = node({ id: "h1", name: "pc", capabilities: { runner: gw.capabilities.runner, built_in: [fc] } });
    mockFetch({ "GET /nodes": () => [both, lost], "GET /sandbox-backends": () => [micro], "GET /projects": () => [] });
    render(<NodesView />);
    await screen.findByText("1 of 1 computer online, 1 sandbox");
    expect(screen.getAllByRole("article", { name: "Computer pc" })).toHaveLength(1);
    expect(within(card("Computer pc")).getByRole("group", { name: /Built-in Firecracker/ })).toBeTruthy();
    expect(section("Sandboxes without a source").getByRole("article", { name: "Sandbox lost" })).toBeTruthy();
  });

  it("says why a computer can't run a built-in type", async () => {
    const broken = { ...fc, available: false, detail: "No /dev/kvm", hint: "Turn on virtualization" };
    mockFetch({ "GET /nodes": () => [node({ id: "h9", name: "nuc", capabilities: { runner: null, built_in: [broken] } })], "GET /sandbox-backends": () => [], "GET /projects": () => [] });
    render(<NodesView />);
    expect(await screen.findByText(/Can't be used: No \/dev\/kvm\. Turn on virtualization/)).toBeTruthy();
  });

  it("drains an online computer after saying what it does", async () => {
    const laptop = node({ id: "r1", name: "laptop" });
    const fetch = mockFetch({
      "GET /nodes": () => [laptop, off],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      "POST /nodes/r1/drain": () => ({ ...laptop, status: "draining" }),
    });
    render(<NodesView />);
    await screen.findByText("1 of 2 computers online");
    await userEvent.click(within(card("Computer old-box")).getByRole("button", { name: "Actions for old-box" }));
    expect(screen.queryByRole("menuitem", { name: /Drain/ })).toBeNull(); // offline: no drain
    await userEvent.keyboard("{Escape}");
    await pickAction(card("Computer laptop"), /Drain/);
    const dialog = within(screen.getByRole("dialog"));
    expect(dialog.getByText(/until turnoutd on it starts again/)).toBeTruthy();
    await userEvent.click(dialog.getByRole("button", { name: "Drain" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toMatch(/laptop is draining/));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/r1/drain") && init?.method === "POST")).toBe(true);
    await waitFor(() => expect(within(card("Computer laptop")).getByText("Draining")).toBeTruthy());
  });

  it("asks what a computer is for and puts it in the command", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [pve],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      "POST /nodes/join-tokens": () => ({ node_id: "n9", token: "jt-secret", hub_endpoint_id: "hubep", expires_at: Date.now() + 3600_000 }),
    });
    render(<NodesView />);
    await screen.findByText("pve");
    await userEvent.click(screen.getByRole("button", { name: "Add computer" }));
    await userEvent.type(screen.getByLabelText("Name"), "vm-1");
    const get = screen.getByRole("button", { name: "Get command" }) as HTMLButtonElement;
    await userEvent.click(screen.getByRole("checkbox", { name: "Run chats on it" }));
    expect(get.disabled).toBe(true); // no role left
    await userEvent.click(screen.getByRole("checkbox", { name: "Run built-in sandboxes on it" }));
    await userEvent.click(get);
    expect(await screen.findByText("Connect vm-1")).toBeTruthy();
    expect((await screen.findByTestId("join-command")).textContent?.replace(/^\$ /, "")).toBe(
      "turnoutd join '<hub-url>' --join-token jt-secret --node-name vm-1 --run-chats off",
    );
    expect(callBody(fetch, "POST /nodes/join-tokens")).toEqual({ name: "vm-1", parent_node_id: null });
  });

  it("keeps showing what it knows without the Hub, with every change switched off", async () => {
    mockFetch({ "GET /nodes": () => [gw], "GET /sandbox-backends": () => [lab], "GET /projects": () => [] });
    render(<NodesView />);
    await screen.findByRole("article", { name: "Backend lab" });
    act(() => hubLink.set((l) => ({ ...l, state: "offline" })));
    for (const name of ["Add computer", "Connect", "New sandbox", "Test", "Change"]) {
      const b = screen.getByRole("button", { name }) as HTMLButtonElement;
      expect([name, b.disabled, b.title]).toEqual([name, true, NEEDS_HUB]);
    }
    await userEvent.click(within(card("Computer gateway")).getByRole("button", { name: "Actions for gateway" }));
    expect((screen.getByRole("menuitem", { name: /Drain/ }) as HTMLButtonElement).disabled).toBe(true);
  });
});
