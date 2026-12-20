// The places of a branch, for the tab strip under the top bar and the phone's place sheet (`components/PlaceTabs.tsx`).
//
// The hierarchy is project › branch › place. A branch's places are its chats (each with its own screen and browser,
// when the agent has one) and what belongs to the branch itself: Code, Terminal, Application. The tabs are derived
// from that, never opened or closed by hand: the same branch always shows the same tabs in the same order, chats
// oldest first, so a tab stays where it was.
import type { Block } from "../bindings";
import { href, type Route } from "./router";

export type PlaceKind = "chat" | "screen" | "browser" | "new-chat" | "code" | "terminal" | "app";

export type Place = {
  kind: PlaceKind;
  /** Stable for React and tests. */
  key: string;
  label: string;
  href: string;
  current: boolean;
  /** The chat a chat's place belongs to. */
  block?: Block;
  /** What it shows now, for its tooltip ("Screen: Notes and 2 more"). */
  hint?: string;
};

/** The branch a route's page is about, if it is about one (the strip shows only then). */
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

/** Chats that get a tab: the branch's own (not subagents, not settled), oldest first, and always the one that is open. */
export function tabChats(chats: Block[], branch: string, o: { open?: string; settled: ReadonlySet<string> }): Block[] {
  return chats
    .filter((b) => b.branch === branch && (b.id === o.open || (!b.started_by && !o.settled.has(b.id))))
    .sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
}

export type Places = {
  /** One group per chat: the chat, then its screen and browser (only for the open chat, which is the one we know of). */
  chats: Place[][];
  /** The new chat being written on this branch, if that is where we are. */
  draft: Place | null;
  /** Where a new chat on this branch is started. */
  newChat: string;
  branch: Place[];
};

export function branchPlaces(o: {
  projectId: string;
  branch: string;
  route: Route;
  chats: Block[];
  /** The open chat's screen / browser, in words, when it has one. */
  screen?: string;
  browser?: string;
}): Places {
  const { projectId, branch, route } = o;
  const openId = route.name === "block" ? route.blockId : undefined;
  const tab = route.name === "block" ? route.tab : undefined;
  const chats = o.chats.map((b) => {
    const group: Place[] = [{ kind: "chat", key: b.id, label: b.title || "Untitled chat", href: href({ name: "block", blockId: b.id, tab: "session" }), current: b.id === openId && tab === "session", block: b }];
    if (b.id === openId && o.screen) group.push({ kind: "screen", key: `${b.id}/screen`, label: "Screen", hint: o.screen, href: href({ name: "block", blockId: b.id, tab: "screen" }), current: tab === "screen", block: b });
    if (b.id === openId && o.browser) group.push({ kind: "browser", key: `${b.id}/browser`, label: "Browser", hint: `Browser: ${o.browser}`, href: href({ name: "block", blockId: b.id, tab: "browser" }), current: tab === "browser", block: b });
    return group;
  });
  const newChat = href({ name: "new-chat", projectId, branch });
  return {
    chats,
    draft: route.name === "new-chat" ? { kind: "new-chat", key: "new", label: "New chat", href: newChat, current: true } : null,
    newChat,
    branch: [
      { kind: "code", key: "code", label: "Code", href: href({ name: "code", projectId, branch }), current: route.name === "code" },
      { kind: "terminal", key: "terminal", label: "Terminal", href: href({ name: "terminal", projectId, branch }), current: route.name === "terminal" },
      { kind: "app", key: "app", label: "Application", href: href({ name: "app", projectId, branch }), current: route.name === "app" },
    ],
  };
}

/** The place we are at, for the phone's title button. */
export function currentPlace(p: Places): Place | undefined {
  return p.draft ?? [...p.chats.flat(), ...p.branch].find((x) => x.current);
}
