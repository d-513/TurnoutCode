// Where you are, as project › branch › place, and where a branch takes you back to.
//
// A branch has four fixed places, the same on every branch and never closed: Chat, Code, Terminal, App. The project
// has three: Timeline (its home), Artifacts, Dashboards. Screen and Browser are not places: they stand beside a chat
// (`?side=`), with a full view of their own. Each branch remembers its last place, its last chat and Code's open
// file, so going to a branch (sidebar, breadcrumb, palette) returns you where you were (`store/remembered.ts` keeps
// it per project in localStorage); the project remembers the dashboard last shown. Pure and tested (`places.test.ts`).
import { href, type Route } from "./router";

export type BranchPlace = "chat" | "code" | "terminal" | "app";
export type ProjectPlace = "timeline" | "artifacts" | "dashboards" | "codegraph";
export type Place = BranchPlace | ProjectPlace;

export const BRANCH_PLACES: { place: BranchPlace; label: string }[] = [
  { place: "chat", label: "Chat" },
  { place: "code", label: "Code" },
  { place: "terminal", label: "Terminal" },
  { place: "app", label: "App" },
];

export const PROJECT_PLACES: { place: ProjectPlace; label: string }[] = [
  { place: "timeline", label: "Timeline" },
  { place: "artifacts", label: "Artifacts" },
  { place: "dashboards", label: "Dashboards" },
  { place: "codegraph", label: "Code Graph" },
];

export const placeLabel = (p: Place): string => [...BRANCH_PLACES, ...PROJECT_PLACES].find((x) => x.place === p)!.label;

/** What a branch remembers: the place you were last in, the chat you last had open, Code's open file. */
export type BranchMemory = { place?: BranchPlace; chat?: string; path?: string };
/** A project's memory: per branch, the branch you were last on, and the dashboard last shown. */
export type ProjectMemory = { branch?: string; dashboard?: string; branches: Record<string, BranchMemory> };
export const EMPTY_MEMORY: ProjectMemory = { branches: {} };

/** The place a route's page is, if it is one. A new chat counts as the branch's Chat when it names a branch. */
export function placeOfRoute(route: Route): Place | null {
  switch (route.name) {
    case "block":
      return "chat";
    case "new-chat":
      return route.branch ? "chat" : null;
    case "code":
      return "code";
    case "terminal":
      return "terminal";
    case "app":
      return "app";
    case "project":
      return "timeline";
    case "artifacts":
      return "artifacts";
    case "dashboards":
      return "dashboards";
    case "codegraph":
      return "codegraph";
    default:
      return null;
  }
}

export const isBranchPlace = (p: Place | null): p is BranchPlace => p === "chat" || p === "code" || p === "terminal" || p === "app";

/** The branch a route's page is about, if it is about one. */
export function branchOfRoute(route: Route, o: { chatBranch?: string; defaultBranch?: string }): string | undefined {
  switch (route.name) {
    case "block":
      return o.chatBranch;
    case "code":
    case "terminal":
    case "app":
      return route.branch ?? o.defaultBranch;
    case "new-chat":
      return route.branch;
    default:
      return undefined;
  }
}

/** Memory after being at `route` on `branch` (unchanged, the same object, when there is nothing new). */
export function remember(mem: ProjectMemory, route: Route, branch: string | undefined): ProjectMemory {
  if (route.name === "dashboards") return !route.dashboard || route.dashboard === mem.dashboard ? mem : { ...mem, dashboard: route.dashboard };
  const place = placeOfRoute(route);
  if (!branch || !isBranchPlace(place)) return mem;
  const was = mem.branches[branch] ?? {};
  const next: BranchMemory = { ...was, place };
  if (route.name === "block") next.chat = route.blockId;
  if (route.name === "code" && route.path && !route.commit) next.path = route.path;
  if (mem.branch === branch && was.place === next.place && was.chat === next.chat && was.path === next.path) return mem;
  return { ...mem, branch, branches: { ...mem.branches, [branch]: next } };
}

/** A chat as `placeHref` needs it. */
export type ChatRef = { id: string; branch: string; settled?: boolean; /** Started by another chat. */ child?: boolean; at: number };

/** The chat a branch's Chat place opens: the one you last had, else its newest chat you haven't settled, else its newest. */
export function chatOf(branch: string, mem: BranchMemory | undefined, chats: readonly ChatRef[]): string | undefined {
  const here = chats.filter((c) => c.branch === branch);
  if (mem?.chat && here.some((c) => c.id === mem.chat)) return mem.chat;
  const newest = (list: ChatRef[]) => list.reduce<ChatRef | undefined>((a, c) => (!a || c.at > a.at ? c : a), undefined)?.id;
  return newest(here.filter((c) => !c.settled && !c.child)) ?? newest(here.filter((c) => !c.child)) ?? newest(here);
}

/** The address of a place of a branch, where you were in it: its last chat (a new chat if it has none), Code's file. */
export function placeHref(projectId: string, branch: string, place: BranchPlace, mem: ProjectMemory, chats: readonly ChatRef[]): string {
  const m = mem.branches[branch];
  switch (place) {
    case "chat": {
      const chat = chatOf(branch, m, chats);
      return chat ? href({ name: "block", blockId: chat, tab: "session" }) : href({ name: "new-chat", projectId, branch });
    }
    case "code":
      return href({ name: "code", projectId, branch, ...(m?.path ? { path: m.path } : {}) });
    case "terminal":
      return href({ name: "terminal", projectId, branch });
    case "app":
      return href({ name: "app", projectId, branch });
  }
}

/** Going to a branch: where you last were on it, else its Chat. */
export function enterBranch(projectId: string, branch: string, mem: ProjectMemory, chats: readonly ChatRef[]): string {
  return placeHref(projectId, branch, mem.branches[branch]?.place ?? "chat", mem, chats);
}

export function projectPlaceHref(projectId: string, place: ProjectPlace): string {
  return href({ name: place === "timeline" ? "project" : place, projectId });
}

/** Cmd/Ctrl+1…4: the place of that number, in the order of the switch. */
export function placeKey(e: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">, mac: boolean): number | null {
  if (e.altKey || e.shiftKey || (mac ? !e.metaKey || e.ctrlKey : !e.ctrlKey || e.metaKey)) return null;
  const n = Number(e.key);
  return Number.isInteger(n) && n >= 1 && n <= 4 ? n - 1 : null;
}

/** Keep only what is still there: branches that exist, chats that exist (a stale chat is forgotten, not the branch). */
export function prune(mem: ProjectMemory, o: { branches: ReadonlySet<string>; chats: ReadonlySet<string> }): ProjectMemory {
  let changed = false;
  const branches: Record<string, BranchMemory> = {};
  for (const [b, m] of Object.entries(mem.branches)) {
    if (!o.branches.has(b)) {
      changed = true;
      continue;
    }
    if (m.chat && !o.chats.has(m.chat)) {
      changed = true;
      const rest = { ...m };
      delete rest.chat;
      branches[b] = rest;
    } else branches[b] = m;
  }
  const branch = mem.branch && o.branches.has(mem.branch) ? mem.branch : undefined;
  if (branch !== mem.branch) changed = true;
  const { dashboard } = mem;
  return changed ? { ...(branch ? { branch } : {}), ...(dashboard ? { dashboard } : {}), branches } : mem;
}

export function parseMemory(raw: string | null): ProjectMemory {
  try {
    const v = raw ? (JSON.parse(raw) as unknown) : null;
    if (!v || typeof v !== "object" || typeof (v as ProjectMemory).branches !== "object") return EMPTY_MEMORY;
    return v as ProjectMemory;
  } catch {
    return EMPTY_MEMORY;
  }
}

/** Switching branch keeps the place you are on: Code on main → Code on feat/x (its file), a chat → that branch's chat. */
export function switchBranch(route: Route, projectId: string, branch: string, mem: ProjectMemory, chats: readonly ChatRef[]): string {
  if (route.name === "new-chat") return href({ name: "new-chat", projectId, branch });
  // Code keeps its view (files or changes, local or origin) and opens the file you had on that branch.
  if (route.name === "code") {
    const path = route.view === "changes" ? undefined : mem.branches[branch]?.path;
    return href({ name: "code", projectId, branch, view: route.view, version: route.version, ...(path ? { path } : {}) });
  }
  const place = placeOfRoute(route);
  return isBranchPlace(place) ? placeHref(projectId, branch, place, mem, chats) : enterBranch(projectId, branch, mem, chats);
}
