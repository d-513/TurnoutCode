// Tiny hash router (works under the Hub static server and Tauri without rewrites). OWNER: W5.
import { useSyncExternalStore } from "react";
import { STEPS, type UserStep } from "./steps";
import { replaceHash } from "./history";

export type Route =
  | { name: "projects" }
  | { name: "project"; projectId: string; branch?: string }
  /** `attach`: artifacts to put into the new chat's message, taken out of the address once they are there. */
  | { name: "new-chat"; projectId: string; branch?: string; attach?: string[]; step?: UserStep }
  | ({ name: "code"; projectId: string } & CodeLocation)
  /** `path`: a file or folder of the project's artifacts. */
  | { name: "artifacts"; projectId: string; path?: string }
  /** `dashboard`: the folder's name of the one to show (`?name=`), else the last one shown. */
  | { name: "dashboards"; projectId: string; dashboard?: string }
  /** Per-project settings: general (name, origin, folder, default capabilities, delete) and Code Graph. */
  | { name: "project-settings"; projectId: string; tab?: ProjectSettingsTab; branch?: string }
  /** The project's applications: commands of `.turnout.toml` running on its branches; `branch` = the one in view. */
  | { name: "app"; projectId: string; branch?: string }
  /** A shell in a branch's folder, on `node` (else the node that holds the branch). */
  | { name: "terminal"; projectId: string; branch?: string; node?: string }
  /** `tab`: the chat, or its screen or browser at full size. `side`: what stands beside the conversation (the
   * chat's screen or browser; the branch's Terminal and App are places only).
   * `artifact`: a file shown beside the chat. `attach`: as for a new chat. */
  | { name: "block"; blockId: string; tab: BlockTab; side?: SidePane; artifact?: string; attach?: string[] }
  | { name: "nodes" }
  | { name: "usage" }
  /** External MCP client OAuth 2.1 consent screen (`#/oauth/authorize?...`). */
  | { name: "oauth-authorize"; params: Record<string, string> }
  /** `agent` and `compare` belong to the Agents tab: `#/settings/agents/codex/compare`. `at` scrolls to a setting (`data-setting`). */
  | { name: "settings"; tab?: SettingsTab; agent?: string; compare?: boolean; at?: string };

/** Code browser position, kept in the URL so it can be linked and Back works. */
export type CodeLocation = {
  branch?: string;
  /** `changes`: what isn't committed, all of it or `path`'s. */
  view?: "files" | "changes";
  version?: "local" | "origin";
  path?: string;
  /** A commit, shown with all it changed. */
  commit?: string;
};

export type SettingsTab = "agents" | "credentials" | "voice" | "local" | "hub" | "account" | "users";
const SETTINGS_TABS: SettingsTab[] = ["agents", "credentials", "voice", "local", "hub", "account", "users"];

export type ProjectSettingsTab = "general" | "codegraph";
const PROJECT_SETTINGS_TABS: ProjectSettingsTab[] = ["general", "codegraph"];

/** The chat, or its screen or browser at full size (reached from the side pane's "full size"). */
export type BlockTab = "session" | "screen" | "browser";
const BLOCK_TABS: BlockTab[] = ["screen", "browser"];
/** What can stand beside the conversation, one at a time. */
export type SidePane = "screen" | "browser";
export const SIDE_PANES: SidePane[] = ["screen", "browser"];

/** `#/projects/:id/code?branch=feat/x&view=changes`; defaults are left out. */
function codeQuery({ branch, view, version, path, commit }: CodeLocation): string {
  const q = new URLSearchParams();
  if (branch) q.set("branch", branch);
  if (view && view !== "files") q.set("view", view);
  if (version && version !== "local") q.set("version", version);
  if (path) q.set("path", path);
  if (commit) q.set("commit", commit);
  const s = q.toString();
  return s ? `?${s}` : "";
}

export function parseRoute(full: string): Route {
  const [hash, search = ""] = full.split("?", 2);
  const parts = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (parts[0] === "projects" && parts[1] && parts[2] === "new") {
    const q = new URLSearchParams(search);
    const branch = q.get("branch");
    const step = STEPS.find((s) => s.kind !== "fix" && s.kind === q.get("step"))?.kind;
    return { name: "new-chat", projectId: parts[1], ...(branch ? { branch } : {}), ...attachments(q), ...(step ? { step } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "code") {
    const q = new URLSearchParams(search);
    const view = q.get("view");
    return {
      name: "code",
      projectId: parts[1],
      branch: q.get("branch") ?? undefined,
      view: view === "changes" ? view : "files",
      version: q.get("version") === "origin" ? "origin" : "local",
      path: q.get("path") ?? undefined,
      commit: q.get("commit") ?? undefined,
    };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "app") {
    const branch = new URLSearchParams(search).get("branch");
    return { name: "app", projectId: parts[1], ...(branch ? { branch } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "terminal") {
    const q = new URLSearchParams(search);
    const branch = q.get("branch");
    const node = q.get("node");
    return { name: "terminal", projectId: parts[1], ...(branch ? { branch } : {}), ...(node ? { node } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "artifacts") {
    const path = new URLSearchParams(search).get("path");
    return { name: "artifacts", projectId: parts[1], ...(path ? { path } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "dashboards") {
    const dashboard = new URLSearchParams(search).get("name");
    return { name: "dashboards", projectId: parts[1], ...(dashboard ? { dashboard } : {}) };
  }
  if (parts[0] === "projects" && parts[1] && parts[2] === "settings") {
    const tab = PROJECT_SETTINGS_TABS.find((t) => t === parts[3]);
    const branch = new URLSearchParams(search).get("branch");
    return { name: "project-settings", projectId: parts[1], ...(tab ? { tab } : {}), ...(branch ? { branch } : {}) };
  }
  if (parts[0] === "projects" && parts[1]) {
    const branch = new URLSearchParams(search).get("branch");
    return { name: "project", projectId: parts[1], ...(branch ? { branch } : {}) };
  }
  if (parts[0] === "blocks" && parts[1]) {
    const q = new URLSearchParams(search);
    const artifact = q.get("artifact");
    const side = SIDE_PANES.find((t) => t === q.get("side"));
    return { name: "block", blockId: parts[1], tab: BLOCK_TABS.find((t) => t === parts[2]) ?? "session", ...(side ? { side } : {}), ...(artifact ? { artifact } : {}), ...attachments(q) };
  }
  if (parts[0] === "nodes") return { name: "nodes" };
  if (parts[0] === "usage") return { name: "usage" };
  if (parts[0] === "oauth" && parts[1] === "authorize") {
    const q = new URLSearchParams(search);
    const params: Record<string, string> = {};
    q.forEach((v, k) => {
      params[k] = v;
    });
    return { name: "oauth-authorize", params };
  }
  if (parts[0] === "settings") {
    const tab = SETTINGS_TABS.find((t) => t === parts[1]);
    const at = new URLSearchParams(search).get("at") || undefined;
    if (tab === "agents" && parts[2])
      return { name: "settings", tab, agent: parts[2], ...(parts[3] === "compare" && { compare: true }), ...(at ? { at } : {}) };
    return tab ? { name: "settings", tab, ...(at ? { at } : {}) } : { name: "settings", ...(at ? { at } : {}) };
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
      return `#/projects/${e(r.projectId)}/new${search([["branch", r.branch], ...(r.attach ?? []).map((a) => ["attach", a] as const), ["step", r.step]])}`;
    case "code":
      return `#/projects/${e(r.projectId)}/code${codeQuery(r)}`;
    case "artifacts":
      return `#/projects/${e(r.projectId)}/artifacts${r.path ? `?path=${e(r.path).replace(/%2F/g, "/")}` : ""}`;
    case "dashboards":
      return `#/projects/${e(r.projectId)}/dashboards${search([["name", r.dashboard]])}`;
    case "project-settings":
      return `#/projects/${e(r.projectId)}/settings${r.tab && r.tab !== "general" ? `/${r.tab}` : ""}${search([["branch", r.branch]])}`;
    case "app":
      return `#/projects/${e(r.projectId)}/app${search([["branch", r.branch]])}`;
    case "terminal":
      return `#/projects/${e(r.projectId)}/terminal${search([["branch", r.branch], ["node", r.node]])}`;
    case "block":
      return `#/blocks/${e(r.blockId)}${r.tab === "session" ? "" : `/${r.tab}`}${search([["side", r.tab === "session" ? r.side : undefined], ["artifact", r.artifact], ...(r.attach ?? []).map((a) => ["attach", a] as const)])}`;
    case "nodes":
      return "#/nodes";
    case "usage":
      return "#/usage";
    case "oauth-authorize": {
      const q = new URLSearchParams(r.params).toString();
      return q ? `#/oauth/authorize?${q}` : "#/oauth/authorize";
    }
    case "settings": {
      const q = search([["at", r.at]]);
      if (r.tab === "agents" && r.agent) return `#/settings/agents/${e(r.agent)}${r.compare ? "/compare" : ""}${q}`;
      return (r.tab ? `#/settings/${r.tab}` : "#/settings") + q;
    }
  }
}

export const settingsPath = () => "#/settings";

function attachments(q: URLSearchParams): { attach?: string[] } {
  const attach = q.getAll("attach").filter(Boolean);
  return attach.length ? { attach } : {};
}

function search(pairs: (readonly [string, string | undefined])[]): string {
  const q = new URLSearchParams();
  for (const [k, v] of pairs) if (v) q.append(k, v);
  const s = q.toString();
  return s ? `?${s}` : "";
}

export function navigate(r: Route) {
  location.hash = href(r);
}

/** The same page at another address, without a step in the history (Back skips it). */
export function replaceRoute(r: Route) {
  replaceHash(href(r));
}

function subscribe(cb: () => void) {
  window.addEventListener("hashchange", cb);
  return () => window.removeEventListener("hashchange", cb);
}

export function useRoute(): Route {
  const hash = useSyncExternalStore(subscribe, () => location.hash);
  return parseRoute(hash);
}
