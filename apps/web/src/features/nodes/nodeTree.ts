// Sorts nodes and sandbox providers into the Nodes page and project node selectors. Pure + unit-tested.
//
//  * Computers: every node that is not a sandbox, whatever it does (runs chats, runs built-in
//    sandboxes, forwards the Hub to a server, or nothing yet). Each carries its built-in sandbox
//    providers (Docker / Podman, Tart macOS VMs) with the sandboxes they made, and the
//    connected providers it is the route of.
//  * Connected: Incus and remote Docker / Podman servers the Hub drives through their APIs, each
//    with its sandboxes.
//  * Orphans: sandboxes whose source the Hub no longer knows.
//
// Every node ends up in exactly one place.
import type { Block, BranchGraph, BuiltInCapability, Node, NodeLink, ProjectId, SandboxBackend } from "../../bindings";

/** A backend and the sandboxes it made. */
export interface BackendGroup {
  backend: SandboxBackend;
  sandboxes: Node[];
}

/** One kind of sandbox a computer runs itself. `backend` is null while the Hub can't use it. */
export interface Builtin {
  kind: string;
  backend: SandboxBackend | null;
  /** What the computer said about it (where it was found, or why it can't be used). */
  capability: BuiltInCapability | null;
  sandboxes: Node[];
}

export interface Computer {
  node: Node;
  builtins: Builtin[];
  /** Connected backends that reach their server through this computer. */
  routes: SandboxBackend[];
}

export interface NodeMap {
  computers: Computer[];
  connected: BackendGroup[];
  orphans: Node[];
}

const RANK: Record<Node["status"], number> = { online: 0, draining: 1, provisioning: 1, destroying: 2, offline: 2 };
const order = (a: Node, b: Node) => RANK[a.status] - RANK[b.status] || a.name.localeCompare(b.name);
const byName = (a: SandboxBackend, b: SandboxBackend) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id);
const isSandbox = (n: Node) => n.isolation_tier === "sandboxed";

/** Each list: online first, then by name. Built-in types: usable ones first, then by label. */
export function mapNodes(nodes: Node[], backends: SandboxBackend[] = []): NodeMap {
  const sorted = [...nodes].sort(order);
  const known = new Set(backends.map((b) => b.id));
  const sandboxes = sorted.filter(isSandbox);
  const made = (id: string) => sandboxes.filter((n) => n.sandbox_backend === id);
  const builtIn = backends.filter((b) => b.family === "built_in");
  return {
    computers: sorted
      .filter((n) => !isSandbox(n))
      .map((node) => {
        const own = builtIn.filter((b) => b.host_node === node.id);
        const caps = node.capabilities.built_in;
        const builtins: Builtin[] = own.map((backend) => ({
          kind: backend.kind,
          backend,
          capability: caps.find((c) => c.kind === backend.kind) ?? null,
          sandboxes: made(backend.id),
        }));
        for (const c of caps) if (!own.some((b) => b.kind === c.kind)) builtins.push({ kind: c.kind, backend: null, capability: c, sandboxes: [] });
        builtins.sort((a, b) => Number(!a.backend) - Number(!b.backend) || builtinLabel(a.kind).localeCompare(builtinLabel(b.kind)));
        return { node, builtins, routes: routesThrough(node, backends) };
      }),
    connected: backends
      .filter((b) => b.family === "connected")
      .sort(byName)
      .map((backend) => ({ backend, sandboxes: made(backend.id) })),
    orphans: sandboxes.filter((n) => !n.sandbox_backend || !known.has(n.sandbox_backend)),
  };
}

/** Where a chat can run: standalone computers that run chats, then every sandbox. Online first, by name. */
export function chatPlaces(nodes: Node[]): { computers: Node[]; sandboxes: Node[] } {
  const sorted = [...nodes].sort(order);
  return { computers: sorted.filter((n) => !isSandbox(n) && n.capabilities.runner), sandboxes: sorted.filter(isSandbox) };
}

/** Sandboxes belonging to one project on one provider (online first, then provisioning, then offline). */
export function projectSandboxes(nodes: Node[], backendId: string, projectId: ProjectId): Node[] {
  return [...nodes]
    .filter((n) => isSandbox(n) && n.sandbox_backend === backendId && n.project_id === projectId && n.status !== "destroying")
    .sort(order);
}

/** Sandbox providers sorted ready-first, then connected before built-in, then by name. */
export function sortedProviders(backends: SandboxBackend[]): SandboxBackend[] {
  const rank = (b: SandboxBackend) => (b.status === "ok" ? 0 : b.status === "route_offline" ? 1 : 2);
  return [...backends].sort(
    (a, b) => rank(a) - rank(b) || Number(a.family === "built_in") - Number(b.family === "built_in") || byName(a, b),
  );
}

/**
 * Providers worth offering in a project's node selector: hides unconfigured / misconfigured
 * backends (such as built-in runtimes that aren't installed or configured on a computer) unless
 * already selected or already owning a sandbox for this project.
 */
export function selectableProviders(
  backends: SandboxBackend[],
  nodes: Node[],
  projectId: ProjectId,
  selectedBackendId?: string | null,
): SandboxBackend[] {
  return sortedProviders(
    backends.filter(
      (b) =>
        b.status !== "misconfigured" ||
        b.id === selectedBackendId ||
        projectSandboxes(nodes, b.id, projectId).length > 0,
    ),
  );
}

/** Backends that reach their server through this computer. */
export function routesThrough(node: Node, backends: SandboxBackend[]): SandboxBackend[] {
  return backends.filter((b) => b.route?.kind === "via_node" && b.route.node_id === node.id).sort(byName);
}

/** Computers that may carry a route: online, and never a sandbox. */
export function routeNodes(nodes: Node[]): Node[] {
  return nodes.filter((n) => !isSandbox(n) && n.status === "online").sort(order);
}

/** "3 of 5 computers online, 6 sandboxes" (sandboxes only when there are any). */
export function summary(nodes: Node[]): string | undefined {
  const computers = nodes.filter((n) => !isSandbox(n));
  const boxes = nodes.length - computers.length;
  if (!nodes.length) return undefined;
  const up = computers.filter((n) => n.status === "online" || n.status === "draining").length;
  const head = computers.length ? `${up} of ${computers.length} ${computers.length === 1 ? "computer" : "computers"} online` : "No computers";
  return boxes ? `${head}, ${boxes} ${boxes === 1 ? "sandbox" : "sandboxes"}` : head;
}

/** A built-in sandbox type in words. Kinds a newer daemon reports get their own name, capitalised. */
export function builtinLabel(kind: string): string {
  switch (kind) {
    case "oci":
      return "Docker / Podman";
    case "tart":
      return "macOS VMs (Tart)";
    default:
      return kind ? kind[0].toUpperCase() + kind.slice(1) : "Sandboxes";
  }
}

/** What a computer does, in the order the page says it. */
export function computerRoles(c: Computer): string[] {
  const out: string[] = [];
  if (c.node.capabilities.runner) out.push("Runs chats");
  if (c.builtins.some((b) => b.backend)) out.push("Sandbox host");
  if (c.routes.length) out.push("API route");
  return out;
}

/** A sandbox that was asked for this long ago and still hasn't connected is probably stuck. */
export const STUCK_MS = 10 * 60_000;

/** The state of a node in words, and whether it wants a look (`warn`). */
export function nodeState(n: Node, now = Date.now()): { text: string; warn: boolean; busy: boolean } {
  switch (n.status) {
    case "online":
      return { text: "Online", warn: false, busy: false };
    case "draining":
      return { text: "Draining", warn: true, busy: false };
    case "destroying":
      return { text: "Destroying", warn: false, busy: true };
    case "offline":
      return { text: `Offline ${ago(now - n.last_seen_at)}`, warn: false, busy: false };
    case "provisioning": {
      const waited = now - n.last_seen_at;
      return waited > STUCK_MS
        ? { text: `Not connected after ${span(waited)}`, warn: true, busy: false }
        : { text: "Starting", warn: false, busy: true };
    }
  }
}

function span(ms: number): string {
  const m = Math.round(ms / 60_000);
  if (m < 60) return `${Math.max(1, m)} min`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h} h`;
  return `${Math.round(h / 24)} days`;
}
const ago = (ms: number) => (ms < 60_000 ? "just now" : `for ${span(ms)}`);

/**
 * Nodes running another build than most connected nodes (Hub, daemons and app are built together, so a
 * different one was not restarted). Ties flag nothing; nodes that don't say their build are left out.
 */
export function oddBuilds(nodes: Node[]): Set<string> {
  const up = nodes.filter((n) => n.status !== "offline" && n.capabilities.build);
  const count = new Map<string, number>();
  for (const n of up) count.set(n.capabilities.build!, (count.get(n.capabilities.build!) ?? 0) + 1);
  const ranked = [...count.entries()].sort((a, b) => b[1] - a[1]);
  if (ranked.length < 2 || ranked[0][1] === ranked[1][1]) return new Set();
  return new Set(up.filter((n) => n.capabilities.build !== ranked[0][0]).map((n) => n.id));
}

/** `0.1.0+62c1613` → `62c1613` (the commit says more than the version, which rarely moves). */
export const shortBuild = (b: string) => b.split("+").at(-1) ?? b;

/** Running / approval-waiting chats per node, derived from loaded branch graphs (lease holder). */
export function activeSessionsByNode(graphs: BranchGraph[]): Map<string, Block[]> {
  const out = new Map<string, Block[]>();
  for (const g of graphs) {
    for (const lane of g.lanes) {
      for (const b of lane.blocks) {
        if (b.status !== "running" && b.status !== "needs_approval") continue;
        const nodeId = lane.lease?.holder_node_id ?? b.target_node_id;
        if (!nodeId) continue;
        out.set(nodeId, [...(out.get(nodeId) ?? []), b]);
      }
    }
  }
  return out;
}

/** How the Hub reaches a node, in words: "Direct, 2 ms" / "Through a relay, 48 ms". */
export function linkWords(link: NodeLink): { text: string; title: string } {
  const ms = link.rtt_ms < 1 ? "under 1 ms" : `${link.rtt_ms} ms`;
  return link.path === "direct"
    ? { text: `Direct, ${ms}`, title: `Straight to ${link.via}` }
    : { text: `Through a relay, ${ms}`, title: `No direct path yet; through ${link.via}` };
}
