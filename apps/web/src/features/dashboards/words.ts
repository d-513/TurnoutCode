// How a dashboard reads, pure: its modes in words, what asking for more means, what it runs on, what to ask an agent.
import type { Dashboard, DashboardEvent, DashboardMode } from "../../bindings";

/** What its backend may do, least first; each one includes those before it. */
export const MODES: { value: DashboardMode; label: string; hint: string }[] = [
  { value: "own_data", label: "Own data only", hint: "Reads and writes what it stored, nothing else." },
  { value: "read_project", label: "Read project", hint: "Also sees chats, branches and checks, but no messages, files or credentials." },
  { value: "start_chats", label: "Start chats", hint: "Also starts chats and writes to them, with Auto access at most." },
  { value: "everything", label: "Everything", hint: "Also talks to the internet, so what it sees can leave the Hub." },
];

export const modeLabel = (m: DashboardMode) => MODES.find((x) => x.value === m)!.label;

/** Whether going from one mode to another is asked about first: it may do more, and what it may do then matters. */
export function asksFirst(from: DashboardMode, to: DashboardMode): boolean {
  const at = (m: DashboardMode) => MODES.findIndex((x) => x.value === m);
  return at(to) > at(from) && at(to) > at("read_project");
}

export const titleOf = (d: Pick<Dashboard, "title" | "name">) => d.title.trim() || d.name;

/** Its folder in the project's artifacts. */
export const folderOf = (name: string, file?: string) => `dashboards/${name}${file ? `/${file}` : ""}`;

const EVENT: Record<DashboardEvent, string> = {
  chat_finished: "a chat finishes",
  chat_needs_you: "a chat needs you",
  check_finished: "a check finishes",
  branch_merged: "a branch is merged",
};

/** "a, b and c" */
function list(parts: string[], last = "and"): string {
  return parts.length < 2 ? parts.join("") : `${parts.slice(0, -1).join(", ")} ${last} ${parts.at(-1)}`;
}

/** When its backend runs: "Runs when the page or a chat calls it, every 5m, and when a chat finishes." */
export function runsWords(d: Pick<Dashboard, "events" | "timers">): string {
  const every = [...new Set(Object.values(d.timers))].map((t) => `every ${t}`);
  const when = d.events.length ? [`when ${list(d.events.map((e) => EVENT[e]), "or")}`] : [];
  return `Runs ${list(["when the page or a chat calls it", ...every, ...when])}.`;
}

/** The one to show: the one asked for (`null`: it is gone), else the last one shown, else the one changed last. */
export function shownDashboard(all: Dashboard[], asked: string | undefined, last: string | undefined): Dashboard | null {
  if (asked) return all.find((d) => d.name === asked) ?? null;
  return all.find((d) => d.name === last) ?? all.reduce<Dashboard | null>((a, d) => (!a || d.updated_at > a.updated_at ? d : a), null);
}

// What a new chat starts with; the user edits it before sending.

export const NEW_PROMPT =
  "Make a dashboard for this project in the artifacts, under dashboards/<name>/. Read Turnout's guide to dashboards first.\n\n" +
  "It should show every branch that is being worked on, what its chats are doing and whether its check passes.";

export const changePrompt = (d: Dashboard) => `Change the dashboard "${titleOf(d)}" (artifacts, ${folderOf(d.name)}/). Read Turnout's guide to dashboards first.\n\nIt should `;

export const fixPrompt = (d: Dashboard, what: string) =>
  `The dashboard "${titleOf(d)}" (artifacts, ${folderOf(d.name)}/) doesn't work. Read Turnout's guide to dashboards, then fix it:\n\n${what.trim()}`;
