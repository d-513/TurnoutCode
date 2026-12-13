// App store singleton + async actions (API calls that update the store). OWNER: W5.
import type {
  BlockAction,
  BlockId,
  CreateBlockRequest,
  CreateProjectRequest,
  MergeBranchesRequest,
  NoticeLevel,
  PrAction,
  ProjectId,
  ServerEvent,
} from "../bindings";
import { api, errorMessage, getToken, onTokenChange, setToken } from "../api/client";
import { connectEvents } from "../api/ws";
import { createStore, useStore } from "./store";
import { initialState, mergeEvents, pushNotice, reduceServerEvent, type AppState } from "./reducer";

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

export function handleServerEvent(ev: ServerEvent) {
  set((s) => reduceServerEvent(s, ev));
  if ((ev.type === "origin_updated" || ev.type === "branches_changed") && appStore.get().graphs[ev.project_id]) {
    void loadGraph(ev.project_id).catch(() => {});
  }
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
  const d = await api.getBlock(id);
  set((s) => ({ ...s, details: { ...s.details, [id]: d } }));
  return d;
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
