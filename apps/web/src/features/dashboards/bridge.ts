// What a dashboard's page and the app say to each other (docs/Dashboards.md, "Page"): `postMessage` through the frame's
// shell. Everything that arrives is written by whoever wrote the page, so only the frame's own window is listened to and
// every field is checked; the page can ask for a call and for a chat to be opened, nothing else. Pure of React and of the
// Hub (`DashboardFrame.tsx` brings both), tested in `bridge.test.ts`.

import { isDark } from "../../lib/theme";

/** As many calls at once; the Hub runs one dashboard's one after the other anyway. */
const AT_ONCE = 4;
/** More than this waiting is a page that went wrong. */
const WAITING = 100;
/** `MAX_ARGS_BYTES` (crates/protocol/src/dashboards.rs). */
const MAX_ARGS = 256 * 1024;

/** The page's number for a call, given back with its result. */
export type CallId = string | number;
export type FromPage =
  | { type: "ready" }
  | { type: "call"; id: CallId; fn: string; args: unknown[] }
  | { type: "open_chat"; chat: string }
  /** A call that can't be made: the page is told why, or it would wait for ever. */
  | { type: "refused"; id: CallId; why: string };

const isId = (v: unknown): v is CallId => (typeof v === "string" && v.length > 0 && v.length <= 64) || (typeof v === "number" && Number.isSafeInteger(v));

/** Arguments as the Hub gets them: plain JSON (a message can also carry dates, maps, loops). */
function plain(args: unknown): { args: unknown[] } | { why: string } {
  if (!Array.isArray(args)) return { why: "The arguments of a call are a list." };
  try {
    const text = JSON.stringify(args);
    if (new TextEncoder().encode(text).length > MAX_ARGS) return { why: "The arguments of a call are at most 256 KiB." };
    return { args: JSON.parse(text) as unknown[] };
  } catch {
    return { why: "The arguments of a call must be plain JSON." };
  }
}

/** A message from the page, or `null` for anything that isn't one. */
export function readMessage(data: unknown): FromPage | null {
  if (typeof data !== "object" || data === null || Array.isArray(data)) return null;
  const m = data as Record<string, unknown>;
  if (m.turnout !== 1) return null;
  switch (m.type) {
    case "ready":
      return { type: "ready" };
    case "open_chat":
      return typeof m.chat === "string" && /^[\w-]{1,64}$/.test(m.chat) ? { type: "open_chat", chat: m.chat } : null;
    case "call": {
      if (!isId(m.id)) return null;
      if (typeof m.fn !== "string" || !/^[\p{L}_$][\p{L}\p{N}_$]{0,99}$/u.test(m.fn)) return { type: "refused", id: m.id, why: "That is not the name of a function." };
      const args = plain(m.args ?? []);
      return "why" in args ? { type: "refused", id: m.id, why: args.why } : { type: "call", id: m.id, fn: m.fn, args: args.args };
    }
    default:
      return null;
  }
}

export type Theme = { theme: "light" | "dark"; vars: Record<string, string> };
export type Host = {
  /** The frame's window now: the only one that is listened to. */
  window: () => Window | null;
  /** Rejects with an `Error` whose message the page may show. */
  call: (fn: string, args: unknown[]) => Promise<unknown>;
  openChat: (id: string) => void;
  theme: () => Theme;
  offline: () => boolean;
};

export function createBridge(host: Host) {
  /** Which page is in the frame: what an earlier one asked for is never answered to the next. */
  let page = 0;
  let ready = false;
  let running = 0;
  let waiting: { id: CallId; fn: string; args: unknown[] }[] = [];

  // `*`: the frame is sandboxed, so it has no origin to name.
  const post = (message: Record<string, unknown>) => host.window()?.postMessage({ turnout: 1, ...message }, "*");

  const next = () => {
    while (running < AT_ONCE && waiting.length) {
      const { id, fn, args } = waiting.shift()!;
      const of = page;
      running++;
      const answer = (m: Record<string, unknown>) => {
        running--;
        if (of === page) post({ type: "result", id, ...m });
        next();
      };
      host.call(fn, args).then(
        (value) => answer({ value: value ?? null }),
        (e: unknown) => answer({ error: e instanceof Error ? e.message : String(e) }),
      );
    }
  };

  const reset = () => {
    page++;
    ready = false;
    waiting = [];
  };
  const hello = () => post({ type: "init", ...host.theme(), offline: host.offline() });

  return {
    receive(e: Pick<MessageEvent, "source" | "data">) {
      const frame = host.window();
      if (!frame || e.source !== frame) return;
      const m = readMessage(e.data);
      if (!m) return;
      switch (m.type) {
        case "ready":
          reset();
          ready = true;
          hello();
          break;
        case "open_chat":
          host.openChat(m.chat);
          break;
        case "refused":
          post({ type: "result", id: m.id, error: m.why });
          break;
        case "call":
          if (waiting.length >= WAITING) post({ type: "result", id: m.id, error: "Too many calls at once." });
          else {
            waiting.push(m);
            next();
          }
      }
    },
    /** The frame loads another page. */
    reset,
    /** The Hub went away or is back. */
    link: () => void (ready && hello()),
    theme: () => void (ready && post({ type: "theme", ...host.theme() })),
    /** Its data changed. */
    changed: () => void (ready && post({ type: "changed" })),
  };
}

/** The app's colours and fonts under the names pages use. */
const VARS: Record<string, string> = {
  "--bg": "--color-bg",
  "--surface": "--color-surface",
  "--ink": "--color-fg",
  "--muted": "--color-muted",
  "--line": "--color-line",
  "--accent": "--color-accent",
  "--good": "--color-ok",
  "--bad": "--color-err",
  "--warn": "--color-warn",
  "--font": "--font-sans",
  "--mono": "--font-mono",
};

export function readTheme(): Theme {
  const css = getComputedStyle(document.documentElement);
  return {
    theme: isDark() ? "dark" : "light",
    vars: Object.fromEntries(Object.entries(VARS).map(([name, token]) => [name, css.getPropertyValue(token).trim()])),
  };
}
