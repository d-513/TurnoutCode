// Tiny hash router (works under the Hub static server and Tauri without rewrites). OWNER: W5.
import { useSyncExternalStore } from "react";

export type Route =
  | { name: "projects" }
  | { name: "project"; projectId: string }
  | { name: "block"; blockId: string; tab: BlockTab }
  | { name: "nodes" }
  | { name: "settings" };

export type BlockTab = "session" | "terminal" | "preview" | "desktop";
const TABS: BlockTab[] = ["session", "terminal", "preview", "desktop"];

export function parseRoute(hash: string): Route {
  const parts = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (parts[0] === "projects" && parts[1]) return { name: "project", projectId: parts[1] };
  if (parts[0] === "blocks" && parts[1]) {
    const tab = TABS.includes(parts[2] as BlockTab) ? (parts[2] as BlockTab) : "session";
    return { name: "block", blockId: parts[1], tab };
  }
  if (parts[0] === "nodes") return { name: "nodes" };
  if (parts[0] === "settings") return { name: "settings" };
  return { name: "projects" };
}

export function href(r: Route): string {
  const e = encodeURIComponent;
  switch (r.name) {
    case "projects":
      return "#/projects";
    case "project":
      return `#/projects/${e(r.projectId)}`;
    case "block":
      return r.tab === "session" ? `#/blocks/${e(r.blockId)}` : `#/blocks/${e(r.blockId)}/${r.tab}`;
    case "nodes":
      return "#/nodes";
    case "settings":
      return "#/settings";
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
