// Pure state shape + ServerEvent reducer (unit-tested). OWNER: W5.
import type {
  AppOutput,
  Block,
  BlockDetail,
  BlockId,
  BranchGraph,
  BranchLane,
  BranchLease,
  BranchSyncView,
  CodeGraphStatus,
  CommitCi,
  PullRequest,
  LiveItem,
  Node,
  NoticeLevel,
  Project,
  ProjectId,
  RunId,
  SandboxBackend,
  ServerEvent,
  SessionEvent,
  SyncMode,
  User,
} from "../bindings";
import type { ConnectionStatus } from "../api/ws";
import { applyChunk, settle } from "../lib/live";
import { spent } from "../lib/family";
import { mergeOutput } from "../lib/apps";

export interface Notice {
  id: number;
  level: NoticeLevel;
  message: string;
}

export interface AppState {
  token: string | null;
  currentUser: User | null;
  sessionChecked: boolean;
  connection: ConnectionStatus;
  hubVersion: string | null;
  projects: Project[] | null;
  graphs: Record<ProjectId, BranchGraph>;
  /** Goes up when branches, uncommitted work or who may edit them changed. */
  branchRevs: Record<ProjectId, number>;
  /** Version of each project's artifacts the Hub last announced: reload the list when it moves. */
  artifactRevs: Record<ProjectId, number>;
  /** Goes up when a project's dashboards (files, modes) change; `<project>/<name>` when a dashboard's data does. */
  dashboardRevs: Record<ProjectId, number>;
  dashboardDataRevs: Record<string, number>;
  /** Latest Code Graph status per project (live-updated via `ServerEvent::CodeGraphChanged`). */
  codegraphs: Record<ProjectId, CodeGraphStatus>;
  details: Record<BlockId, BlockDetail>;
  /** Session events per block, sorted by `seq`, deduplicated. */
  events: Record<BlockId, SessionEvent[]>;
  /** What agents are writing right now, for chats that are open (see `lib/live.ts`). */
  live: Record<BlockId, LiveItem[]>;
  nodes: Node[] | null;
  sandboxBackends: SandboxBackend[] | null;
  /** What of each branch's folder the Hub doesn't have yet, as the node holding it said (see `lib/sync.ts`). */
  sync: Record<ProjectId, Record<string, BranchSyncView>>;
  /** The Hub's setting: nodes sync by themselves (`automatic`) or when the user presses Sync. */
  syncMode: SyncMode;
  /** Goes up when the Hub says sandbox backends changed: reload `GET /sandbox-backends`. */
  backendsRev: number;
  /** Goes up when an agent's `/commands` changed: reload `GET /agent-commands`. */
  commandsRev: number;
  /** Per project, goes up when what runs on its branches changed: reload `GET /projects/{id}/apps`. */
  appRevs: Record<ProjectId, number>;
  /** Per project, goes up when a terminal of it, or who has one of its branches, changed: reload `GET /projects/{id}/terminals`. */
  terminalRevs: Record<ProjectId, number>;
  /** Goes up when any chat's ports changed (the Application page lists them too). */
  portsRev: number;
  /** The end of the output of runs whose output a page shows (`lib/apps.ts::mergeOutput`). */
  appOutputs: Record<RunId, AppOutput>;
  prs: Record<ProjectId, PullRequest[]>;
  /** Latest commit-level CI/CD snapshots pushed via `ServerEvent::CommitCiUpdated`. */
  commitCi: Record<ProjectId, Record<string, CommitCi>>;
  /** When each project was last compared with its origin, as far as this window knows. */
  synced: Record<ProjectId, number>;
  notices: Notice[];
}

export const initialState = (token: string | null = null): AppState => ({
  token,
  currentUser: null,
  sessionChecked: false,
  connection: "closed",
  hubVersion: null,
  backendsRev: 0,
  commandsRev: 0,
  appRevs: {},
  terminalRevs: {},
  portsRev: 0,
  appOutputs: {},
  projects: null,
  graphs: {},
  branchRevs: {},
  artifactRevs: {},
  dashboardRevs: {},
  dashboardDataRevs: {},
  codegraphs: {},
  details: {},
  events: {},
  live: {},
  nodes: null,
  sandboxBackends: null,
  sync: {},
  syncMode: "automatic",
  prs: {},
  commitCi: {},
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

const bump = (revs: Record<ProjectId, number>, id: ProjectId) => ({ ...revs, [id]: (revs[id] ?? 0) + 1 });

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
  const laneless = !g.lanes.some((l) => l.branch === block.branch);
  // A finished one-shot subagent whose branch is gone has no lane, and gets none back: it stays a chat in `cleaned_up`.
  const tidied = laneless && spent(block);
  const known = g.cleaned_up?.some((b) => b.id === block.id);
  const cleaned_up = tidied ? upsertBy(g.cleaned_up ?? [], block, (b) => b.id === block.id) : known ? g.cleaned_up!.filter((b) => b.id !== block.id) : g.cleaned_up;
  if (tidied) return { ...g, cleaned_up, lanes: g.lanes.map((l) => (l.blocks.some((b) => b.id === block.id) ? { ...l, blocks: l.blocks.filter((b) => b.id !== block.id) } : l)) };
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
  return { ...g, lanes, cleaned_up };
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
        // A check and commands in the background go on after the turn (`lib/timeline.ts::withLive`).
        live: working || !s.live[b.id]?.length ? s.live : { ...s.live, [b.id]: s.live[b.id].filter((l) => l.part === "check" || l.part === "background") },
        // Turnout's reviewers are no chats of the user's: only their own page shows them.
        graphs: graph && !b.reviewer ? { ...s.graphs, [b.project_id]: upsertBlockInGraph(graph, b) } : s.graphs,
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
          cleaned_up: g.cleaned_up?.filter((b) => b.id !== id),
        };
      }
      const { [id]: _d, ...details } = s.details;
      const { [id]: _e, ...events } = s.events;
      return { ...s, graphs, details, events };
    }

    case "session_event_appended": {
      const e = ev.event;
      // Not open yet: loading it brings all of them (`loadEvents`).
      if (!s.events[e.block_id]) return s;
      const live = s.live[e.block_id];
      return {
        ...s,
        events: { ...s.events, [e.block_id]: mergeEvents(s.events[e.block_id], [e]) },
        live: live?.length ? { ...s.live, [e.block_id]: settle(live, e) } : s.live,
      };
    }

    case "session_rewound": {
      const id = ev.block_id;
      const gone = new Set(ev.removed);
      const kept = s.events[id]?.filter((e) => !gone.has(e.id));
      // An agent that is at work on an earlier message goes on.
      const work = s.details[id]?.block.work;
      return {
        ...s,
        events: kept ? { ...s.events, [id]: kept } : s.events,
        live: s.live[id]?.length && !(work && !gone.has(work.turn)) ? { ...s.live, [id]: [] } : s.live,
      };
    }

    case "browser_changed": {
      const d = s.details[ev.block_id];
      return d ? { ...s, details: { ...s.details, [ev.block_id]: { ...d, browser: ev.state } } } : s;
    }

    case "desktop_changed": {
      const d = s.details[ev.block_id];
      return d ? { ...s, details: { ...s.details, [ev.block_id]: { ...d, desktop: ev.state } } } : s;
    }

    case "ports_changed": {
      const d = s.details[ev.block_id];
      const next = { ...s, portsRev: s.portsRev + 1 };
      return d ? { ...next, details: { ...s.details, [ev.block_id]: { ...d, ports: ev.ports } } } : next;
    }

    case "bg_commands_changed": {
      const d = s.details[ev.block_id];
      return d ? { ...s, details: { ...s.details, [ev.block_id]: { ...d, bg_commands: ev.commands } } } : s;
    }

    case "app_changed":
      return { ...s, appRevs: bump(s.appRevs, ev.run.project_id) };

    case "app_removed": {
      const { [ev.run_id]: _, ...outputs } = s.appOutputs;
      return { ...s, appRevs: bump(s.appRevs, ev.project_id), appOutputs: outputs };
    }

    case "terminal_changed":
      return { ...s, terminalRevs: bump(s.terminalRevs, ev.terminal.project_id) };

    case "terminal_removed":
      return { ...s, terminalRevs: bump(s.terminalRevs, ev.project_id) };

    case "app_output": {
      const cur = s.appOutputs[ev.run_id];
      if (!cur) return s;
      const next = mergeOutput(cur, ev.offset, ev.text);
      // A gap: drop what is kept, the page that shows it asks again.
      if (!next) {
        const { [ev.run_id]: _, ...rest } = s.appOutputs;
        return { ...s, appOutputs: rest };
      }
      return next === cur ? s : { ...s, appOutputs: { ...s.appOutputs, [ev.run_id]: next } };
    }

    case "pins_changed": {
      const d = s.details[ev.block_id];
      return d ? { ...s, details: { ...s.details, [ev.block_id]: { ...d, pins: ev.pins } } } : s;
    }

    case "live": {
      const c = ev.chunk;
      const next = applyChunk(s.live[c.block_id] ?? [], c);
      return next ? { ...s, live: { ...s.live, [c.block_id]: next } } : s;
    }

    case "lease_changed": {
      const lease = ev.lease;
      const graph = s.graphs[lease.project_id];
      const appRevs = bump(s.appRevs, lease.project_id);
      const terminalRevs = bump(s.terminalRevs, lease.project_id);
      const details: AppState["details"] = {};
      for (const [id, d] of Object.entries(s.details)) {
        details[id] = d.block.project_id === lease.project_id && d.block.branch === lease.branch ? { ...d, lease } : d;
      }
      return {
        ...s,
        appRevs,
        terminalRevs,
        details,
        graphs: graph
          ? { ...s.graphs, [lease.project_id]: mapLanes(graph, (l) => (l.branch === lease.branch ? { ...l, lease } : l)) }
          : s.graphs,
      };
    }

    case "sync_changed":
      return { ...s, sync: { ...s.sync, [ev.project_id]: { ...s.sync[ev.project_id], [ev.view.sync.branch]: ev.view } } };

    case "node_upserted":
      return { ...s, nodes: upsertBy(s.nodes ?? [], ev.node, (n) => n.id === ev.node.id) };

    case "sandbox_backends_changed":
      return { ...s, backendsRev: s.backendsRev + 1 };

    case "agent_commands_changed":
      return { ...s, commandsRev: s.commandsRev + 1 };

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
        prs: prs ? { ...s.prs, [pr.project_id]: upsertBy(prs, pr, (p) => p.number === pr.number) } : s.prs,
        details: Object.fromEntries(
          Object.entries(s.details).map(([id, d]) => [
            id,
            d.block.project_id === pr.project_id && d.block.branch === pr.branch ? { ...d, pr } : d,
          ]),
        ),
      };
    }

    case "commit_ci_updated": {
      if (!ev.updates.length) return s;
      const prev = s.commitCi[ev.project_id] ?? {};
      const next = { ...prev };
      for (const u of ev.updates) next[u.sha] = u.ci;
      return { ...s, commitCi: { ...s.commitCi, [ev.project_id]: next } };
    }

    case "branches_changed":
    case "origin_updated":
      // Behind/ahead counts are recomputed by the Hub; the store layer refetches the graph.
      return { ...s, branchRevs: { ...s.branchRevs, [ev.project_id]: (s.branchRevs[ev.project_id] ?? 0) + 1 } };

    case "artifacts_changed":
      return { ...s, artifactRevs: { ...s.artifactRevs, [ev.project_id]: ev.version } };

    case "dashboard_changed": {
      const revs = ev.data ? "dashboardDataRevs" : "dashboardRevs";
      const key = ev.data ? `${ev.project_id}/${ev.name}` : ev.project_id;
      return { ...s, [revs]: { ...s[revs], [key]: (s[revs][key] ?? 0) + 1 } };
    }

    case "code_graph_changed":
      return { ...s, codegraphs: { ...s.codegraphs, [ev.status.project_id]: ev.status } };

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
