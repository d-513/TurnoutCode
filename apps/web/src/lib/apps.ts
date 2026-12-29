// The Application page's logic (`crates/protocol/src/apps.rs`): output kept as the Hub keeps it, how a run is
// said in words, which commands and runs a branch shows, where its page opens, which nodes can take it. Pure.
import type { AppCommand, AppOutput, AppRun, BranchApps, DesktopState, Node, NodeId, OpenPort, RunState } from "../bindings";
import { elapsed, relativeTime } from "./format";

/** The most output kept per run, in UTF-16 units: as the Hub (`OUTPUT_CAP`). */
export const OUTPUT_CAP = 128 * 1024;

/**
 * Add what a run wrote from `offset` to what is kept. `null`: a gap, something in between was missed (the page
 * asks the Hub for the end again). Text already there is skipped; the start is cut at a line when it grows past the cap.
 */
export function mergeOutput(cur: AppOutput, offset: number, text: string): AppOutput | null {
  const end = cur.start + cur.text.length;
  if (offset > end) return null;
  const skip = end - offset;
  if (skip >= text.length) return cur;
  let next = { start: cur.start, text: cur.text + text.slice(skip) };
  if (next.text.length > OUTPUT_CAP) {
    const over = next.text.length - OUTPUT_CAP;
    const nl = next.text.indexOf("\n", over - 1);
    const cut = nl < 0 ? over : nl + 1;
    next = { start: next.start + cut, text: next.text.slice(cut) };
  }
  return next;
}

/** The last `n` lines (the text ends with a newline when the last line is whole). */
export function lastLines(text: string, n: number): string {
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines.slice(-n).join("\n");
}

/** What is going on with a run, in a word or two. */
export function runWords(r: Pick<AppRun, "state" | "exit_code" | "kind" | "reason">): string {
  switch (r.state) {
    case "starting":
      return "Starting";
    case "running":
      return "Running";
    case "exited":
      if (r.exit_code === 0) return r.kind === "task" ? "Done" : "Ended";
      return r.exit_code != null ? `Failed, exit ${r.exit_code}` : "Ended";
    case "stopped":
      return "Stopped";
    case "failed":
      return "Could not start";
  }
}

/** A run that ended badly: red. */
export const runFailed = (r: Pick<AppRun, "state" | "exit_code">): boolean => r.state === "failed" || (r.state === "exited" && r.exit_code !== 0 && r.exit_code != null);

export const runOver = (state: RunState): boolean => state === "exited" || state === "stopped" || state === "failed";

/**
 * The mark before a command: the busy bar while it starts or runs, the red cross when it failed, the green check for a task
 * that passed (exit 0: the one place a check belongs, like CI), and the quiet dot for the rest (never ran, stopped, a
 * service that ended).
 */
export type RunMark = "busy" | "failed" | "passed" | "quiet";

export function runMark(r: Pick<AppRun, "state" | "exit_code" | "kind"> | null): RunMark {
  if (!r) return "quiet";
  if (!runOver(r.state)) return "busy";
  if (runFailed(r)) return "failed";
  return r.state === "exited" && r.exit_code === 0 && r.kind === "task" ? "passed" : "quiet";
}

/** When, next to the state's words: how long it has been up ("for 1h 2m"), else when it ended ("9m ago"). */
export function runWhen(r: Pick<AppRun, "state" | "started_at" | "ended_at">, now = Date.now()): string {
  if (!runOver(r.state)) return `for ${elapsed(now - r.started_at)}`;
  return relativeTime(r.ended_at ?? r.started_at, now);
}

/** A branch's header in a few words: what runs and what failed ("2 running, 1 failed"); `null` when nothing does. */
export function branchSummary(b: Pick<BranchApps, "runs">): { running: number; failed: number } | null {
  const running = b.runs.filter((r) => !runOver(r.state)).length;
  const failed = b.runs.filter(runFailed).length;
  return running || failed ? { running, failed } : null;
}

/**
 * A line of output that reports a failure, set in red as a terminal would show it (escapes are stripped on the node, so
 * this is a guess by words). "0 errors" and "no failures" are not one.
 */
export function errorLine(line: string): boolean {
  for (const m of line.matchAll(/(\b(?:0|no)\s+)?\b(?:errors?|failed|failures?|panic(?:ked)?|fatal|exception|traceback)\b/gi)) if (!m[1]) return true;
  return false;
}

/** One row of a branch: a command and its run, if it has one. A run of a command the file no longer has keeps a row. */
export type CommandRow = { name: string; command: AppCommand | null; run: AppRun | null };

export function commandRows(b: Pick<BranchApps, "commands" | "runs">): CommandRow[] {
  const rows: CommandRow[] = b.commands.map((c) => ({ name: c.name, command: c, run: b.runs.find((r) => r.command === c.name) ?? null }));
  for (const r of b.runs) if (!b.commands.some((c) => c.name === r.command)) rows.push({ name: r.command, command: null, run: r });
  return rows;
}

/** The port a run's page opens at first: the command's own `port`, else the lowest web port, else the lowest. */
export function mainPort(run: Pick<AppRun, "ports">, command?: Pick<AppCommand, "port"> | null): OpenPort | null {
  const open = run.ports?.open ?? [];
  if (command?.port) {
    const own = open.find((p) => p.port === command.port || p.inner === command.port);
    if (own) return own;
  }
  return open.find((p) => p.web) ?? open[0] ?? null;
}

/** Nodes a command can be sent to: up, running chats, not winding down (unless the branch is there already). */
export function runnableNodes(nodes: Node[], holder?: NodeId | null): Node[] {
  return nodes
    .filter((n) => n.capabilities.runner && (n.status === "online" || (n.status === "draining" && n.id === holder)))
    .sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * Which node a start goes to when the user didn't pick one, and why that is: as the Hub decides (`place`).
 * `null`: none can take it.
 */
export function defaultNode(b: Pick<BranchApps, "node_id" | "preferred_node_id">, nodes: Node[], command?: Pick<AppCommand, "node"> | null): { node: Node; why: string } | null {
  const up = runnableNodes(nodes, b.node_id);
  const byId = (id?: NodeId | null) => (id ? up.find((n) => n.id === id) : undefined);
  const here = byId(b.node_id);
  if (here) return { node: here, why: "the branch is here" };
  const kept = byId(b.preferred_node_id);
  if (kept) return { node: kept, why: "chosen before" };
  const named = command?.node ? up.find((n) => n.name.toLowerCase() === command.node!.toLowerCase()) : undefined;
  if (named) return { node: named, why: "the command's node" };
  const any = up.find((n) => n.isolation_tier !== "sandboxed");
  return any ? { node: any, why: "a computer that is up" } : null;
}

/** The Hub's answer to a start on another node than the branch's, which needs the user's yes. */
export const ELSEWHERE = "branch_elsewhere";

/** Default virtual screen resolution for `gui = true` commands. */
export const DEFAULT_GUI_SIZE = { width: 1280, height: 800 } as const;

/** One-line facts for a GUI app run's Sway screen (no agent involved, unlike a chat screen). */
export function appScreenFacts(s: DesktopState): string {
  const size = `${s.width}×${s.height}${s.scale > 1 ? ` at ${s.scale}×` : ""}`;
  const n = s.windows.length;
  return `${size}, ${n} window${n === 1 ? "" : "s"}${s.taken_over ? ", interactive" : ""}`;
}

/** Focused (or topmost) window label on a GUI app run's screen, if any window is open. */
export function appScreenWindow(s: DesktopState): string | null {
  const w = s.windows.find((win) => win.focused) ?? s.windows[s.windows.length - 1];
  return w ? w.title || w.app || "untitled" : null;
}

/** Resolution label for a `gui = true` command or run (`"1280×800"`), or `null` for headless commands. */
export function appGuiResolution(
  cmd?: Pick<AppCommand, "gui" | "width" | "height"> | null,
  run?: Pick<AppRun, "gui" | "desktop"> | null,
): string | null {
  if (!cmd?.gui && !run?.gui) return null;
  if (run?.desktop) return `${run.desktop.width}×${run.desktop.height}`;
  const w = cmd?.width ?? DEFAULT_GUI_SIZE.width;
  const h = cmd?.height ?? DEFAULT_GUI_SIZE.height;
  return `${w}×${h}`;
}

/** A starter for the empty page: what to put in `.turnout.toml`. */
export const EXAMPLE = `[[commands]]
name = "dev"
run = "pnpm dev --port $TURNOUT_PORT_RANGE_START"
description = "The dev server"

[[commands]]
name = "desktop"
run = "cargo run --bin app"
gui = true
description = "Graphical app in Sway"

[[commands]]
name = "test"
kind = "task"
run = "pnpm test"`;
