import { describe, expect, it } from "vitest";
import type { Round, Task } from "../bindings";
import {
  checkCommand,
  doneWhen,
  roundFacts,
  roundOf,
  taskBranch,
  taskGoal,
  taskState,
  tryAgents,
} from "./tasks";
import { STEPS } from "./steps";

const round = (o: Partial<Round> = {}): Round =>
  ({ round: 1, message: "m1", automatic: false, problems: [], ...o }) as Round;
const task = (o: Partial<Task> = {}): Task =>
  ({
    goal: "Passkeys",
    review: false,
    limit: 3,
    round: 1,
    state: "working",
    open: [],
    rounds: [round()],
    ...o,
  }) as Task;

describe("tasks", () => {
  it("takes the goal from the message without the Build instruction", () => {
    expect(taskGoal(`${STEPS[1].instruction}\n\nLogin with passkeys`)).toBe(
      "Login with passkeys",
    );
    expect(taskGoal("Just this")).toBe("Just this");
  });

  it("names a branch after the goal", () => {
    expect(taskBranch("Login with Passkeys!")).toBe("task/login-with-passkeys");
    expect(taskBranch("???")).toBe("task/work");
    expect(taskBranch("a".repeat(60)).length).toBe("task/".length + 40);
  });

  it("reads check_cmd from .turnout.toml", () => {
    expect(
      checkCommand('setup_cmd = "pnpm i"\ncheck_cmd = "make test"\n'),
    ).toBe("make test");
    expect(checkCommand("check_cmd = 'cargo test'")).toBe("cargo test");
    expect(checkCommand('# check_cmd = "x"')).toBeNull();
    expect(checkCommand(null)).toBeNull();
  });

  it("says what decides that it is done", () => {
    expect(doneWhen(true, false)).toBe("the check passes");
    expect(doneWhen(true, true)).toBe("the check passes and a reviewer agrees");
    expect(doneWhen(false, true)).toMatch(/reviewer agrees.*no check/);
    expect(doneWhen(false, false)).toMatch(/just Build/);
  });

  it("gives each try an agent, the chosen one first", () => {
    expect(tryAgents("claude_code", ["claude_code", "codex"], 3)).toEqual([
      "claude_code",
      "codex",
      "codex",
    ]);
    expect(tryAgents("codex", [], 2)).toEqual(["codex", "codex"]);
  });

  it("describes rounds and where the task is", () => {
    const r = round({
      round: 2,
      message: "m2",
      check: "passed",
      commit: "1a2b3c4d5e",
      verdict: false,
      problems: ["a", "b"],
      reviewer: "codex",
    });
    const t = task({ round: 2, rounds: [round(), r], state: "reviewing" });
    expect(roundOf(t, "m2")).toBe(r);
    expect(roundOf(t, "x")).toBeUndefined();
    expect(roundFacts(r)).toEqual([
      "check passed",
      "committed 1a2b3c4",
      "2 problems",
    ]);
    expect(taskState(t)).toBe("Round 2 of 3, Codex reviews");
    expect(taskState(task({ state: "done", round: 2 }))).toBe(
      "Done in 2 rounds",
    );
    expect(taskState(task({ state: "needs_you" }))).toBe("Needs you");
  });
});
