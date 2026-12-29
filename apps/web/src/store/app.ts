// App store singleton + async actions (API calls that update the store). OWNER: W5.
import type {
  RunId,
  RewriteChoice,
  BlockAction,
  TaskAction,
  BlockId,
  CommitRequest,
  CreateBlockRequest,
  CreateBranchRequest,
  CreateProjectRequest,
  LiveChunk,
  MergeBranchesRequest,
  NoticeLevel,
  PrAction,
  ProjectId,
  PullBranchRequest,
  RestackRequest,
  ServerEvent,
  SessionEvent,
  SessionEventId,
  StepInput,
  StepKind,
  SyncMode,
  UpdateBlockRequest,
} from "../bindings";
import { api, errorMessage, getToken, onAuthInvalidated, onTokenChange, setToken } from "../api/client";
import { connectEvents } from "../api/ws";
import { hubLink, hubOffline, markOnline, onHubBack, onThisComputer } from "../api/hub";
import { getDaemonStatus } from "../lib/tauri";
import { applyChunk } from "../lib/live";
import { createStore, useStore } from "./store";
import { unsettleChat } from "./settled";
import { initialState, mergeEvents, pushNotice, reduceServerEvent, upsertLane, type AppState } from "./reducer";

export const appStore = createStore<AppState>(initialState(getToken()));

export function useApp<S>(selector: (s: AppState) => S): S {
  return useStore(appStore, selector);
}

const set = appStore.set;

// Keep `token` in sync with localStorage (login, logout, forced logout on 401).
onTokenChange((token) => set((s) => (token ? { ...s, token } : { ...initialState(null), sessionChecked: true })));
onAuthInvalidated(() => set(() => ({ ...initialState(null), sessionChecked: true })));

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
  if (ev.type === "sandbox_backends_changed" && appStore.get().sandboxBackends !== null) {
    void loadSandboxBackends().catch(() => {});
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

/** Everything loaded, again: after a reconnect, and when the Hub is back after being away. */
let reloaded = 0;
function reloadAll() {
  // The Hub coming back and the event stream reconnecting are usually the same moment.
  if (Date.now() - reloaded < 1_000) return;
  reloaded = Date.now();
  const s = appStore.get();
  modeLoaded = false;
  void loadProjects().catch(() => {});
  if (s.nodes) void loadNodes().catch(() => {});
  Object.keys(s.graphs).forEach((pid) => void loadGraph(pid).catch(() => {}));
  Object.keys(s.events).forEach((bid) => void loadEvents(bid, true).catch(() => {}));
  Object.keys(s.details).forEach((bid) => void loadBlock(bid).catch(() => {}));
  Object.keys(s.appOutputs).forEach((id) => void loadAppOutput(id).catch(() => {}));
  Object.keys(s.codegraphs).forEach((pid) => void loadCodegraph(pid).catch(() => {}));
}

// Without the Hub, what the store last heard of this computer's node (often "offline", said by a
// Hub that was shutting down) is wrong: this computer is right here. The Hub's word comes back
// with everything else when it answers.
hubLink.subscribe(() => {
  if (!hubOffline() || !onThisComputer()) return;
  void getDaemonStatus()
    .then(({ node_id }) => {
      if (!node_id) return;
      set((s) => (s.nodes?.some((n) => n.id === node_id && n.status !== "online") ? { ...s, nodes: s.nodes.map((n) => (n.id === node_id ? { ...n, status: "online" } : n)) } : s));
    })
    .catch(() => {});
});

// What was shown from this device's copy is replaced by the Hub's as soon as it answers again.
onHubBack(() => {
  const s = appStore.get();
  if (s.token || s.currentUser) {
    if (!s.currentUser) void loadMe().catch(() => {});
    reloadAll();
  }
});

/** Connect the realtime stream; refetches loaded views after a reconnect. */
export function startRealtime(): () => void {
  return connectEvents({
    onEvent: handleServerEvent,
    onStatus: (connection) => {
      if (connection === "open") markOnline();
      set((s) => ({ ...s, connection }));
    },
    onReconnect: reloadAll,
  });
}

// --- auth -------------------------------------------------------------------------------

/** Probe the active session (bearer token or HttpOnly OIDC cookie) and populate `currentUser`. */
export async function loadMe() {
  try {
    const user = await api.authMe();
    set((s) => ({ ...s, currentUser: user, sessionChecked: true }));
    return user;
  } catch {
    set((s) => ({ ...s, sessionChecked: true }));
    return null;
  }
}

export async function login(username: string, password: string) {
  const res = await api.login({ username, password });
  setToken(res.token);
  set((s) => ({ ...s, currentUser: res.user ?? s.currentUser, sessionChecked: true }));
}

/** Personal API token or `TURNOUT_API_TOKEN`: validate it against an authenticated route first. */
export async function loginWithToken(token: string) {
  const prev = getToken();
  localStorage.setItem("turnout.token", token);
  let user = null;
  try {
    try {
      user = await api.authMe();
    } catch {
      await api.listProjects();
    }
  } catch (e) {
    if (prev) localStorage.setItem("turnout.token", prev);
    else localStorage.removeItem("turnout.token");
    throw e;
  }
  setToken(token);
  set((s) => ({ ...s, currentUser: user, sessionChecked: true }));
}

export function logout() {
  void api.logout().catch(() => {});
  setToken(null);
  set(() => ({ ...initialState(null), sessionChecked: true }));
}

// --- projects / graph -------------------------------------------------------------------

export async function loadProjects() {
  const projects = await api.listProjects();
  set((s) => ({ ...s, projects }));
  return projects;
}

export async function loadCodegraph(projectId: ProjectId) {
  const status = await api.getCodegraph(projectId);
  set((s) => ({ ...s, codegraphs: { ...s.codegraphs, [projectId]: status } }));
  return status;
}

export function setCodegraphStatus(status: import("../bindings").CodeGraphStatus) {
  set((s) => ({ ...s, codegraphs: { ...s.codegraphs, [status.project_id]: status } }));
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

/** `null` removes the origin. The Hub refuses one it can't reach. */
export async function setProjectOrigin(id: ProjectId, origin_url: string | null) {
  const p = await api.updateProject(id, { origin_url });
  set((s) => ({ ...s, projects: (s.projects ?? []).map((x) => (x.id === id ? p : x)) }));
  await loadGraph(id).catch(() => undefined);
  return p;
}

/** Update per-project default capabilities for new chats (`default_use_browser`, `default_desktop_mode`). */
export async function updateProjectCapabilities(
  id: ProjectId,
  patch: { default_use_browser?: boolean; default_desktop_mode?: "off" | "isolated" | "host" },
) {
  const p = await api.updateProject(id, patch);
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

/** Bring `req.heads` into `req.base` on the Hub, one after the other; the graph is refreshed. */
export async function mergeBranches(projectId: ProjectId, req: MergeBranchesRequest) {
  const res = await api.mergeBranches(projectId, req);
  if (res.chat) handleServerEvent({ type: "block_upserted", block: res.chat });
  if (res.merged.length || res.chat) await loadGraph(projectId).catch(() => {});
  return res;
}

/** Put branches away (they keep their history and can come back), or bring them back. */
export async function archiveBranches(projectId: ProjectId, branches: string[], archived: boolean) {
  await guarded(api.archiveBranches(projectId, { branches, archived }), archived ? "Not archived" : "Not unarchived");
  await loadGraph(projectId).catch(() => {});
}

/** Keep `branch` up to date with `base` by itself, or stop (`base` null). */
export async function followBase(projectId: ProjectId, branch: string, base: string | null) {
  await api.followBase(projectId, { branch, base });
  await loadGraph(projectId).catch(() => {});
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
/** Put a branch whose parent was squashed onto where that went; conflicts start a chat. */
export async function restackBranch(projectId: ProjectId, req: RestackRequest) {
  const res = await api.restackBranch(projectId, req);
  if (res.chat) handleServerEvent({ type: "block_upserted", block: res.chat });
  await loadGraph(projectId).catch(() => {});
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
  const replaced = res.replaced ? `, replacing ${res.replaced} commit${res.replaced === 1 ? "" : "s"} there (Go back to… brings them back)` : "";
  notify("info", `Pushed ${branch} to origin${replaced}`);
  await loadGraph(projectId).catch(() => {});
  return res;
}

export async function goBack(projectId: ProjectId, branch: string, point: string) {
  const res = await guarded(api.goBack(projectId, { branch, point }), `Go back on ${branch}`);
  notify("info", `${branch} is back where it was`);
  await loadGraph(projectId).catch(() => {});
  return res;
}

export async function resolveRewrite(projectId: ProjectId, branch: string, choice: RewriteChoice) {
  const res = await guarded(api.resolveRewrite(projectId, { branch, choice, harness: null }), branch);
  await loadGraph(projectId).catch(() => {});
  return res;
}

/** Commit everything on `branch`, or after the turn of the agent that works there. Says how it went. */
export async function commitBranch(projectId: ProjectId, req: CommitRequest) {
  const res = await guarded(api.commit(projectId, req), "Not committed");
  if (res.outcome === "queued") notify("info", `${req.branch} is committed when the agent's turn ends`);
  else {
    const what = `Committed ${res.commit.sha.slice(0, 7)} on ${req.branch}`;
    if (res.push_error) notify("error", `${what}, but pushing failed: ${res.push_error}`);
    else notify("info", req.push ? `${what} and pushed` : what);
  }
  await loadGraph(projectId).catch(() => {});
  return res;
}
export async function cancelCommit(projectId: ProjectId, branch: string) {
  await guarded(api.cancelCommit(projectId, branch), "Not cancelled");
  await loadGraph(projectId).catch(() => {});
}

export async function loadGraph(projectId: ProjectId) {
  const g = await api.getGraph(projectId);
  set((s) => ({ ...s, graphs: { ...s.graphs, [projectId]: g } }));
  void loadSync(projectId).catch(() => {});
  return g;
}

// --- sync ---------------------------------------------------------------------------------

let modeLoaded = false;

/** What the nodes holding this project's branches say they have not synced yet (and the setting). */
export async function loadSync(projectId: ProjectId) {
  if (!modeLoaded) {
    modeLoaded = true;
    void api
      .getHubSettings()
      .then((h) => set((s) => ({ ...s, syncMode: h.sync_mode })))
      .catch(() => (modeLoaded = false));
  }
  const views = await api.branchSync(projectId);
  set((s) => ({ ...s, sync: { ...s.sync, [projectId]: Object.fromEntries(views.map((v) => [v.sync.branch, v])) } }));
}

export async function setSyncMode(mode: SyncMode) {
  const h = await guarded(api.updateHubSettings({ sync_mode: mode }), "Saving the sync setting");
  set((s) => ({ ...s, syncMode: h.sync_mode }));
}

/** Ask the node that holds the branch to bring everything to the Hub now. Progress arrives as events. */
export async function syncNow(projectId: ProjectId, branch: string) {
  try {
    await api.refreshCode(projectId, branch);
  } catch (e) {
    notify("error", `Sync: ${errorMessage(e)}`);
  } finally {
    void loadSync(projectId).catch(() => {});
  }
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

/** What the Hub sends at most in one answer. */
const EVENTS_PAGE = 1000;
const loadingEvents = new Map<BlockId, Promise<void>>();

/**
 * The conversation of a chat, or what is new in it. `fresh`: all of it again, because something may have been
 * missed, also that the chat went back.
 */
export function loadEvents(id: BlockId, fresh = false): Promise<void> {
  const busy = loadingEvents.get(id);
  if (busy) return busy;
  const run = fetchEvents(id, fresh).finally(() => loadingEvents.delete(id));
  loadingEvents.set(id, run);
  return run;
}

async function fetchEvents(id: BlockId, fresh: boolean) {
  const known = appStore.get().events[id];
  // From here on the store keeps what arrives for this chat (`session_event_appended`).
  if (!known) set((s) => ({ ...s, events: { ...s.events, [id]: [] } }));
  const all: SessionEvent[] = [];
  let after = fresh ? undefined : known?.at(-1)?.seq;
  try {
    for (;;) {
      const page = await api.listEvents(id, after);
      all.push(...page);
      if (page.length < EVENTS_PAGE) break;
      after = page[page.length - 1].seq;
    }
  } catch (e) {
    if (!known) set(({ events: { [id]: _, ...events }, ...s }) => ({ ...s, events }));
    throw e;
  }
  const stale = new Set(fresh ? known : []);
  set((s) => ({ ...s, events: { ...s.events, [id]: mergeEvents(s.events[id]?.filter((e) => !stale.has(e)), all) } }));
}

/** `step`: the step the user chose, with what it works from (`lib/steps.ts::stepRequest`). */
export async function sendPrompt(id: BlockId, text: string, attachments: string[], step: { step: StepKind; step_input: StepInput } | null = null) {
  const ev = await guarded(api.prompt(id, text, attachments, step), "Send prompt");
  handleServerEvent({ type: "session_event_appended", event: ev });
  return ev;
}

/** `/clear`: the agent starts over with the next message; the chat keeps what it shows. */
export async function clearChat(id: BlockId) {
  const ev = await guarded(api.clearBlock(id), "Clear");
  handleServerEvent({ type: "session_event_appended", event: ev });
}

/** Send now. The Hub says why a message that could not be steered keeps waiting. */
export async function steerMessage(id: BlockId, event: SessionEventId) {
  const r = await guarded(api.steer(id, event), "Send now");
  if (!r.delivered) notify("info", r.reason ?? "The message waits for the turn to end.");
  return r.delivered;
}

export async function blockAction(id: BlockId, action: BlockAction) {
  const block = await guarded(api.blockAction(id, action), `Action ${action.action}`);
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

/** What to do about a task that needs you. */
export async function taskAction(id: BlockId, action: TaskAction) {
  const block = await guarded(api.taskAction(id, action), "Task");
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

/** The chats that agents started under this one have used up their turns: let them go on. */
export async function continueFamily(id: BlockId) {
  const block = await guarded(api.continueFamily(id), "Continue");
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

/** Harness, effort and access. All apply from the next message on, also while the agent works. */
export async function updateBlock(id: BlockId, change: UpdateBlockRequest, label: string) {
  const block = await guarded(api.updateBlock(id, change), label);
  handleServerEvent({ type: "block_upserted", block });
  return block;
}

/** Pin or unpin a chat (synced on the Hub). Pinning also brings back a settled chat. */
export async function pinChat(id: BlockId, pinned: boolean) {
  if (pinned) unsettleChat(id);
  return updateBlock(id, { pinned }, pinned ? "Pin chat" : "Unpin chat");
}

/** Back to an earlier message of the user: without it (`said: null`) or with another text and attachments. */
export async function rewind(id: BlockId, to: SessionEventId, said: { text: string; attachments: string[]; step?: StepKind | null; step_input?: StepInput | null } | null, restoreFiles = false) {
  const req = said ? { event_id: to, ...said, restore_files: restoreFiles } : { event_id: to, text: null, restore_files: restoreFiles };
  const block = await guarded(api.rewind(id, req), said === null ? "Delete message" : "Edit message");
  handleServerEvent({ type: "block_upserted", block });
  await loadEvents(id, true).catch(() => {});
}

export async function pinMessage(id: BlockId, event: SessionEventId, on: boolean) {
  const pins = await guarded(on ? api.pin(id, event) : api.unpin(id, event), on ? "Pin" : "Unpin").catch(() => null);
  if (pins) handleServerEvent({ type: "pins_changed", block_id: id, pins });
}

// --- nodes ------------------------------------------------------------------------------

export async function loadNodes() {
  const nodes = await api.listNodes();
  set((s) => ({ ...s, nodes }));
  return nodes;
}

export async function loadSandboxBackends() {
  const sandboxBackends = await api.listSandboxBackends();
  set((s) => ({ ...s, sandboxBackends }));
  return sandboxBackends;
}

/** Test helper: reset to a fresh state (keeps the current token). */
export function resetAppStore() {
  set(initialState(getToken()));
}

// --- applications -----------------------------------------------------------------------

/** The end of a run's output, asked for and kept up to date by `app_output` events (`store/reducer.ts`). */
export async function loadAppOutput(run: RunId) {
  const out = await api.appOutput(run);
  set((s) => ({ ...s, appOutputs: { ...s.appOutputs, [run]: out } }));
}

/** The page stopped showing a run's output: nothing keeps it up to date any more. */
export function dropAppOutput(run: RunId) {
  set((s) => {
    const { [run]: _, ...rest } = s.appOutputs;
    return { ...s, appOutputs: rest };
  });
}
