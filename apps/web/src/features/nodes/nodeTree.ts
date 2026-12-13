// Node tree + active-session lookup helpers. Pure + unit-tested. OWNER: W5 (Team C).
import type { Block, BranchGraph, Node } from "../../bindings";

export interface NodeTreeEntry {
  node: Node;
  children: NodeTreeEntry[];
}

const RANK: Record<Node["status"], number> = { online: 0, draining: 1, provisioning: 1, destroying: 2, offline: 2 };

/**
 * Roots = `parent_node_id` null or pointing at an unknown node. Within a level: online first,
 * then draining/provisioning, then the rest; ties by name. Cycles are cut.
 */
export function buildNodeTree(nodes: Node[]): NodeTreeEntry[] {
  const ids = new Set(nodes.map((n) => n.id));
  const byParent = new Map<string | null, Node[]>();
  for (const n of nodes) {
    const p = n.parent_node_id && ids.has(n.parent_node_id) && n.parent_node_id !== n.id ? n.parent_node_id : null;
    byParent.set(p, [...(byParent.get(p) ?? []), n]);
  }
  const sort = (l: Node[]) => l.sort((a, b) => RANK[a.status] - RANK[b.status] || a.name.localeCompare(b.name));
  const seen = new Set<string>();
  const build = (n: Node): NodeTreeEntry => {
    seen.add(n.id);
    return { node: n, children: sort(byParent.get(n.id) ?? []).filter((c) => !seen.has(c.id)).map(build) };
  };
  return sort(byParent.get(null) ?? []).map(build);
}

/** Total nodes below `entry` (children, grandchildren, …). */
export function descendantCount(entry: NodeTreeEntry): number {
  return entry.children.reduce((n, c) => n + 1 + descendantCount(c), 0);
}

/** Running / approval-waiting sessions per node, derived from loaded branch graphs (lease holder). */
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

/** Alias with UI vocabulary (sessions, not blocks). */
export const activeSessionsByNode = activeBlocksByNode;
