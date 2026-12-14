// Pure state shape + ServerEvent reducer (unit-tested). OWNER: W5.
import type {
  Block,
  BlockDetail,
  BlockId,
  BranchGraph,
  BranchLane,
  BranchLease,
  GithubPr,
  LiveItem,
  Node,
  NoticeLevel,
  Project,
  ProjectId,
  ServerEvent,
  SessionEvent,
} from "../bindings";
import type { ConnectionStatus } from "../api/ws";
import { applyChunk, settle } from "../lib/live";

export interface Notice {
  id: number;
  level: NoticeLevel;
  message: string;
}

export interface AppState {
  token: string | null;
  connection: ConnectionStatus;
  hubVersion: string | null;
  projects: Project[] | null;
  graphs: Record<ProjectId, BranchGraph>;
  details: Record<BlockId, BlockDetail>;
  /** Session events per block, sorted by `seq`, deduplicated. */
  events: Record<BlockId, SessionEvent[]>;
  /** What agents are writing right now, for chats that are open (see `lib/live.ts`). */
  live: Record<BlockId, LiveItem[]>;
  nodes: Node[] | null;
  prs: Record<ProjectId, GithubPr[]>;
  /** When each project was last compared with its origin, as far as this window knows. */
  synced: Record<ProjectId, number>;
  notices: Notice[];
}

export const initialState = (token: string | null = null): AppState => ({
  token,
  connection: "closed",
  hubVersion: null,
  projects: null,
  graphs: {},
  details: {},
  events: {},
  live: {},
  nodes: null,
  prs: {},
  synced: {},
  notices: [],
});

/** Merge events into a seq-sorted, seq-unique list (later copies win). */
export function mergeEvents(existing: SessionEvent[] | undefined, incoming: SessionEvent[]): SessionEvent[] {
  if (!incoming.length) return existing ?? [];
  const bySeq = new Map<number, SessionEvent>();
  for (const e of existing ?? []) bySeq.set(e.seq, e);
  for (const e of incoming) bySeq.set(e.seq, e);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}

function upsertBy<T>(list: T[], item: T, same: (a: T) => boolean): T[] {
  const i = list.findIndex(same);
  if (i < 0) return [...list, item];
  const next = list.slice();
  next[i] = item;
  return next;
}

function mapLanes(g: BranchGraph, f: (l: BranchLane) => BranchLane): BranchGraph {
  return { ...g, lanes: g.lanes.map(f) };
}

/** Add or replace one branch (a freshly created one shows up without a reload). */
export function upsertLane(g: BranchGraph, lane: BranchLane): BranchGraph {
  return {
    ...g,
    lanes: upsertBy(g.lanes, lane, (l) => l.branch === lane.branch),
    branches: g.branches && !g.branches.includes(lane.branch) ? [...g.branches, lane.branch] : g.branches,
  };
}

function upsertBlockInGraph(g: BranchGraph, block: Block): BranchGraph {
  // Remove from any lane it used to live in (branch could have changed), then insert.
  let lanes = g.lanes.map((l) =>
    l.branch !== block.branch && l.blocks.some((b) => b.id === block.id)
      ? { ...l, blocks: l.blocks.filter((b) => b.id !== block.id) }
      : l,
  );
  if (lanes.some((l) => l.branch === block.branch)) {
    lanes = lanes.map((l) =>
      l.branch === block.branch
        ? {
            ...l,
            blocks: upsertBy(l.blocks, block, (b) => b.id === block.id),
            last_activity_at: Math.max(l.last_activity_at ?? 0, block.created_at, block.updated_at),
          }
        : l,
    );
  } else {
    lanes = [
      ...lanes,
      {
        branch: block.branch,
        parent_branch: block.parent_branch ?? null,
        blocks: [block],
        lease: null,
        pr: null,
        behind_origin: 0,
        ahead_origin: 0,
        created_at: block.created_at,
        last_activity_at: Math.max(block.created_at, block.updated_at),
      },
    ];
  }
  return { ...g, lanes };
}

function sameLease(a: BranchLease, b: { project_id: string; branch: string }) {
  return a.project_id === b.project_id && a.branch === b.branch;
}

export function reduceServerEvent(s: AppState, ev: ServerEvent): AppState {
  switch (ev.type) {
    case "hello":
      return { ...s, hubVersion: ev.hub_version };

    case "block_upserted": {
      const b = ev.block;
      const graph = s.graphs[b.project_id];
      const detail = s.details[b.id];
      const working = b.status === "running" || b.status === "needs_approval";
      return {
        ...s,
        live: working || !s.live[b.id]?.length ? s.live : { ...s.live, [b.id]: [] },
        graphs: graph ? { ...s.graphs, [b.project_id]: upsertBlockInGraph(graph, b) } : s.graphs,
        details: detail ? { ...s.details, [b.id]: { ...detail, block: b } } : s.details,
      };
    }

    case "block_deleted": {
      const id = ev.block_id;
      const graphs: AppState["graphs"] = {};
      for (const [pid, g] of Object.entries(s.graphs)) {
        graphs[pid] = {
          ...mapLanes(g, (l) => (l.blocks.some((b) => b.id === id) ? { ...l, blocks: l.blocks.filter((b) => b.id !== id) } : l)),
          dependencies: g.dependencies.filter((d) => d.parent_block_id !== id && d.child_block_id !== id),
        };
      }
      const { [id]: _d, ...details } = s.details;
      const { [id]: _e, ...events } = s.events;
      return { ...s, graphs, details, events };
    }

    case "session_event_appended": {
      const e = ev.event;
      const live = s.live[e.block_id];
      return {
        ...s,
        events: { ...s.events, [e.block_id]: mergeEvents(s.events[e.block_id], [e]) },
        live: live?.length ? { ...s.live, [e.block_id]: settle(live, e) } : s.live,
      };
    }

    case "live": {
      const c = ev.chunk;
      const next = applyChunk(s.live[c.block_id] ?? [], c);
      return next ? { ...s, live: { ...s.live, [c.block_id]: next } } : s;
    }

    case "lease_changed": {
      const lease = ev.lease;
      const graph = s.graphs[lease.project_id];
      const details: AppState["details"] = {};
      for (const [id, d] of Object.entries(s.details)) {
        details[id] = d.block.project_id === lease.project_id && d.block.branch === lease.branch ? { ...d, lease } : d;
      }
      return {
        ...s,
        details,
        graphs: graph
          ? { ...s.graphs, [lease.project_id]: mapLanes(graph, (l) => (l.branch === lease.branch ? { ...l, lease } : l)) }
          : s.graphs,
      };
    }

    case "node_upserted":
      return { ...s, nodes: upsertBy(s.nodes ?? [], ev.node, (n) => n.id === ev.node.id) };

    case "node_removed":
      return { ...s, nodes: s.nodes ? s.nodes.filter((n) => n.id !== ev.node_id) : s.nodes };

    case "pr_updated": {
      const pr = ev.pr;
      const graph = s.graphs[pr.project_id];
      const prs = s.prs[pr.project_id];
      return {
        ...s,
        graphs: graph
          ? { ...s.graphs, [pr.project_id]: mapLanes(graph, (l) => (l.branch === pr.branch ? { ...l, pr } : l)) }
          : s.graphs,
        prs: prs ? { ...s.prs, [pr.project_id]: upsertBy(prs, pr, (p) => p.pr_number === pr.pr_number) } : s.prs,
        details: Object.fromEntries(
          Object.entries(s.details).map(([id, d]) => [
            id,
            d.block.project_id === pr.project_id && d.block.branch === pr.branch ? { ...d, pr } : d,
          ]),
        ),
      };
    }

    case "branches_changed":
    case "origin_updated":
      // Behind/ahead counts are recomputed by the Hub; the store layer refetches the graph.
      return s;

    case "notice":
      return pushNotice(s, ev.level, ev.message);
  }
}

let noticeSeq = 0;
export function pushNotice(s: AppState, level: NoticeLevel, message: string): AppState {
  return { ...s, notices: [...s.notices.slice(-4), { id: ++noticeSeq, level, message }] };
}

export function leaseMatches(l: BranchLease | null | undefined, project_id: string, branch: string) {
  return !!l && sameLease(l, { project_id, branch });
}
