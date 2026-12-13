// Tiny hash router (works under the Hub static server and Tauri without rewrites). OWNER: W5.
import { useSyncExternalStore } from "react";

export type Route =
  | { name: "projects" }
  | { name: "project"; projectId: string; branch?: string }
  | { name: "new-chat"; projectId: string; branch?: string }
  | ({ name: "code"; projectId: string } & CodeLocation)
  | { name: "block"; blockId: string; tab: BlockTab }
  | { name: "nodes" }
  /** `agent` and `compare` belong to the Agents tab: `#/settings/agents/codex/compare`. */
  | { name: "settings"; tab?: SettingsTab; agent?: string; compare?: boolean };

/** Code browser position, kept in the URL so it can be linked and Back works. */
export type CodeLocation = {
  branch?: string;
  view?: "files" | "commits" | "changes";
  version?: "local" | "origin";
  /** A commit: its diff in `commits`, its files in `files`. */
  commit?: string;
  path?: string;
};

export type SettingsTab = "agents" | "hub" | "local";
const SETTINGS_TABS: SettingsTab[] = ["agents", "hub", "local"];

export type BlockTab = "session" | "terminal" | "preview" | "desktop";
const TABS: BlockTab[] = ["session", "terminal", "preview", "desktop"];

/** `#/projects/:id/code?branch=feat/x&view=commits`; defaults are left out. */
function codeQuery({ branch, view, version, commit, path }: CodeLocation): string {
  const q = new URLSearchParams();
  if (branch) q.set("branch", branch);
  if (view && view !== "files") q.set("view", view);
  if (version && version !== "local") q.set("version", version);
  if (commit) q.set("commit", commit);
  if (path) q.set("path", path);
  const s = q.toString();
  return s ? `?${s}` : "";
}

export function parseRoute(full: string): Route {
  const [hash, search = ""] = full.split("?", 2);
  const parts = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (parts[0] === "projects" && parts[1] && parts[2] === "new") {
    const branch = new URLSearchParams(search).get("branch");
    return { name: "new-chat", projectId: parts[1], ...(branch ? { branch } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "code") {
    const q = new URLSearchParams(search);
    const view = q.get("view");
    return {
      name: "code",
      projectId: parts[1],
      branch: q.get("branch") ?? undefined,
      view: view === "commits" || view === "changes" ? view : "files",
      version: q.get("version") === "origin" ? "origin" : "local",
      commit: q.get("commit") ?? undefined,
      path: q.get("path") ?? undefined,
    };
  }
  if (parts[0] === "projects" && parts[1]) {
    const branch = new URLSearchParams(search).get("branch");
    return { name: "project", projectId: parts[1], ...(branch ? { branch } : {}) };
  }
  if (parts[0] === "blocks" && parts[1]) {
    const tab = TABS.includes(parts[2] as BlockTab) ? (parts[2] as BlockTab) : "session";
    return { name: "block", blockId: parts[1], tab };
  }
  if (parts[0] === "nodes") return { name: "nodes" };
  if (parts[0] === "settings") {
    const tab = SETTINGS_TABS.find((t) => t === parts[1]);
    if (tab === "agents" && parts[2]) return { name: "settings", tab, agent: parts[2], ...(parts[3] === "compare" && { compare: true }) };
    return tab ? { name: "settings", tab } : { name: "settings" };
  }
  return { name: "projects" };
}

export function href(r: Route): string {
  const e = encodeURIComponent;
  switch (r.name) {
    case "projects":
      return "#/projects";
    case "project":
      return `#/projects/${e(r.projectId)}${r.branch ? `?branch=${e(r.branch)}` : ""}`;
    case "new-chat":
      return `#/projects/${e(r.projectId)}/new${r.branch ? `?branch=${e(r.branch)}` : ""}`;
    case "code":
      return `#/projects/${e(r.projectId)}/code${codeQuery(r)}`;
    case "block":
      return r.tab === "session" ? `#/blocks/${e(r.blockId)}` : `#/blocks/${e(r.blockId)}/${r.tab}`;
    case "nodes":
      return "#/nodes";
    case "settings":
      if (r.tab === "agents" && r.agent) return `#/settings/agents/${e(r.agent)}${r.compare ? "/compare" : ""}`;
      return r.tab ? `#/settings/${r.tab}` : "#/settings";
  }
}

export const settingsPath = () => "#/settings";

export function navigate(r: Route) {
  location.hash = href(r);
}

function subscribe(cb: () => void) {
  window.addEventListener("hashchange", cb);
  return () => window.removeEventListener("hashchange", cb);
}

export function useRoute(): Route {
  const hash = useSyncExternalStore(subscribe, () => location.hash);
  return parseRoute(hash);
}
