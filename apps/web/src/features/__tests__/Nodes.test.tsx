import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { SandboxBackend } from "../../bindings";
import { NodesView } from "../nodes/NodesView";
import {
  activeSessionsByNode,
  builtinLabel,
  chatPlaces,
  linkWords,
  mapNodes,
  nodeState,
  oddBuilds,
  projectSandboxes,
  routeNodes,
  summary,
} from "../nodes/nodeTree";
import { hubAddressForCommand, joinCommand } from "../../lib/join";
import { configSummary, createBody, draftErrors, draftOf, emptyDraft, updateBody } from "../nodes/backendForm";
import { setToken } from "../../api/client";
import { hubLink, NEEDS_HUB } from "../../api/hub";
import { resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, node, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const tartCap = { kind: "tart" as const, available: true, capabilities: { containers: false, vms: true }, detail: "/opt/homebrew/bin/tart" };
const ociCap = { kind: "oci" as const, available: true, capabilities: { containers: true, vms: false }, detail: "Podman 5.8.11 (rootless)" };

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
  settings: { default_vm: true },
  secrets_set: [],
  sandbox_count: 0,
  created_at: 1,
  ...o,
});

const hostOnly = node({ id: "h1", name: "micro-host", capabilities: { runner: null, built_in: [tartCap] } });
const gw = node({ id: "gw", name: "gateway" });
const off = node({ id: "o1", name: "old-box", status: "offline" });
const bare = node({ id: "b1", name: "bare", capabilities: { runner: null, built_in: [] } });
const lab = backend({ sandbox_count: 1, settings: { default_vm: true, hub_url: "http://10.169.184.1:7878" } });
const dockerVia = backend({
  id: "dk",
  name: "podman-lan",
  kind: "oci",
  route: { kind: "via_node", node_id: "gw", target: "10.0.0.2:2376" },
  settings: {
    url: null,
    socket: null,
    image: "registry.fedoraproject.org/fedora:45",
    default_vm: false,
    runtime: null,
    cpus: 4,
    mem_mib: 8192,
    network: null,
    server_cert: null,
    insecure_tls: false,
    hub_url: null,
  },
  secrets_set: ["client_cert", "client_key"],
  capabilities: { containers: true, vms: false },
});
const micro = backend({
  id: "h1/tart",
  name: "macOS VMs (Tart) on micro-host",
  kind: "tart",
  family: "built_in",
  route: null,
  host_node: "h1",
  capabilities: { containers: false, vms: true },
});
const box = node({
  id: "c1",
  name: "api",
  isolation_tier: "sandboxed",
  sandbox_backend: "lab",
  provider_instance: "tc-api-0001",
  project_id: "p1",
});
const vm = node({ id: "c2", name: "vm-1", isolation_tier: "sandboxed", sandbox_backend: "h1/tart" });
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
      "GET /settings": () => ({ hub_guest_url: null }),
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
  it("lists every computer once with its built-in types, connected providers with their sandboxes, and loses no node", () => {
    const g = mapNodes([off, lost, box, vm, hostOnly, gw, bare], [micro, dockerVia, lab]);
    expect(g.computers.map((c) => c.node.name)).toEqual(["bare", "gateway", "micro-host", "old-box"]);
    const host = g.computers.find((c) => c.node.id === "h1")!;
    expect(host.builtins.map((b) => [b.kind, b.backend?.id, b.sandboxes.map((n) => n.name)])).toEqual([["tart", "h1/tart", ["vm-1"]]]);
    expect(g.computers.find((c) => c.node.id === "gw")!.routes.map((b) => b.id)).toEqual(["dk"]);
    expect(g.connected.map((a) => [a.backend.name, a.sandboxes.map((n) => n.name)])).toEqual([
      ["lab", ["api"]],
      ["podman-lan", []],
    ]);
    expect(g.orphans.map((n) => n.name)).toEqual(["lost"]);
  });

  it("filters projectSandboxes strictly to that project and backend", () => {
    const p1a = node({ id: "s1", name: "api", isolation_tier: "sandboxed", sandbox_backend: "lab", project_id: "p1" });
    const p1b = node({ id: "s2", name: "api-2", isolation_tier: "sandboxed", sandbox_backend: "lab", project_id: "p1" });
    const p2a = node({ id: "s3", name: "web", isolation_tier: "sandboxed", sandbox_backend: "lab", project_id: "p2" });
    const unscoped = node({ id: "s4", name: "shared", isolation_tier: "sandboxed", sandbox_backend: "lab", project_id: null });
    expect(projectSandboxes([p1a, p1b, p2a, unscoped], "lab", "p1").map((n) => n.name)).toEqual(["api", "api-2"]);
    expect(projectSandboxes([p1a, p1b, p2a, unscoped], "lab", "p2").map((n) => n.name)).toEqual(["web"]);
  });

  it("shows a built-in type the computer can't use, and labels kinds clearly", () => {
    const unavailable = { ...ociCap, available: false, detail: "No podman", hint: null };
    const pc = node({ id: "h1", name: "pc", capabilities: { runner: null, built_in: [unavailable, tartCap] } });
    const [c] = mapNodes([pc], [micro]).computers;
    expect(c.builtins.map((b) => [b.kind, !!b.backend, b.capability?.detail])).toEqual([
      ["tart", true, "/opt/homebrew/bin/tart"],
      ["oci", false, "No podman"],
    ]);
    expect(["oci", "tart", "wasm"].map(builtinLabel)).toEqual(["Docker / Podman", "macOS VMs (Tart)", "Wasm"]);
  });

  it("without backends every sandbox is unlinked", () => {
    expect(mapNodes([gw, box]).orphans).toEqual([box]);
  });

  it("offers computers that run chats, then sandboxes, as places for a chat", () => {
    const p = chatPlaces([box, hostOnly, off, gw]);
    expect(p.computers.map((n) => n.name)).toEqual(["gateway", "old-box"]);
    expect(p.sandboxes).toEqual([box]);
  });

  it("only online computers can be routes, never sandboxes", () => {
    expect(routeNodes([off, box, gw, hostOnly]).map((n) => n.name)).toEqual(["gateway", "micro-host"]);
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
    expect(nodeState({ ...box, status: "provisioning", last_seen_at: now - 25 * 60_000 }, now)).toEqual({
      text: "Not connected after 25 min",
      warn: true,
      busy: false,
    });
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

  it("joinCommand formats flags and avoids localhost", () => {
    const t = { node_id: "n", token: "tok", hub_endpoint_id: "ep", expires_at: 0 };
    const hub = "https://turnout.example.com/";
    expect(joinCommand(t, "my box", { chats: true, executors: true }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name 'my box'");
    expect(joinCommand(t, "a", { chats: true, executors: false }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name a --host-sandboxes off");
    expect(joinCommand(t, "a", { chats: false, executors: true }, hub)).toBe("turnoutd join https://turnout.example.com --join-token tok --node-name a --run-chats off");
    for (const url of ["http://localhost:7878", "http://127.0.0.1:7878", "http://[::1]:7878", "http://turnout.localhost:7878"]) {
      expect(hubAddressForCommand(url)).toBe("<hub-url>");
    }
    expect(hubAddressForCommand("http://192.168.1.5:7878")).toBe("http://192.168.1.5:7878");
  });
});

describe("backend form", () => {
  it("builds a direct Incus backend with VM defaults", () => {
    const d = { ...emptyDraft("incus"), name: " lab " };
    expect(draftErrors(d)).toEqual({});
    expect(createBody(d)).toEqual({
      name: "lab",
      kind: "incus",
      route: { kind: "direct" },
      settings: {
        url: null,
        socket: null,
        project: null,
        profile: null,
        image: null,
        vm_image: null,
        default_vm: true,
        cpus: null,
        memory: null,
        disk_size: null,
        storage_pool: null,
        cloud_init: null,
        secure_boot: null,
        extra_config: {},
        server_cert: null,
        insecure_tls: false,
        hub_url: null,
      },
      secrets: {},
    });
  });

  it("round-trips Incus storage_pool, cloud_init, secure_boot, and extra_config and rejects user.turnout.*", () => {
    const incusBackend = backend({
      settings: {
        default_vm: true,
        storage_pool: "zfs-fast",
        cloud_init: "#cloud-config\npackages:\n  - ripgrep\n",
        secure_boot: false,
        extra_config: {
          "limits.cpu.allowance": "80%",
          "security.nesting": "true",
        },
      },
    });
    const d = draftOf(incusBackend);
    expect(d.incus.storage_pool).toBe("zfs-fast");
    expect(d.incus.cloud_init).toBe("#cloud-config\npackages:\n  - ripgrep\n");
    expect(d.incus.secure_boot).toBe("disabled");
    expect(d.incus.extra_config).toBe("limits.cpu.allowance=80%\nsecurity.nesting=true");
    expect(draftErrors(d)).toEqual({});
    expect(updateBody(d, incusBackend).settings).toMatchObject({
      storage_pool: "zfs-fast",
      cloud_init: "#cloud-config\npackages:\n  - ripgrep\n",
      secure_boot: false,
      extra_config: {
        "limits.cpu.allowance": "80%",
        "security.nesting": "true",
      },
    });

    // Rejects reserved user.turnout.* keys and malformed lines.
    const reserved = { ...d, incus: { ...d.incus, extra_config: "user.turnout.owner=me" } };
    expect(draftErrors(reserved).extra_config).toMatch(/reserved/i);
    const malformed = { ...d, incus: { ...d.incus, extra_config: "not-a-pair" } };
    expect(draftErrors(malformed).extra_config).toMatch(/key=value/);

    // Secure Boot enabled / inherit round-trip.
    const enabled = { ...d, incus: { ...d.incus, secure_boot: "enabled" as const } };
    expect((updateBody(enabled, incusBackend).settings as { secure_boot: boolean | null }).secure_boot).toBe(true);
    const inherit = { ...d, incus: { ...d.incus, secure_boot: "inherit" as const } };
    expect((updateBody(inherit, incusBackend).settings as { secure_boot: boolean | null }).secure_boot).toBeNull();
  });

  it("round-trips OCI default_vm and runtime and rejects host network", () => {
    const ociBackend = backend({
      id: "oci-1",
      name: "podman",
      kind: "oci",
      settings: {
        image: "ghcr.io/acme/dev:latest",
        default_vm: true,
        runtime: "krun",
        cpus: 4,
        mem_mib: 8192,
        hub_url: "http://10.0.0.1:7878",
      },
    });
    const d = draftOf(ociBackend);
    expect(d.oci.default_vm).toBe(true);
    expect(d.oci.runtime).toBe("krun");
    expect(draftErrors(d)).toEqual({});
    expect(createBody(d)).toMatchObject({
      name: "podman",
      kind: "oci",
      settings: {
        image: "ghcr.io/acme/dev:latest",
        default_vm: true,
        runtime: "krun",
        cpus: 4,
        mem_mib: 8192,
        hub_url: "http://10.0.0.1:7878",
      },
    });
    expect(draftErrors({ ...d, oci: { ...d.oci, network: "host" } }).network).toBeTruthy();
  });

  it("needs client cert/key for Incus over HTTPS, refuses masked values, and drops unused secrets", () => {
    const d = { ...emptyDraft("incus"), name: "lab", route: "via_node" as const, routeNode: "gw", target: "10.0.0.5:8443" };
    expect(draftErrors(d)).toEqual({ client_cert: "Needed", client_key: "Needed" });
    const typed = { ...d, secrets: { client_cert: "CERT", client_key: "ab•••cd" } };
    expect(Object.keys(draftErrors(typed))).toEqual(["client_key"]);
    const ok = { ...d, secrets: { client_cert: " CERT ", client_key: "KEY" } };
    expect(createBody(ok)).toMatchObject({ route: { kind: "via_node", node_id: "gw", target: "10.0.0.5:8443" }, secrets: { client_cert: "CERT", client_key: "KEY" } });
    expect(draftErrors({ ...d, target: "/var/lib/incus/unix.socket" })).toEqual({});

    const https = backend({ settings: { url: "https://incus:8443" }, secrets_set: ["client_cert", "client_key"] });
    const switched = { ...draftOf(https), link: "socket" as const };
    expect(updateBody(switched, https).secrets).toEqual({ client_cert: null, client_key: null });
  });

  it("builds settings-only update body for built-in backends", () => {
    const ociBuiltIn = backend({ id: "gw/oci", name: "Docker / Podman on gateway", kind: "oci", family: "built_in", route: null, host_node: "gw", settings: {} });
    const d = draftOf(ociBuiltIn);
    d.oci.hub_url = "http://10.0.0.5:7878";
    d.oci.image = "localhost/custom:1";
    d.oci.default_vm = true;
    d.oci.runtime = "kata-runtime";
    expect(updateBody(d, ociBuiltIn)).toEqual({
      settings: {
        url: null,
        socket: null,
        image: "localhost/custom:1",
        default_vm: true,
        runtime: "kata-runtime",
        cpus: null,
        mem_mib: null,
        network: null,
        server_cert: null,
        insecure_tls: false,
        hub_url: "http://10.0.0.5:7878",
      },
    });
  });

  it("summarizes Incus and OCI config cleanly for the Nodes page", () => {
    const items = configSummary(backend({ settings: { default_vm: true, storage_pool: "zfs-fast", hub_url: "http://10.169.184.1:7878" } }));
    expect(items.some((i) => i.label === "Default" && i.value === "VM")).toBe(true);
    expect(items.some((i) => i.label === "Image" && i.value === "images:fedora/45/cloud")).toBe(true);
    expect(items.some((i) => i.label === "Storage pool" && i.value === "zfs-fast")).toBe(true);
    expect(items.some((i) => i.label === "Hub URL" && i.value === "http://10.169.184.1:7878")).toBe(true);
    const ociItems = configSummary(
      backend({
        kind: "oci",
        settings: { image: "registry.fedoraproject.org/fedora:45", default_vm: true, runtime: "krun" },
      }),
    );
    expect(ociItems.some((i) => i.label === "Default" && i.value === "KVM microVM")).toBe(true);
    expect(ociItems.some((i) => i.label === "Image" && i.value === "registry.fedoraproject.org/fedora:45")).toBe(true);
    expect(ociItems.some((i) => i.label === "Runtime" && i.value === "krun")).toBe(true);
  });
});

const lease = { project_id: "p1", branch: "main", holder_node_id: "c1", lease_epoch: 1, active_count: 1, latest_seq: 0, updated_at: 0 };

async function pickAction(row: HTMLElement, item: RegExp) {
  await userEvent.click(within(row).getAllByRole("button", { name: /^Actions for / })[0]);
  await userEvent.click(screen.getByRole("menuitem", { name: item }));
}

describe("NodesView", () => {
  const section = (name: string) => within(screen.getByRole("region", { name }));
  const card = (name: string) => screen.getByRole("article", { name });

  it("shows hierarchy of connected providers, computers with built-in runtimes, config strips, and project sandboxes", async () => {
    const run = block({ title: "Implement auth", status: "running" });
    const fetch = mockFetch({
      "GET /nodes": () => [hostOnly, gw, box, vm, off],
      "GET /sandbox-backends": () => [lab, dockerVia, micro],
      "GET /projects": () => [project()],
      "GET /settings": () => ({ hub_guest_url: "http://10.169.184.1:7878" }),
      "GET /projects/p1/graph": () => graph([lane({ blocks: [run], lease })]),
      "POST /nodes/c1/destroy": () => ({ ...box, status: "destroying" }),
      "POST /nodes/c1/stop": () => ({ ...box, status: "offline" }),
    });
    render(<NodesView />);
    expect(await screen.findByText("2 of 3 computers online, 2 sandboxes")).toBeTruthy();
    expect(screen.getByTestId("nodes-topology-bar").textContent).toContain("http://10.169.184.1:7878");

    expect(section("Computers").getAllByTestId("computer-row").map((a) => a.getAttribute("aria-label"))).toEqual([
      "Computer gateway",
      "Computer micro-host",
      "Computer old-box",
    ]);

    const incus = within(await screen.findByRole("article", { name: "Backend lab" }));
    expect(incus.getByText("Incus")).toBeTruthy();
    expect(incus.getByText("Direct from Hub")).toBeTruthy();
    expect(incus.getByText("VM")).toBeTruthy();
    expect(incus.getByText("images:fedora/45/cloud")).toBeTruthy();
    const sandbox = incus.getByRole("article", { name: "Sandbox api" });
    expect(await within(sandbox).findByText("Implement auth")).toBeTruthy();

    // Built-in Tart nests under its computer AND has Configure + New sandbox.
    const host = within(card("Computer micro-host"));
    const tartGroup = within(host.getByRole("group", { name: "Built-in macOS VMs (Tart) on micro-host" }));
    expect(tartGroup.getByRole("article", { name: "Sandbox vm-1" })).toBeTruthy();
    expect(tartGroup.getByRole("button", { name: "Configure" })).toBeTruthy();
    expect(tartGroup.getByRole("button", { name: "New sandbox" })).toBeTruthy();

    // Cross-link jump between route computer and connected Docker/Podman provider.
    await userEvent.click(within(card("Backend podman-lan")).getByRole("button", { name: "gateway" }));
    expect(document.activeElement).toBe(card("Computer gateway"));
    await userEvent.click(within(card("Computer gateway")).getByRole("button", { name: "podman-lan" }));
    expect(document.activeElement).toBe(card("Backend podman-lan"));

    // Stop & Destroy sandbox actions.
    await pickAction(sandbox, /Stop sandbox/);
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/c1/stop") && init?.method === "POST")).toBe(true);

    await pickAction(sandbox, /Destroy sandbox/);
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /Destroy sandbox/ }));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/nodes/c1/destroy") && init?.method === "POST")).toBe(true);
  });

  it("provisions a VM by default on Incus and supports project scoping", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [off],
      "GET /sandbox-backends": () => [lab],
      "GET /projects": () => [project({ id: "p1", name: "TurnoutCode" })],
      "GET /settings": () => ({ hub_guest_url: null }),
      "POST /sandbox-backends/lab/provision": () => ({ ...box, status: "provisioning" }),
    });
    render(<NodesView />);
    await userEvent.click(within(await screen.findByRole("article", { name: "Backend lab" })).getByRole("button", { name: "New sandbox" }));
    const dialog = within(screen.getByRole("dialog"));
    await userEvent.type(dialog.getByLabelText("Name"), "box-2");
    await userEvent.click(dialog.getByRole("button", { name: "Create sandbox" }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /sandbox-backends/lab/provision")).toEqual({
        name: "box-2",
        project_id: null,
        template: null,
        vm: true,
      }),
    );
  });

  it("connects Incus or Docker/Podman (no Proxmox) and warns when forwarding a socket", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [gw, off, box, hostOnly],
      "GET /sandbox-backends": () => [],
      "GET /projects": () => [],
      "GET /settings": () => ({ hub_guest_url: null }),
      "POST /sandbox-backends": (body) => backend({ name: (body as { name: string }).name }),
    });
    render(<NodesView />);
    expect(await screen.findByText("No connected providers")).toBeTruthy();
    await userEvent.click(section("Sandbox providers").getByRole("button", { name: "Connect Incus or Docker / Podman" }));
    const dialog = within(screen.getByRole("dialog"));
    expect(dialog.queryByText(/Proxmox/i)).toBeNull();
    await userEvent.type(dialog.getByLabelText("Name"), "home");
    await userEvent.click(dialog.getByRole("radio", { name: /Through a computer/ }));
    await userEvent.click(screen.getByRole("button", { name: /^Computer: / }));
    const options = within(screen.getByRole("listbox", { name: "Computer" })).getAllByRole("option");
    expect(options.map((o) => o.textContent)).toEqual(["gateway", "micro-host"]);
    await userEvent.click(options[0]);
    await userEvent.type(dialog.getByLabelText("Forwards to"), "/var/lib/incus/unix.socket");
    expect(dialog.getByRole("note").textContent).toMatch(/broad control on gateway/);
    await userEvent.click(dialog.getByRole("button", { name: "Connect" }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /sandbox-backends")).toMatchObject({
        name: "home",
        kind: "incus",
        route: { kind: "via_node", node_id: "gw", target: "/var/lib/incus/unix.socket" },
      }),
    );
  });

  it("disables mutating buttons while Hub is offline", async () => {
    mockFetch({
      "GET /nodes": () => [gw],
      "GET /sandbox-backends": () => [lab],
      "GET /projects": () => [],
      "GET /settings": () => ({ hub_guest_url: null }),
    });
    render(<NodesView />);
    await screen.findByRole("article", { name: "Backend lab" });
    act(() => hubLink.set((l) => ({ ...l, state: "offline" })));
    for (const name of ["New sandbox", "Test", "Configure"]) {
      const b = within(card("Backend lab")).getByRole("button", { name }) as HTMLButtonElement;
      expect([name, b.disabled, b.title]).toEqual([name, true, NEEDS_HUB]);
    }
  });

  it("edits Incus advanced settings and OCI microVM settings through BackendDialog", async () => {
    const fetch = mockFetch({
      "GET /nodes": () => [gw],
      "GET /sandbox-backends": () => [lab, dockerVia],
      "GET /projects": () => [],
      "GET /settings": () => ({ hub_guest_url: null }),
      "PATCH /sandbox-backends/lab": (body) => ({ ...lab, settings: (body as { settings: unknown }).settings }),
      "PATCH /sandbox-backends/dk": (body) => ({ ...dockerVia, settings: (body as { settings: unknown }).settings }),
    });
    render(<NodesView />);

    // Incus dialog: storage_pool, secure_boot, cloud_init, extra_config (and rejects user.turnout.*)
    await userEvent.click(within(await screen.findByRole("article", { name: "Backend lab" })).getByRole("button", { name: "Configure" }));
    const incusDlg = within(screen.getByRole("dialog"));
    await userEvent.click(incusDlg.getByRole("button", { name: /Image, project, sizing/ }));
    await userEvent.type(incusDlg.getByLabelText("Storage pool"), "zfs-fast");
    await userEvent.click(incusDlg.getByRole("button", { name: /^Secure Boot:/ }));
    await userEvent.click(within(screen.getByRole("listbox", { name: "Secure Boot" })).getByRole("option", { name: "Disabled" }));
    await userEvent.type(incusDlg.getByLabelText("Cloud-init user-data"), "#cloud-config");
    const extra = incusDlg.getByLabelText("Extra Incus config");
    await userEvent.type(extra, "user.turnout.bad=1");
    await userEvent.click(incusDlg.getByRole("button", { name: "Save" }));
    expect(incusDlg.getByText(/reserved for Turnout/)).toBeTruthy();

    await userEvent.clear(extra);
    await userEvent.type(extra, "security.nesting=true");
    await userEvent.click(incusDlg.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(callBody(fetch, "PATCH /sandbox-backends/lab")).toMatchObject({
        settings: {
          storage_pool: "zfs-fast",
          secure_boot: false,
          cloud_init: "#cloud-config",
          extra_config: { "security.nesting": "true" },
        },
      }),
    );

    // OCI dialog: default_vm and runtime
    await userEvent.click(within(card("Backend podman-lan")).getByRole("button", { name: "Configure" }));
    const ociDlg = within(screen.getByRole("dialog"));
    await userEvent.click(ociDlg.getByRole("checkbox", { name: /Default to KVM microVMs/ }));
    await userEvent.type(ociDlg.getByLabelText("OCI runtime"), "krun");
    await userEvent.click(ociDlg.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(callBody(fetch, "PATCH /sandbox-backends/dk")).toMatchObject({
        settings: {
          default_vm: true,
          runtime: "krun",
        },
      }),
    );
  });
});
