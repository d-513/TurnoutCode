// Sorts nodes and sandbox backends into the Nodes page's two sections, plus the running-chat
// lookup. Pure + unit-tested.
//
//  * Runners: computers where chats run directly.
//  * Sandbox backends: Incus / Proxmox connections the Hub drives (reached directly or through a
//    computer), and executors (Firecracker) listed under the computer they run on. Every sandbox
//    is drawn inside the backend that made it.
//
// A computer is a runner, an executor host and/or a route; it is listed wherever it has a job.
import type { Block, BranchGraph, Node, NodeLink, SandboxBackend } from "../../bindings";

/** A backend and the sandboxes it made. */
export interface BackendGroup {
  backend: SandboxBackend;
  sandboxes: Node[];
}

export interface NodeRoles {
  /** Computers where chats run directly, outside any sandbox. */
  runners: Node[];
  /** Incus and Proxmox, driven by the Hub. */
  apis: BackendGroup[];
  /** Computers that run executors, or have no job at all (they would be lost otherwise). */
  hosts: { node: Node; executors: BackendGroup[] }[];
  /** Sandboxes whose backend the Hub no longer knows. */
  orphans: Node[];
}

const RANK: Record<Node["status"], number> = { online: 0, draining: 1, provisioning: 1, destroying: 2, offline: 2 };
const order = (a: Node, b: Node) => RANK[a.status] - RANK[b.status] || a.name.localeCompare(b.name);
const byName = (a: SandboxBackend, b: SandboxBackend) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id);

/** Every node ends up in at least one place. Each list: online first, then by name. */
export function groupNodes(nodes: Node[], backends: SandboxBackend[] = []): NodeRoles {
  const sorted = [...nodes].sort(order);
  const known = new Set(backends.map((b) => b.id));
  const sandboxes = sorted.filter((n) => n.isolation_tier === "sandboxed");
  const computers = sorted.filter((n) => n.isolation_tier !== "sandboxed");
  const group = (backend: SandboxBackend): BackendGroup => ({ backend, sandboxes: sandboxes.filter((n) => n.sandbox_backend === backend.id) });
  const executors = [...backends].filter((b) => b.driver === "node").sort(byName);
  return {
    runners: computers.filter((n) => n.capabilities.runner),
    apis: backends
      .filter((b) => b.driver === "hub")
      .sort(byName)
      .map(group),
    hosts: computers
      .map((node) => ({ node, executors: executors.filter((b) => b.host_node === node.id).map(group) }))
      .filter(({ node, executors }) => executors.length > 0 || !node.capabilities.runner),
    orphans: sandboxes.filter((n) => !n.sandbox_backend || !known.has(n.sandbox_backend)),
  };
}

/** Backends that reach their server through this computer. */
export function routesThrough(node: Node, backends: SandboxBackend[]): SandboxBackend[] {
  return backends.filter((b) => b.route?.kind === "via_node" && b.route.node_id === node.id);
}

/** Computers that may carry a route: online, and never a sandbox. */
export function routeNodes(nodes: Node[]): Node[] {
  return nodes.filter((n) => n.isolation_tier !== "sandboxed" && n.status === "online").sort(order);
}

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
