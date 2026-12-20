// Places you can open on a branch, for the phone's sheet (`components/PlaceTabs.tsx::PlaceMenu`) below the tabs that
// are open. The hierarchy is project › branch › place: a chat's own places (its screen and browser, while the agent has
// them) and the branch's (a new chat, Code, Terminal, Application). What is open is `lib/tabs.ts`.
import { href, type Route } from "./router";

export type PlaceKind = "screen" | "browser" | "new-chat" | "code" | "terminal" | "app";

export type Place = {
  kind: PlaceKind;
  key: string;
  label: string;
  href: string;
  current: boolean;
  /** What it shows now ("Screen: Notes and 2 more"). */
  hint?: string;
};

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

/** The open chat's screen and browser (when it has them), then a new chat, Code, Terminal and Application of the branch. */
export function branchPlaces(o: {
  projectId: string;
  branch: string;
  route: Route;
  /** The open chat's screen / browser, in words, when it has one. */
  screen?: string;
  browser?: string;
}): Place[] {
  const { projectId, branch, route } = o;
  const chat = route.name === "block" ? route : undefined;
  const out: Place[] = [];
  if (chat && o.screen) out.push({ kind: "screen", key: "screen", label: "Screen", hint: o.screen, href: href({ name: "block", blockId: chat.blockId, tab: "screen" }), current: chat.tab === "screen" });
  if (chat && o.browser) out.push({ kind: "browser", key: "browser", label: "Browser", hint: `Browser: ${o.browser}`, href: href({ name: "block", blockId: chat.blockId, tab: "browser" }), current: chat.tab === "browser" });
  out.push(
    { kind: "new-chat", key: "new", label: "New chat", href: href({ name: "new-chat", projectId, branch }), current: route.name === "new-chat" },
    { kind: "code", key: "code", label: "Code", href: href({ name: "code", projectId, branch }), current: route.name === "code" },
    { kind: "terminal", key: "terminal", label: "Terminal", href: href({ name: "terminal", projectId, branch }), current: route.name === "terminal" },
    { kind: "app", key: "app", label: "Application", href: href({ name: "app", projectId, branch }), current: route.name === "app" },
  );
  return out;
}
