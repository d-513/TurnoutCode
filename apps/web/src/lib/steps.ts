// Steps: extras on a single message (`/plan`, `/build`, `/review`). The plain message needs none.
// A step puts a prepared instruction into the message, which the user sees and can change before sending.
import type { SessionEvent, StepKind } from "../bindings";

/** Steps the user can choose; `reconcile` is started by merges. */
export type UserStep = Exclude<StepKind, "reconcile">;

export const STEPS: { kind: UserStep; label: string; hint: string; instruction: string }[] = [
  {
    kind: "plan",
    label: "Plan",
    hint: "Looks, asks what it needs and waits, changes no code, writes a plan",
    instruction:
      "Plan this with me. Look at the code and ask me what you need to know, then wait for my answers. Don't change any code. " +
      "Write the plan as a new file in plans/ of the project's artifacts folder: the goal, decisions, open questions, and the work as `- [ ]` points.",
  },
  {
    kind: "build",
    label: "Build",
    hint: "Carries out the plan and ticks its points, without stopping to ask",
    instruction:
      "Build this. Carry out the plan point by point and tick each point in the plan file (`- [ ]` → `- [x]`) as soon as it is done. " +
      "Don't stop to ask: decide yourself and write each decision under *Decisions* in the plan. Stop when every point is ticked.",
  },
  {
    kind: "review",
    label: "Review",
    hint: "Judges the changes against the goal and the plan, changes nothing",
    instruction:
      "Review the changes on this branch against the goal and the plan. Change nothing. " +
      "End with Turnout's `verdict` tool: ok, or the problems, each one specific enough to fix.",
  },
];

export const STEP_LABEL: Record<StepKind, string> = { plan: "Plan", build: "Build", review: "Review", reconcile: "Reconcile" };

const instruction = (s: UserStep | null) => (s ? STEPS.find((x) => x.kind === s)!.instruction : "");

/** The message's text when the step changes from `from` to `to`: the old instruction goes if it is still as it was, the new one comes first. */
export function switchStep(text: string, from: UserStep | null, to: UserStep | null): string {
  const old = instruction(from);
  let rest = text;
  if (old && rest.startsWith(old)) rest = rest.slice(old.length).replace(/^\n+/, "");
  const next = instruction(to);
  if (!next) return rest;
  return rest ? `${next}\n\n${rest}` : `${next}\n\n`;
}

/** `/plan …` typed at the start of a message chooses that step. */
export function typedStep(text: string): { step: UserStep; rest: string } | null {
  const m = /^\/(plan|build|review)\s/i.exec(text);
  return m ? { step: m[1].toLowerCase() as UserStep, rest: text.slice(m[0].length) } : null;
}

/** The newest plan a chat wrote: what a Build step after it works from. */
export function latestPlan(events: SessionEvent[]): string | null {
  const written = new Map<string, boolean>();
  for (const e of events) if (e.payload.type === "artifact" && e.payload.path.startsWith("plans/")) {
    written.delete(e.payload.path);
    written.set(e.payload.path, !e.payload.deleted);
  }
  const alive = [...written].filter(([, ok]) => ok).map(([p]) => p);
  return alive.at(-1) ?? null;
}
