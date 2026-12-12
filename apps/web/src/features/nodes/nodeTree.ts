// Node tree + running-block lookup helpers. Pure + unit-tested. OWNER: W5.
import type { Block, BranchGraph, Node } from "../../bindings";

export interface NodeTreeEntry {
  node: Node;
  children: NodeTreeEntry[];
}

/** Roots = `parent_node_id` null or pointing at an unknown node. Online first, then by name. */
export function buildNodeTree(nodes: Node[]): NodeTreeEntry[] {
  const ids = new Set(nodes.map((n) => n.id));
  const byParent = new Map<string | null, Node[]>();
  for (const n of nodes) {
    const p = n.parent_node_id && ids.has(n.parent_node_id) && n.parent_node_id !== n.id ? n.parent_node_id : null;
    byParent.set(p, [...(byParent.get(p) ?? []), n]);
  }
  const rank = (n: Node) => (n.status === "online" ? 0 : n.status === "provisioning" ? 1 : 2);
  const sort = (l: Node[]) => l.sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
  const seen = new Set<string>();
  const build = (n: Node): NodeTreeEntry => {
    seen.add(n.id);
    return { node: n, children: sort(byParent.get(n.id) ?? []).filter((c) => !seen.has(c.id)).map(build) };
  };
  return sort(byParent.get(null) ?? []).map(build);
}

/** Running/approval-waiting blocks per node, derived from loaded branch graphs (lease holder). */
export function activeBlocksByNode(graphs: BranchGraph[]): Map<string, Block[]> {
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
