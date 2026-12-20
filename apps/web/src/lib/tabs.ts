// The tabs the user has open in a project: pure rules for the strip under the top bar (`components/PlaceTabs.tsx`,
// state in `store/tabs.ts`).
//
// A tab is opened by going to a place (a chat, its screen or browser, Code or Terminal of a branch, Application,
// Artifacts, a new chat, a Try) and closed by the user; nothing else adds one. The sidebar is the full list of chats;
// the strip is what you have open. Places are tabs; the Timeline is the project's home and never one.
//
// Preview: a place opened by a single click comes in a *preview* tab (italic), which the next place you open replaces,
// so looking through the sidebar leaves one tab, not twenty. It becomes a kept tab once you do something there (type,
// press a button), double click it or its row, or drag it. Each tab remembers the address it was last at (a file in
// Code, the pane beside a chat), so coming back returns there.
import { href, type Route } from "./router";

export type TabKind = "chat" | "screen" | "browser" | "new-chat" | "code" | "terminal" | "app" | "artifacts" | "trial";

export type Tab = {
  /** Which place: `chat:<id>`, `screen:<id>`, `code:<branch>`, `app`, … One tab per place. */
  key: string;
  kind: TabKind;
  /** The address it was last at. */
  href: string;
  /** The chat of a chat, screen or browser tab. */
  chat?: string;
  /** The branch of a Code or Terminal tab, or the one a new chat or Application was opened on. */
  branch?: string;
  /** Replaced by the next place opened, until kept. */
  preview?: boolean;
};

export type Strip = { tabs: Tab[]; active: string | null };

export const EMPTY_STRIP: Strip = { tabs: [], active: null };

/** The place a route shows, as a tab; `null` for pages that are not places (Timeline, Nodes, Settings, Projects). */
export function placeOf(route: Route, o: { defaultBranch?: string } = {}): Tab | null {
  switch (route.name) {
    case "block": {
      // `attach` is taken out of the address once used: never keep it.
      const at = href({ ...route, attach: undefined });
      if (route.tab === "session") return { key: `chat:${route.blockId}`, kind: "chat", chat: route.blockId, href: at };
      return { key: `${route.tab}:${route.blockId}`, kind: route.tab, chat: route.blockId, href: at };
    }
    case "code": {
      const branch = route.branch ?? o.defaultBranch;
      return branch ? { key: `code:${branch}`, kind: "code", branch, href: href(route) } : null;
    }
    case "terminal": {
      const branch = route.branch ?? o.defaultBranch;
      return branch ? { key: `terminal:${branch}`, kind: "terminal", branch, href: href(route) } : null;
    }
    case "new-chat":
      return { key: `new:${route.branch ?? ""}`, kind: "new-chat", ...(route.branch ? { branch: route.branch } : {}), href: href({ ...route, attach: undefined }) };
    case "app":
      return { key: "app", kind: "app", ...(route.branch ? { branch: route.branch } : {}), href: href(route) };
    case "artifacts":
      return { key: "artifacts", kind: "artifacts", href: href(route) };
    case "trial":
      return { key: `trial:${route.trialId}`, kind: "trial", href: href(route) };
    default:
      return null;
  }
}

/**
 * Going to a place. An open tab of it becomes active (and remembers the new address); otherwise a preview tab is
 * replaced where it stands, else a new one comes right after the active tab. `handOver`: the active tab becomes this
 * place, kept (a new chat that was sent, a screen put beside its chat). `keep`: open it kept, not as a preview.
 */
export function open(s: Strip, place: Tab | null, o: { handOver?: boolean; keep?: boolean } = {}): Strip {
  if (!place) return s.active === null ? s : { ...s, active: null };
  const at = s.tabs.findIndex((t) => t.key === place.key);
  const active = s.tabs.findIndex((t) => t.key === s.active);
  if (o.handOver && active >= 0 && at !== active) {
    if (at >= 0) {
      const tabs = s.tabs.filter((_, i) => i !== active).map((t) => (t.key === place.key ? { ...t, href: place.href, preview: undefined } : t));
      return { tabs, active: place.key };
    }
    return { tabs: s.tabs.map((t, i) => (i === active ? { ...place, preview: undefined } : t)), active: place.key };
  }
  if (at >= 0) {
    const t = s.tabs[at];
    const kept = o.keep ? undefined : t.preview;
    if (t.href === place.href && s.active === place.key && kept === t.preview) return s;
    return { tabs: s.tabs.map((x, i) => (i === at ? { ...x, href: place.href, ...(place.branch ? { branch: place.branch } : {}), preview: kept } : x)), active: place.key };
  }
  const tab: Tab = { ...place, preview: o.keep ? undefined : true };
  const preview = s.tabs.findIndex((t) => t.preview);
  if (preview >= 0) return { tabs: s.tabs.map((t, i) => (i === preview ? tab : t)), active: tab.key };
  const tabs = [...s.tabs];
  tabs.splice(active >= 0 ? active + 1 : tabs.length, 0, tab);
  return { tabs, active: tab.key };
}

/** A preview tab becomes one that stays. */
export function keep(s: Strip, key: string | null = s.active): Strip {
  if (!s.tabs.some((t) => t.key === key && t.preview)) return s;
  return { ...s, tabs: s.tabs.map((t) => (t.key === key ? { ...t, preview: undefined } : t)) };
}

/** Where to go after some tabs closed: `null` = stay (the active tab is still open). */
export type Closed = { strip: Strip; go: string | null; home: boolean };

function closeWhere(s: Strip, gone: (t: Tab, i: number) => boolean): Closed {
  const tabs = s.tabs.filter((t, i) => !gone(t, i));
  if (tabs.length === s.tabs.length) return { strip: s, go: null, home: false };
  if (s.active === null || tabs.some((t) => t.key === s.active)) return { strip: { tabs, active: s.active }, go: null, home: false };
  // The active one closed: its right neighbour among those left, else its left one, else home.
  const i = s.tabs.findIndex((t) => t.key === s.active);
  const next = s.tabs.slice(i + 1).find((t) => tabs.includes(t)) ?? s.tabs.slice(0, i).reverse().find((t) => tabs.includes(t));
  return next ? { strip: { tabs, active: next.key }, go: next.href, home: false } : { strip: { tabs, active: null }, go: null, home: true };
}

export const close = (s: Strip, key: string): Closed => closeWhere(s, (t) => t.key === key);
export const closeOthers = (s: Strip, key: string): Closed => withActive(closeWhere(s, (t) => t.key !== key), s, key);
export const closeToTheRight = (s: Strip, key: string): Closed => {
  const at = s.tabs.findIndex((t) => t.key === key);
  return withActive(closeWhere(s, (_, i) => at >= 0 && i > at), s, key);
};
export const closeAll = (s: Strip): Closed => closeWhere(s, () => true);

/** Closing others: if the active one went, the one kept is where you go (not its neighbour). */
function withActive(c: Closed, s: Strip, key: string): Closed {
  if (!c.go && !c.home) return c;
  const t = s.tabs.find((x) => x.key === key);
  return t ? { strip: { ...c.strip, active: key }, go: t.href, home: false } : c;
}

/** Tab `key` to position `to` (an index into the tabs as they are, before taking it out). Moving a tab keeps it. */
export function move(s: Strip, key: string, to: number): Strip {
  const from = s.tabs.findIndex((t) => t.key === key);
  if (from < 0) return s;
  const dest = Math.max(0, Math.min(s.tabs.length - 1, to > from ? to - 1 : to));
  const tabs = [...s.tabs];
  const [t] = tabs.splice(from, 1);
  tabs.splice(dest, 0, { ...t, preview: undefined });
  if (dest === from && !t.preview) return s;
  return { ...s, tabs };
}

/** The active tab one place to the left (-1) or right (+1). */
export function shift(s: Strip, by: -1 | 1): Strip {
  const at = s.tabs.findIndex((t) => t.key === s.active);
  if (at < 0) return s;
  return move(s, s.active!, by < 0 ? at - 1 : at + 2);
}

/** The tab `by` steps from the active one, wrapping round (the first or last when none is active). */
export function step(s: Strip, by: number): Tab | undefined {
  if (!s.tabs.length) return undefined;
  const at = s.tabs.findIndex((t) => t.key === s.active);
  if (at < 0) return by > 0 ? s.tabs[0] : s.tabs[s.tabs.length - 1];
  return s.tabs[(((at + by) % s.tabs.length) + s.tabs.length) % s.tabs.length];
}

/** Tab `n` (1-based) as Ctrl+1…8 count them; 9 is the last, as in browsers. */
export function nth(s: Strip, n: number): Tab | undefined {
  return n >= 9 ? s.tabs[s.tabs.length - 1] : s.tabs[n - 1];
}

/**
 * Tabs whose place is gone: a deleted chat, a deleted branch's Code and Terminal. Only what the project's data
 * says is gone (`chats`, `branches` known); the active tab stays (a chat just made may not be in the graph yet).
 */
export function prune(s: Strip, o: { chats: ReadonlySet<string>; branches: ReadonlySet<string> }): Strip {
  const tabs = s.tabs.filter((t) => {
    if (t.key === s.active) return true;
    if (t.chat) return o.chats.has(t.chat);
    if (t.kind === "code" || t.kind === "terminal") return !t.branch || o.branches.has(t.branch);
    return true;
  });
  return tabs.length === s.tabs.length ? s : { ...s, tabs };
}

/** Whether the tabs are on more than one branch: only then does each say its branch. */
export function spansBranches(branches: (string | undefined)[]): boolean {
  return new Set(branches.filter(Boolean)).size > 1;
}

// --- keys ---------------------------------------------------------------------------------------------

export type TabKey = { close: true } | { step: -1 | 1 } | { shift: -1 | 1 } | { nth: number };

type Keyish = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">;

/**
 * The strip's shortcuts. In the desktop app, an editor's: Ctrl+W (Cmd+W), Ctrl+Tab / Ctrl+Shift+Tab,
 * Ctrl+PgDn / PgUp, Ctrl+Shift+PgDn / PgUp to move the tab, Ctrl+1…9 (Cmd on a Mac). In a browser those close and
 * switch the browser's own tabs, so there it is Alt: Alt+W, Alt+PgDn / PgUp, Alt+Shift+PgDn / PgUp. `terminal`: the
 * key was pressed in a terminal, whose shell owns Ctrl+W (delete a word); Ctrl+Shift+W closes there.
 */
export function tabKey(e: Keyish, o: { app: boolean; mac: boolean; terminal?: boolean }): TabKey | null {
  const page = e.key === "PageDown" ? 1 : e.key === "PageUp" ? -1 : 0;
  if (o.app) {
    const mod = o.mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
    if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === "Tab") return { step: e.shiftKey ? -1 : 1 };
    if (!mod || e.altKey) return null;
    if (e.code === "KeyW") return o.terminal && !e.shiftKey ? null : { close: true };
    if (page) return e.shiftKey ? { shift: page } : { step: page };
    const d = /^Digit([1-9])$/.exec(e.code);
    if (d && !e.shiftKey) return { nth: Number(d[1]) };
    return null;
  }
  if (!e.altKey || e.ctrlKey || e.metaKey) return null;
  if (e.code === "KeyW" && !e.shiftKey) return { close: true };
  if (page) return e.shiftKey ? { shift: page } : { step: page };
  return null;
}

// --- storage ------------------------------------------------------------------------------------------

const KINDS: TabKind[] = ["chat", "screen", "browser", "new-chat", "code", "terminal", "app", "artifacts", "trial"];

/** Read back what `JSON.stringify(strip)` wrote, dropping anything that isn't a tab. */
export function parseStrip(raw: string | null): Strip {
  try {
    const v: unknown = raw ? JSON.parse(raw) : null;
    if (!v || typeof v !== "object") return EMPTY_STRIP;
    const o = v as { tabs?: unknown; active?: unknown };
    const tabs = (Array.isArray(o.tabs) ? o.tabs : []).filter(
      (t): t is Tab => !!t && typeof t === "object" && typeof t.key === "string" && typeof t.href === "string" && KINDS.includes(t.kind),
    );
    const seen = new Set<string>();
    const unique = tabs.filter((t) => !seen.has(t.key) && seen.add(t.key));
    const active = typeof o.active === "string" && unique.some((t) => t.key === o.active) ? o.active : null;
    return { tabs: unique, active };
  } catch {
    return EMPTY_STRIP;
  }
}
