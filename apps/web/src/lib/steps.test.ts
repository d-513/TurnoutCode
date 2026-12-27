import { describe, expect, it } from "vitest";
import type { Artifact, SessionPayload, StepInput } from "../bindings";
import { event } from "../test/fixtures";
import { latestPlan, moveLabel, newestPlan, nextMove, stepOutcomes, stepRequest, stepSends, typedStep } from "./steps";
import { buildTimeline } from "./timeline";

const input = (o: Partial<StepInput> = {}): StepInput => ({ plan: null, base: null, problems: [], ...o });
/** A conversation: each message with the events of its turn. */
function chat(...turns: [SessionPayload, ...SessionPayload[]][]) {
  let seq = 0;
  return buildTimeline(
    turns.flatMap(([prompt, ...rest]) => {
      const turn = ++seq;
      return [event("b1", turn, prompt), ...rest.map((p) => event("b1", ++seq, p, turn))];
    }),
  );
}
const say = (step: "plan" | "build" | "review" | "orchestrator" | null, text = ""): SessionPayload => ({ type: "user_prompt", text, attachments: [], step });
const brief = (o: Partial<StepInput> = {}): SessionPayload => ({ type: "step_brief", input: input(o), brief: "…" });
const wrote = (path: string, deleted = false): SessionPayload => ({ type: "artifact", path, deleted });

describe("steps", () => {
  it("are chosen by typing their name; the rest is the message", () => {
    expect(typedStep("/plan the login")).toEqual({ step: "plan", rest: "the login" });
    expect(typedStep("/review ")).toEqual({ step: "review", rest: "" });
    expect(typedStep("/orchestrator split the work")).toEqual({ step: "orchestrator", rest: "split the work" });
    expect(typedStep("/build")).toBeNull();
    expect(typedStep("/builder x")).toBeNull();
    expect(typedStep("a /plan x")).toBeNull();
  });

  it("go to the Hub as a step and what it works from, never as text", () => {
    expect(stepRequest({ kind: "build" }, "plans/a.md")).toEqual({ step: "build", step_input: input({ plan: "plans/a.md" }) });
    expect(stepRequest({ kind: "build", plan: null }, "plans/a.md")).toEqual({ step: "build", step_input: input() });
    expect(stepRequest({ kind: "review", base: "dev" }, null)).toEqual({ step: "review", step_input: input({ base: "dev" }) });
    expect(stepRequest({ kind: "fix", plan: "plans/a.md", problems: ["x"] }, null)).toEqual({ step: "build", step_input: input({ plan: "plans/a.md", problems: ["x"] }) });
    // A plan is written, not worked from.
    expect(stepRequest({ kind: "plan" }, "plans/a.md").step_input.plan).toBeNull();
    // Orchestrator takes a plan only when explicitly chosen.
    expect(stepRequest({ kind: "orchestrator" }, "plans/a.md")).toEqual({ step: "orchestrator", step_input: input() });
    expect(stepRequest({ kind: "orchestrator", plan: "plans/a.md" }, null)).toEqual({ step: "orchestrator", step_input: input({ plan: "plans/a.md" }) });
  });

  it("may be sent without a word, except Plan and Orchestrator where there is nothing to work from", () => {
    expect(stepSends({ kind: "build" }, false)).toBe(true);
    expect(stepSends({ kind: "plan" }, false)).toBe(false);
    expect(stepSends({ kind: "plan" }, true)).toBe(true);
    expect(stepSends({ kind: "orchestrator" }, false)).toBe(false);
    expect(stepSends({ kind: "orchestrator" }, true)).toBe(true);
    expect(stepSends(null, true)).toBe(false);
  });

  it("build on the newest plan the chat wrote, else the branch's", () => {
    const art = (seq: number, path: string, deleted = false) => event("b1", seq, { type: "artifact", path, deleted });
    expect(latestPlan([art(1, "plans/a.md"), art(2, "notes.md"), art(3, "plans/b.md")])).toBe("plans/b.md");
    expect(latestPlan([art(1, "plans/a.md"), art(2, "plans/b.md"), art(3, "plans/b.md", true)])).toBe("plans/a.md");
    expect(latestPlan([art(1, "notes.md")])).toBeNull();
    const file = (path: string, branch: string, updated_at: number, kind: Artifact["kind"] = "plan") =>
      ({ path, hash: "blake3:0", size: 1, kind, created_at: 0, updated_at, branch }) as Artifact;
    const files = [file("plans/old.md", "feat", 1), file("plans/new.md", "feat", 2), file("plans/other.md", "main", 3), file("notes.md", "feat", 4, "markdown")];
    expect(newestPlan(files, "feat")).toBe("plans/new.md");
    expect(newestPlan(files, "dev")).toBeNull();
  });

  it("lead from one to the next: plan → build → review → fix", () => {
    const items = chat(
      [say("plan", "auth"), brief(), wrote("plans/auth.md"), { type: "agent_msg", text: "Written.", harness: "claude_code" }],
      [say("build"), brief({ plan: "plans/auth.md" }), { type: "agent_msg", text: "Built.", harness: "claude_code" }],
      [say("review"), brief({ plan: "plans/auth.md", base: "main" }), { type: "verdict", ok: false, problems: ["no tests"] }],
    );
    const out = stepOutcomes(items, false);
    expect(out.map((o) => [o.kind, o.plan, o.next?.kind ?? null, o.latest])).toEqual([
      ["plan", "plans/auth.md", "build", false],
      ["build", "plans/auth.md", "review", false],
      ["review", "plans/auth.md", "fix", true],
    ]);
    // Each is shown after the last thing of its turn.
    expect(out[0].after).toBe(items[2].id);
    expect(nextMove(out)).toEqual({ kind: "fix", plan: "plans/auth.md", problems: ["no tests"] });
    expect(moveLabel(nextMove(out)!)).toBe("Fix the problem");
    // While the agent is at the last one, it has no result yet.
    expect(stepOutcomes(items, true).map((o) => o.kind)).toEqual(["plan", "build"]);
  });

  it("offer nothing after a good review, a plan that only asked, or a message that came after", () => {
    const good = chat([say("review"), brief(), { type: "verdict", ok: true, problems: [] }]);
    expect(nextMove(stepOutcomes(good, false))).toBeNull();
    const asked = chat([say("plan", "x"), brief(), { type: "agent_msg", text: "Which database?", harness: "claude_code" }]);
    expect(stepOutcomes(asked, false)).toEqual([]);
    const after = chat([say("plan", "x"), brief(), wrote("plans/x.md")], [say(null, "thanks")]);
    expect(stepOutcomes(after, false)[0].latest).toBe(false);
    expect(nextMove(stepOutcomes(after, false))).toBeNull();
    const orch = chat([say("orchestrator", "coordinate"), brief(), { type: "agent_msg", text: "Spawned workers.", harness: "claude_code" }]);
    expect(stepOutcomes(orch, false)).toEqual([]);
  });

  it("read a Fix from its problems", () => {
    const items = chat([
      say("build"),
      brief({ problems: ["a", "b"] }),
      { type: "check", check_id: "c", command: "make test", state: "passed", exit_code: 0, duration_ms: 1, output: "", commit: "x", snapshot: null },
    ]);
    const [o] = stepOutcomes(items, false);
    expect([o.kind, o.next]).toEqual(["fix", { kind: "review", plan: null }]);
    expect(moveLabel({ kind: "fix", problems: ["a", "b"] })).toBe("Fix these 2 problems");
  });
});
