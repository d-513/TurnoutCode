// Sorts nodes into the two roles, plus the running-chat lookup. Pure + unit-tested.
//
//  * Runner: chats run on it. Either directly on a computer (top level) or inside a sandbox.
//  * Provider: launches sandboxes; each sandbox is a runner nested under it.
//
// One computer can be both; it is then listed under both.
import type { Block, BranchGraph, Node } from "../../bindings";

export interface NodeRoles {
  /** Computers where chats run directly, outside any sandbox. */
  runners: Node[];
  providers: { node: Node; sandboxes: Node[] }[];
  /** Sandboxes whose provider the Hub no longer knows. */
  orphans: Node[];
}

const RANK: Record<Node["status"], number> = { online: 0, draining: 1, provisioning: 1, destroying: 2, offline: 2 };
const order = (a: Node, b: Node) => RANK[a.status] - RANK[b.status] || a.name.localeCompare(b.name);

/** Every node ends up in at least one list. Each list: online first, then by name. */
export function groupNodes(nodes: Node[]): NodeRoles {
  const sorted = [...nodes].sort(order);
  const ids = new Set(nodes.map((n) => n.id));
  const parent = (n: Node) => (n.parent_node_id && n.parent_node_id !== n.id && ids.has(n.parent_node_id) ? n.parent_node_id : null);
  const topLevel = sorted.filter((n) => !parent(n));
  const computers = topLevel.filter((n) => n.isolation_tier === "host");
  return {
    runners: computers.filter((n) => n.capabilities.runner),
    providers: sorted
      .map((node) => ({ node, sandboxes: sorted.filter((c) => parent(c) === node.id) }))
      .filter(
        ({ node, sandboxes }) =>
          sandboxes.length > 0 ||
          node.capabilities.providers.length > 0 ||
          // Runs no chats and nothing to launch sandboxes with was found: still a provider, a broken one.
          (computers.includes(node) && !node.capabilities.runner),
      ),
    orphans: topLevel.filter((n) => n.isolation_tier === "sandboxed"),
  };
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
