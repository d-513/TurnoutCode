// Steps: extras on a single message (`/plan`, `/build`, `/review`, and Fix). The plain message needs none.
// A step is chosen with what it works from (a plan, a base, a review's problems); the text stays the user's own words,
// and the Hub tells the agent what the step is (`crates/hub/src/scheduler/steps.rs`). When a step's turn is over its
// result says what comes next: a plan → Build it, a build → Review it, problems → Fix them. Pure + tested.
import type { Artifact, SessionEvent, SessionEventId, StepInput, StepKind } from "../bindings";
import type { ItemOf, TimelineItem } from "./timeline";

/** Steps the user can choose. `fix` is a Build of a review's problems; `reconcile` is started by merges. */
export type UserStep = "plan" | "build" | "review" | "orchestrator" | "fix";

/**
 * A step as chosen in a message bar. `plan`: `undefined` = the newest plan (`newestPlan`), `null` = none.
 * `base`: `undefined` = where the branch started (the Hub knows).
 */
export type Chosen = { kind: UserStep; plan?: string | null; base?: string | null; problems?: string[] };

export const STEPS: { kind: UserStep; label: string; hint: string }[] = [
  { kind: "plan", label: "Plan", hint: "Looks, asks what it needs and waits, changes no code, writes a plan" },
  { kind: "build", label: "Build", hint: "Carries out a plan and ticks its points, without stopping to ask" },
  { kind: "review", label: "Review", hint: "Judges the changes against the plan, changes nothing, gives a verdict" },
  { kind: "orchestrator", label: "Orchestrator", hint: "Delegates heavy work to subagents and stays fast for your questions" },
  { kind: "fix", label: "Fix", hint: "Builds again to fix the problems the last review found" },
];

export const STEP_LABEL: Record<StepKind | "fix", string> = {
  plan: "Plan",
  build: "Build",
  review: "Review",
  orchestrator: "Orchestrator",
  reconcile: "Reconcile",
  fix: "Fix",
};

/** `/plan …` typed at the start of a message chooses that step; what follows is the message. */
export function typedStep(text: string): { step: UserStep; rest: string } | null {
  const m = /^\/(plan|build|review|orchestrator)\s/i.exec(text);
  return m ? { step: m[1].toLowerCase() as UserStep, rest: text.slice(m[0].length) } : null;
}

/** The plan a step works from: the one chosen, else `newest`. */
export const planOf = (c: Chosen, newest: string | null): string | null => (c.plan === undefined ? newest : c.plan);

/** What goes to the Hub for a chosen step. */
export function stepRequest(c: Chosen, newest: string | null): { step: StepKind; step_input: StepInput } {
  const plan = c.kind === "plan" ? null : c.kind === "orchestrator" ? (c.plan ?? null) : planOf(c, newest);
  return {
    step: c.kind === "fix" ? "build" : c.kind,
    step_input: { plan, base: c.kind === "review" ? (c.base ?? null) : null, problems: c.kind === "fix" ? (c.problems ?? []) : [] },
  };
}

/** A message may be empty when it starts a step: the brief says what to do. Plan and Orchestrator want a goal, or a chat to work from. */
export const stepSends = (c: Chosen | null, hasChat: boolean) => !!c && ((c.kind !== "plan" && c.kind !== "orchestrator") || hasChat);

/** What a message with a step is called on its head: Fix is a Build with problems. */
export function stepName(step: StepKind, input: StepInput | undefined): string {
  return step === "build" && input?.problems?.length ? STEP_LABEL.fix : STEP_LABEL[step];
}

/** The newest plan a chat wrote: what a Build step after it works from. */
export function latestPlan(events: SessionEvent[]): string | null {
  const written = new Map<string, boolean>();
  for (const e of events)
    if (e.payload.type === "artifact" && e.payload.path.startsWith("plans/")) {
      written.delete(e.payload.path);
      written.set(e.payload.path, !e.payload.deleted);
    }
  const alive = [...written].filter(([, ok]) => ok).map(([p]) => p);
  return alive.at(-1) ?? null;
}

/** The plan last changed on `branch` in the artifacts: what a new chat there builds or reviews. */
export function newestPlan(files: Artifact[], branch: string): string | null {
  const mine = files.filter((f) => f.kind === "plan" && f.branch === branch).sort((a, b) => b.updated_at - a.updated_at);
  return mine[0]?.path ?? null;
}

/** What a step came to, once its turn is over. */
export type Outcome = {
  /** The message that started it. */
  message: SessionEventId;
  /** The item it is shown after: the last of its turn. */
  after: SessionEventId;
  kind: UserStep;
  /** Plan: the one it wrote. The others: the one they worked from. */
  plan: string | null;
  /** Review: its verdict. */
  verdict: { ok: boolean; problems: string[] } | null;
  /** The natural next move, chosen with one click. */
  next: Chosen | null;
  /** No message came after it: its next move is the one on offer. */
  latest: boolean;
};

/**
 * The results of the steps in a conversation, in order. A step whose turn is not over (the last one while `working`)
 * has none yet, and neither has one that came to nothing to show (a Plan that only asked, a Review without a verdict).
 */
export function stepOutcomes(items: TimelineItem[], working: boolean): Outcome[] {
  const out: Outcome[] = [];
  const starts = items.flatMap((it, i) => (it.kind === "user" ? [i] : []));
  starts.forEach((start, n) => {
    const user = items[start] as ItemOf<"user">;
    const step = user.payload.step;
    if (!step || step === "reconcile" || step === "orchestrator") return;
    const end = n + 1 < starts.length ? starts[n + 1] : items.length;
    const latest = n + 1 === starts.length;
    if (latest && working) return;
    const turn = items.slice(start + 1, end);
    const kind: UserStep = step === "build" && user.brief?.input.problems?.length ? "fix" : step;
    const worked = user.brief?.input.plan ?? null;
    const base: Omit<Outcome, "plan" | "next"> = { message: user.id, after: items[end - 1].id, kind, verdict: null, latest };
    if (kind === "plan") {
      const plan = written(turn);
      if (plan) out.push({ ...base, plan, next: { kind: "build", plan } });
    } else if (kind === "review") {
      const v = turn.filter((it): it is ItemOf<"verdict"> => it.kind === "verdict").at(-1);
      if (!v) return;
      const verdict = { ok: v.payload.ok, problems: v.payload.problems };
      out.push({ ...base, plan: worked, verdict, next: verdict.ok ? null : { kind: "fix", plan: worked, problems: verdict.problems } });
    } else out.push({ ...base, plan: worked, next: { kind: "review", plan: worked } });
  });
  return out;
}

/** The plan file a turn wrote last, if it is still there. */
function written(turn: TimelineItem[]): string | null {
  let plan: string | null = null;
  for (const it of turn)
    if (it.kind === "artifact")
      for (const f of it.files) if (f.path.startsWith("plans/")) plan = f.deleted ? (plan === f.path ? null : plan) : f.path;
  return plan;
}

/** What the message bar offers next: the move of the last step, if nothing was said after it. */
export const nextMove = (outcomes: Outcome[]): Chosen | null => {
  const last = outcomes.at(-1);
  return last?.latest ? last.next : null;
};

/** The move in words, for a button: "Build this plan", "Review", "Fix 2 problems". */
export function moveLabel(c: Chosen): string {
  switch (c.kind) {
    case "build":
      return "Build this plan";
    case "review":
      return "Review";
    case "fix": {
      const n = c.problems?.length ?? 0;
      return n === 1 ? "Fix the problem" : `Fix these ${n} problems`;
    }
    case "plan":
      return "Plan";
    case "orchestrator":
      return "Orchestrate";
  }
}
