// App store singleton + async actions (API calls that update the store). OWNER: W5.
import type {
  BlockAction,
  BlockId,
  CreateBlockRequest,
  CreateBranchRequest,
  CreateProjectRequest,
  LiveChunk,
  MergeBranchesRequest,
  NoticeLevel,
  PrAction,
  ProjectId,
  PullBranchRequest,
  ServerEvent,
} from "../bindings";
import { api, errorMessage, getToken, onTokenChange, setToken } from "../api/client";
import { connectEvents } from "../api/ws";
import { applyChunk } from "../lib/live";
import { createStore, useStore } from "./store";
import { initialState, mergeEvents, pushNotice, reduceServerEvent, upsertLane, type AppState } from "./reducer";

export const appStore = createStore<AppState>(initialState(getToken()));

export function useApp<S>(selector: (s: AppState) => S): S {
  return useStore(appStore, selector);
}

const set = appStore.set;

// Keep `token` in sync with localStorage (login, logout, forced logout on 401).
onTokenChange((token) => set((s) => (token ? { ...s, token } : initialState(null))));

export function notify(level: NoticeLevel, message: string) {
  set((s) => pushNotice(s, level, message));
}
export function dismissNotice(id: number) {
  set((s) => ({ ...s, notices: s.notices.filter((n) => n.id !== id) }));
}

/** Run an API call; on failure show a toast and rethrow. */
async function guarded<T>(p: Promise<T>, what: string): Promise<T> {
  try {
    return await p;
  } catch (e) {
    notify("error", `${what}: ${errorMessage(e)}`);
    throw e;
  }
}

/** Live chunks of the next few milliseconds, applied together: an agent can send a hundred a second. */
let chunks: LiveChunk[] = [];
let flushing: ReturnType<typeof setTimeout> | null = null;
/** Chunks that arrive while a chat is being (re)loaded: the answer may be older than they are. */
const early = new Map<BlockId, LiveChunk[]>();
/** Live texts whose beginning even the Hub doesn't have. */
const headless = new Set<string>();

function flushLive() {
  if (flushing) clearTimeout(flushing);
  flushing = null;
  if (!chunks.length) return;
  const now = chunks;
  chunks = [];
  set((s) => now.reduce((s, chunk) => reduceServerEvent(s, { type: "live", chunk }), s));
}

function onLive(c: LiveChunk) {
  const loading = early.get(c.block_id);
  if (loading) loading.push(c);
  else if (!appStore.get().details[c.block_id]) return; // Not open: loading it brings the text so far.
  else if (c.at > 0 && !chunks.some((x) => x.id === c.id) && !applyChunk(appStore.get().live[c.block_id] ?? [], c)) {
    const key = `${c.id}:${c.part}`;
    if (headless.has(key)) return;
    headless.add(key);
    void loadBlock(c.block_id).catch(() => {});
    early.get(c.block_id)?.push(c);
    return;
  }
  chunks.push(c);
  flushing ??= setTimeout(flushLive, 30);
}

export function handleServerEvent(ev: ServerEvent) {
  if (ev.type === "live") return onLive(ev.chunk);
  flushLive();
  set((s) => reduceServerEvent(s, ev));
  if ((ev.type === "origin_updated" || ev.type === "branches_changed") && appStore.get().graphs[ev.project_id]) {
    reloadGraph(ev.project_id);
  }
}

/** Branch events come in bursts (a fetch can move hundreds): one request at a time, then one more. */
const reloading = new Map<ProjectId, { again: boolean }>();
function reloadGraph(id: ProjectId) {
  const busy = reloading.get(id);
  if (busy) {
    busy.again = true;
    return;
  }
  const run = { again: false };
  reloading.set(id, run);
  void loadGraph(id)
    .catch(() => {})
    .finally(() => {
      reloading.delete(id);
      if (run.again) reloadGraph(id);
    });
}

/** Connect the realtime stream; refetches loaded views after a reconnect. */
export function startRealtime(): () => void {
  return connectEvents({
    onEvent: handleServerEvent,
    onStatus: (connection) => set((s) => ({ ...s, connection })),
    onReconnect: () => {
      const s = appStore.get();
      void loadProjects().catch(() => {});
      if (s.nodes) void loadNodes().catch(() => {});
      Object.keys(s.graphs).forEach((pid) => void loadGraph(pid).catch(() => {}));
      Object.keys(s.events).forEach((bid) => void loadEvents(bid).catch(() => {}));
      Object.keys(s.details).forEach((bid) => void loadBlock(bid).catch(() => {}));
    },
  });
}

// --- auth -------------------------------------------------------------------------------

export async function login(username: string, password: string) {
  const res = await api.login({ username, password });
  setToken(res.token);
}

/** Dev bearer token (`TURNOUT_API_TOKEN`): validate it against an authenticated route first. */
export async function loginWithToken(token: string) {
  const prev = getToken();
  localStorage.setItem("turnout.token", token);
  try {
    await api.listProjects();
  } catch (e) {
    if (prev) localStorage.setItem("turnout.token", prev);
    else localStorage.removeItem("turnout.token");
    throw e;
  }
  setToken(token);
}

export function logout() {
  setToken(null);
}

// --- projects / graph -------------------------------------------------------------------

export async function loadProjects() {
  const projects = await api.listProjects();
  set((s) => ({ ...s, projects }));
  return projects;
}

export async function createProject(req: CreateProjectRequest) {
  const p = await api.createProject(req);
  set((s) => ({ ...s, projects: [...(s.projects ?? []).filter((x) => x.id !== p.id), p] }));
  return p;
}

export async function renameProject(id: ProjectId, name: string) {
  const p = await api.updateProject(id, { name });
  set((s) => ({ ...s, projects: (s.projects ?? []).map((x) => (x.id === id ? p : x)) }));
  return p;
}

export async function deleteProject(id: ProjectId) {
  await api.deleteProject(id);
  set((s) => {
    const { [id]: _graph, ...graphs } = s.graphs;
    return { ...s, graphs, projects: (s.projects ?? []).filter((x) => x.id !== id) };
  });
}

/** Merge `req.head` into `req.base` on the Hub; the graph is refreshed when something changed. */
export async function mergeBranches(projectId: ProjectId, req: MergeBranchesRequest) {
  const res = await api.mergeBranches(projectId, req);
  if (res.chat) handleServerEvent({ type: "block_upserted", block: res.chat });
  if (res.outcome !== "conflicts") await loadGraph(projectId).catch(() => {});
  return res;
}

/** Create a branch without starting a chat on it. */
export async function createBranch(projectId: ProjectId, req: CreateBranchRequest) {
  const lane = await api.createBranch(projectId, req);
  set((s) => (s.graphs[projectId] ? { ...s, graphs: { ...s.graphs, [projectId]: upsertLane(s.graphs[projectId], lane) } } : s));
  return lane;
}
/** Bring what is on origin into the branch. */
export async function pullBranch(projectId: ProjectId, req: PullBranchRequest) {
  const res = await api.pullBranch(projectId, req);
  if (res.chat) handleServerEvent({ type: "block_upserted", block: res.chat });
  if (res.outcome !== "conflicts") await loadGraph(projectId).catch(() => {});
  return res;
}
/** Fetch from origin (and pull requests) now, then reload the branches. */
export async function syncProject(projectId: ProjectId) {
  await api.syncProject(projectId);
  set((s) => ({ ...s, synced: { ...s.synced, [projectId]: Date.now() } }));
  return loadGraph(projectId);
}
export async function pushBranch(projectId: ProjectId, branch: string) {
  const res = await guarded(api.pushBranch(projectId, branch), `Push ${branch}`);
  notify("info", `Pushed ${branch} to origin`);
  await loadGraph(projectId).catch(() => {});
  return res;
}

export async function loadGraph(projectId: ProjectId) {
  const g = await api.getGraph(projectId);
  set((s) => ({ ...s, graphs: { ...s.graphs, [projectId]: g } }));
  return g;
}

export async function loadPrs(projectId: ProjectId) {
  const prs = await api.listPrs(projectId);
  set((s) => ({ ...s, prs: { ...s.prs, [projectId]: prs } }));
  return prs;
}

export async function prAction(projectId: ProjectId, action: PrAction, label: string) {
  const block = await guarded(api.prAction(projectId, action), label);
  handleServerEvent({ type: "block_upserted", block });
  notify("info", `${label}: started “${block.title}”`);
  return block;
}

export async function forceUnlock(projectId: ProjectId, branch: string) {
  const lease = await guarded(api.forceUnlock(projectId, { branch, grant_to: null }), "Force unlock");
  handleServerEvent({ type: "lease_changed", lease });
  notify("warn", `Lease on ${branch} force-unlocked (epoch ${lease.lease_epoch})`);
  return lease;
}

export async function createBlock(projectId: ProjectId, req: CreateBlockRequest) {
  const block = await api.createBlock(projectId, req);
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

// --- blocks -----------------------------------------------------------------------------

export async function loadBlock(id: BlockId) {
  const meanwhile = early.get(id) ?? [];
  early.set(id, meanwhile);
  try {
    const d = await api.getBlock(id);
    flushLive();
    const live = meanwhile.reduce((items, c) => applyChunk(items, c) ?? items, d.live);
    set((s) => ({ ...s, details: { ...s.details, [id]: d }, live: { ...s.live, [id]: live } }));
    return d;
  } finally {
    early.delete(id);
  }
}

export async function loadEvents(id: BlockId) {
  const existing = appStore.get().events[id];
  const after = existing?.length ? existing[existing.length - 1].seq : undefined;
  const evs = await api.listEvents(id, after);
  set((s) => ({ ...s, events: { ...s.events, [id]: mergeEvents(s.events[id], evs) } }));
}

export async function sendPrompt(id: BlockId, text: string) {
  const ev = await guarded(api.prompt(id, text), "Send prompt");
  handleServerEvent({ type: "session_event_appended", event: ev });
  return ev;
}

export async function blockAction(id: BlockId, action: BlockAction) {
  const block = await guarded(api.blockAction(id, action), `Action ${action.action}`);
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

export async function updateBlockHarness(id: BlockId, harness: CreateBlockRequest["harness"]) {
  const block = await guarded(api.updateBlock(id, { harness }), "Change harness");
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

// --- nodes ------------------------------------------------------------------------------

export async function loadNodes() {
  const nodes = await api.listNodes();
  set((s) => ({ ...s, nodes }));
  return nodes;
}

/** Test helper: reset to a fresh state (keeps the current token). */
export function resetAppStore() {
  set(initialState(getToken()));
}
