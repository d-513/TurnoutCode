// Tasks: a Build step that Turnout keeps at work round by round (`crates/protocol/src/tasks.rs`). Pure + tested.
import type { HarnessKind, Round, SessionEventId, Task } from "../bindings";
import { harnessLabel } from "./format";
import { switchStep } from "./steps";

export const DEFAULT_LIMIT = 3;
export const MAX_LIMIT = 10;
export const MAX_TRIES = 5;

/** What the task is for: the message without the Build instruction. */
export function taskGoal(text: string): string {
  return switchStep(text, "build", null).trim();
}

/** A task's own new branch, named after its goal. */
export function taskBranch(goal: string): string {
  const slug = goal
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 40)
    .replace(/-+$/, "");
  return `task/${slug || "work"}`;
}

/** `check_cmd` of a `.turnout.toml`, if it has one. */
export function checkCommand(toml: string | null | undefined): string | null {
  if (!toml) return null;
  for (const line of toml.split("\n")) {
    const m = /^\s*check_cmd\s*=\s*(?:"((?:[^"\\]|\\.)*)"|'([^']*)')/.exec(
      line,
    );
    if (m) {
      const v = (m[1] ?? m[2] ?? "").replace(/\\(.)/g, "$1").trim();
      return v || null;
    }
  }
  return null;
}

/** One agent per attempt: the chosen one first, then the others that are there, in turn. */
export function tryAgents(
  first: HarnessKind,
  installed: HarnessKind[],
  n: number,
): HarnessKind[] {
  const others = installed.filter((h) => h !== first);
  return Array.from({ length: n }, (_, i) =>
    i === 0 || !others.length ? first : others[(i - 1) % others.length],
  );
}

/** The round a message started. */
export function roundOf(
  task: Task | null | undefined,
  message: SessionEventId,
): Round | undefined {
  return task?.rounds.find((r) => r.message === message);
}

/** How a round went, in a few words: "check failed · 2 problems · committed 1a2b3c4". */
export function roundFacts(r: Round): string[] {
  const facts: string[] = [];
  if (r.check === "passed") facts.push("check passed");
  else if (r.check === "failed") facts.push("check failed");
  else if (r.check === "timed_out") facts.push("check took too long");
  if (r.commit) facts.push(`committed ${r.commit.slice(0, 7)}`);
  if (r.verdict === true)
    facts.push(`${r.reviewer ? harnessLabel(r.reviewer) : "reviewer"} agreed`);
  else if (r.verdict === false)
    facts.push(
      r.problems.length === 1 ? "1 problem" : `${r.problems.length} problems`,
    );
  return facts;
}

/** Where the task is, for the chat's header and the timeline. */
export function taskState(t: Task): string {
  const round = `Round ${t.round} of ${t.limit}`;
  switch (t.state) {
    case "working":
      return round;
    case "checking":
      return `${round}, checking`;
    case "reviewing": {
      const who = t.rounds[t.rounds.length - 1]?.reviewer;
      return `${round}, ${who ? harnessLabel(who) : "a reviewer"} reviews`;
    }
    case "needs_you":
      return "Needs you";
    case "done":
      return t.round === 1 ? "Done in 1 round" : `Done in ${t.round} rounds`;
  }
}

/** What decides that a task is done, said plainly. */
export function doneWhen(hasCheck: boolean | null, review: boolean): string {
  if (hasCheck === false)
    return review
      ? "a reviewer agrees (the repo has no check)"
      : "the agent's first turn ends: no check, no reviewer, so it is just Build";
  if (review) return "the check passes and a reviewer agrees";
  return "the check passes";
}
