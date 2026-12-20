// What the UI is shown while the Hub can't be reached: answers to the Hub's GET routes made from
// what this device has. `client.ts` asks here, and only here, once a request could not reach
// the Hub. OWNER: W5.
//
// * Desktop app: this computer's daemon (`local_view`), which reads the branch folders, the
//   artifacts folder and the chats it ran. Files, diffs and commits come from the folders (they
//   are the truth); projects, the timeline, chats and conversations are the last copy from the
//   Hub with what this computer knows laid over it.
// * Everywhere: the last answers saved by `snapshot.ts`. A dashboard's page gets the last answer to the same call, with
//   `kept_at` saying from when.
import type {
  CallDashboardRequest,
  ArtifactList,
  Block,
  BlockDetail,
  BranchGraph,
  BranchLane,
  CommitInfo,
  LaneCommits,
  Node,
  Project,
  SessionEvent,
} from "../bindings";
import { localView, type LocalQuery } from "../lib/tauri";
import { onThisComputer } from "./hub";
import { saved, savedCall, save } from "./snapshot";

/** `crates/daemon/src/local_view.rs` */
export type LocalBranch = { branch: string; path: string; exists: boolean; tip: CommitInfo | null; uncommitted: number };
export type LocalProject = { project: Project; branches: LocalBranch[]; blocks: Block[] };
export type LocalOverview = { node_id: string | null; projects: LocalProject[] };

/** Nothing on this device can answer. */
export class NotHere extends Error {
  constructor() {
    super("The Hub can't be reached, and this device has no copy of that.");
    this.name = "NotHere";
  }
}

async function ask<T>(q: LocalQuery): Promise<T | undefined> {
  if (!onThisComputer()) return undefined;
  return localView<T>(q).catch(() => undefined);
}

let overview: { at: number; value: Promise<LocalOverview | undefined> } | null = null;
function localOverview(): Promise<LocalOverview | undefined> {
  if (!overview || Date.now() - overview.at > 5_000) overview = { at: Date.now(), value: ask<LocalOverview>({ what: "overview" }) };
  return overview.value;
}

async function localProject(id: string): Promise<LocalProject | undefined> {
  return (await localOverview())?.projects.find((p) => p.project.id === id);
}

const savedValue = async <T,>(path: string): Promise<T | undefined> => (await saved(path))?.value as T | undefined;

// --- pure: laying this computer's knowledge over the last copy --------------------------------

/** Projects the Hub listed last, plus those only this computer knows. */
export function mergeProjects(kept: Project[] | undefined, local: LocalProject[]): Project[] {
  const out = [...(kept ?? [])];
  for (const p of local) if (!out.some((k) => k.id === p.project.id)) out.push(p.project);
  return out;
}

function laneOf(b: LocalBranch, blocks: Block[]): BranchLane {
  return {
    branch: b.branch,
    parent_branch: null,
    blocks: blocks.filter((x) => x.branch === b.branch),
    behind_origin: 0,
    ahead_origin: 0,
    on_hub: true,
    tip: b.tip,
    dirty: dirtyOf(b),
    last_activity_at: Math.max(b.tip?.committed_at ?? 0, ...blocks.filter((x) => x.branch === b.branch).map((x) => x.updated_at)),
  };
}

function dirtyOf(b: LocalBranch): BranchLane["dirty"] {
  return b.uncommitted ? { files: b.uncommitted, node_name: "this computer", node_online: true, synced_at: Date.now(), unfinished: null } : null;
}

/**
 * The timeline: the last copy with this computer's folders (tip, uncommitted work) and chats laid
 * over it, or, without a copy, one made from what this computer has.
 */
export function mergeGraph(kept: BranchGraph | undefined, local: LocalProject | undefined, projectId: string): BranchGraph | undefined {
  if (!kept && !local) return undefined;
  const graph: BranchGraph = kept ? { ...kept, lanes: kept.lanes.map((l) => ({ ...l, blocks: [...l.blocks] })) } : { project_id: projectId, lanes: [], dependencies: [] };
  if (!local) return graph;
  for (const b of local.branches.filter((b) => b.exists)) {
    const lane = graph.lanes.find((l) => l.branch === b.branch);
    if (!lane) graph.lanes.push(laneOf(b, local.blocks));
    else {
      lane.tip = b.tip ?? lane.tip;
      lane.dirty = dirtyOf(b);
    }
  }
  for (const block of local.blocks) {
    const lane = graph.lanes.find((l) => l.blocks.some((x) => x.id === block.id));
    if (lane) {
      const i = lane.blocks.findIndex((x) => x.id === block.id);
      if (block.updated_at > lane.blocks[i].updated_at) lane.blocks[i] = block;
      continue;
    }
    if (kept?.cleaned_up?.some((x) => x.id === block.id)) continue;
    let home = graph.lanes.find((l) => l.branch === block.branch);
    if (!home) {
      home = { branch: block.branch, parent_branch: null, blocks: [], behind_origin: 0, ahead_origin: 0, last_activity_at: block.updated_at };
      graph.lanes.push(home);
    }
    home.blocks.push(block);
  }
  return graph;
}

/** The conversation: the last copy, then what this computer has that it lacks, in its order. */
export function mergeEvents(kept: SessionEvent[] | undefined, local: SessionEvent[] | undefined): SessionEvent[] {
  const out = [...(kept ?? [])];
  const known = new Set(out.map((e) => e.id));
  let seq = out.reduce((m, e) => Math.max(m, e.seq), 0);
  for (const e of local ?? []) if (!known.has(e.id)) out.push({ ...e, seq: ++seq });
  return out;
}

export function blockDetail(block: Block): BlockDetail {
  return { block, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] };
}

// --- routes -----------------------------------------------------------------------------------

const PROJECT = /^\/projects\/([^/?]+)(\/[^?]*)?(?:\?(.*))?$/;
const CALL = /^\/projects\/[^/?]+\/dashboards\/[^/?]+\/call$/;
const BLOCK = /^\/blocks\/([^/?]+)(\/[^?]*)?(?:\?(.*))?$/;

/** Key under which one lane's commits are kept (`POST …/graph/commits` answers several). */
const laneKey = (project: string, branch: string) => `/projects/${project}/graph/commits#${branch}`;

/** After a successful `graph/commits`: keep each lane by itself. */
export function saveLaneCommits(project: string, lanes: LaneCommits[]) {
  for (const l of lanes) void save(laneKey(project, l.branch), l);
}

/** An answer for `method path` from this device; throws [`NotHere`] when there is none. */
export async function answer(method: string, path: string, body?: unknown): Promise<unknown> {
  const value = await find(method, path, body);
  if (value === undefined) throw new NotHere();
  return value;
}

async function find(method: string, path: string, body?: unknown): Promise<unknown> {
  if (path === "/projects") {
    const [kept, local] = await Promise.all([savedValue<Project[]>(path), localOverview()]);
    return kept || local ? mergeProjects(kept, local?.projects ?? []) : undefined;
  }
  if (CALL.test(path)) {
    const kept = await savedCall(path, body as CallDashboardRequest);
    return kept && { ...(kept.value as object), kept_at: kept.at };
  }
  const p = PROJECT.exec(path);
  if (p) {
    const [, id, rest = "", qs = ""] = p;
    const project = decodeURIComponent(id);
    const q = new URLSearchParams(qs);
    switch (rest) {
      case "/graph": {
        const [kept, local] = await Promise.all([savedValue<BranchGraph>(path), localProject(project)]);
        return mergeGraph(kept, local, project);
      }
      case "/graph/commits": {
        const branches = (body as { branches?: string[] } | undefined)?.branches ?? [];
        const local = (await ask<LaneCommits[]>({ what: "commits", project_id: project, branches })) ?? [];
        const rest = await Promise.all(
          branches.filter((b) => !local.some((l) => l.branch === b)).map((b) => savedValue<LaneCommits>(laneKey(project, b))),
        );
        return [...local, ...rest.filter((l): l is LaneCommits => !!l)];
      }
      case "/code/files":
      case "/code/file":
      case "/code/diff": {
        const branch = q.get("branch");
        if (branch && q.get("version") !== "origin") {
          const what = rest === "/code/files" ? "tree" : rest === "/code/file" ? "file" : "diff";
          const query = (what === "file"
            ? { what, project_id: project, branch, path: q.get("path") ?? "", commit: q.get("commit") }
            : { what, project_id: project, branch, commit: q.get("commit") }) as LocalQuery;
          const fromDisk = await ask(query);
          if (fromDisk !== undefined) return fromDisk;
        }
        return savedValue(path);
      }
      case "/artifacts":
        return (await ask<ArtifactList>({ what: "artifacts", project_id: project })) ?? savedValue(path);
      case "/artifacts/file": {
        const file = await ask<{ base64: string; mime: string }>({ what: "artifact_file", project_id: project, path: q.get("path") ?? "" });
        if (!file) return undefined;
        const bytes = Uint8Array.from(atob(file.base64), (c) => c.charCodeAt(0));
        return new Response(bytes, { headers: { "Content-Type": file.mime } });
      }
    }
    return savedValue(path);
  }
  const b = BLOCK.exec(path);
  if (b) {
    const [, id, rest = ""] = b;
    const block = decodeURIComponent(id);
    if (rest === "") {
      const kept = await savedValue<BlockDetail>(path);
      if (kept) return kept;
      const local = (await localOverview())?.projects.flatMap((p) => p.blocks).find((x) => x.id === block);
      return local ? blockDetail(local) : undefined;
    }
    if (rest === "/events") {
      const whole = path.split("?")[0];
      const [kept, local] = await Promise.all([savedValue<SessionEvent[]>(whole), ask<SessionEvent[]>({ what: "events", block_id: block })]);
      if (!kept && !local) return undefined;
      const after = Number(new URLSearchParams(path.split("?")[1] ?? "").get("after_seq") ?? 0);
      return mergeEvents(kept, local).filter((e) => e.seq > after);
    }
  }
  if (method !== "GET") return undefined;
  if (path === "/nodes") {
    // This computer is up, whatever the Hub said last.
    const [kept, local] = await Promise.all([savedValue<Node[]>(path), localOverview()]);
    return kept?.map((n) => (n.id === local?.node_id ? { ...n, status: "online" as const } : n));
  }
  return savedValue(path);
}

/** Tests. */
export function forgetOverview() {
  overview = null;
}
