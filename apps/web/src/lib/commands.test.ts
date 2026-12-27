import { describe, expect, it, vi } from "vitest";
import type { AgentCommand, HarnessKind } from "../bindings";
import { commandList, commandQuery, completion, filterCommands, ownCommand, pickAgent, pickEffort, runCommand, splitCommand } from "./commands";

const agent = (...names: string[]): AgentCommand[] => names.map((name) => ({ name, description: `does ${name}`, hint: name === "compact" ? "<what to keep>" : null }));

describe("the list", () => {
  it("is Turnout's, then the agent's", () => {
    const names = commandList("chat", agent("compact", "init")).map((c) => `${c.source}:${c.name}`);
    expect(names).toEqual(["turnout:clear", "turnout:plan", "turnout:build", "turnout:review", "turnout:orchestrator", "turnout:stop", "turnout:agent", "turnout:effort", "agent:compact", "agent:init"]);
  });

  it("has no clear or stop in a chat that does not exist yet", () => {
    const names = commandList("new", []).map((c) => c.name);
    expect(names).toEqual(["plan", "build", "review", "orchestrator", "agent", "effort"]);
  });

  it("lets Turnout's names win, except effort", () => {
    const list = commandList("chat", agent("clear", "review", "effort", "compact"));
    expect(list.filter((c) => c.name === "clear").map((c) => c.source)).toEqual(["turnout"]);
    expect(list.filter((c) => c.name === "review").map((c) => c.source)).toEqual(["turnout"]);
    expect(list.filter((c) => c.name === "effort").map((c) => c.source)).toEqual(["agent"]);
    expect(list.find((c) => c.name === "compact")?.hint).toBe("<what to keep>");
  });
});

describe("filtering", () => {
  const list = commandList("chat", agent("compact", "code-review", "init"));
  it("opens while the message is only a command name", () => {
    expect(commandQuery("/")).toBe("");
    expect(commandQuery("/co")).toBe("co");
    expect(commandQuery("/compact x")).toBeNull();
    expect(commandQuery("compact")).toBeNull();
    expect(commandQuery("/usr/bin")).toBe("usr/bin");
    expect(commandQuery(" /co")).toBeNull();
  });
  it("puts names that start with it first, then those that contain it, then descriptions", () => {
    expect(filterCommands(list, "co").map((c) => c.name)).toEqual(["compact", "code-review"]);
    expect(filterCommands(list, "review").map((c) => c.name)).toEqual(["review", "code-review"]);
    expect(filterCommands(list, "does init").map((c) => c.name)).toEqual(["init"]);
    expect(filterCommands(list, "zzz")).toEqual([]);
    expect(filterCommands(list, "")).toBe(list);
  });
  it("completes with a space for the rest", () => {
    expect(completion(list[0])).toBe("/clear ");
  });
});

describe("parsing", () => {
  it("splits a command from its text, and knows a path is none", () => {
    expect(splitCommand("/compact keep the plan\nand tests")).toEqual({ name: "compact", args: "keep the plan\nand tests" });
    expect(splitCommand("  /clear  ")).toEqual({ name: "clear", args: "" });
    expect(splitCommand("/usr/bin/env")).toBeNull();
    expect(splitCommand("/")).toBeNull();
    expect(splitCommand("a /clear")).toBeNull();
  });
  it("runs only Turnout's own that are on offer", () => {
    const chat = commandList("chat", agent("effort"));
    expect(ownCommand("/clear", chat)).toEqual({ name: "clear", args: "" });
    expect(ownCommand("/agent codex", chat)).toEqual({ name: "agent", args: "codex" });
    // The agent's own effort goes to the agent; plain commands and steps are not run here.
    expect(ownCommand("/effort high", chat)).toBeNull();
    expect(ownCommand("/compact", chat)).toBeNull();
    expect(ownCommand("/plan x", chat)).toBeNull();
    expect(ownCommand("/clear", commandList("new", []))).toBeNull();
  });
  it("finds agents by name", () => {
    expect(pickAgent("codex")).toBe("codex");
    expect(pickAgent("Claude")).toBe("claude_code");
    expect(pickAgent("claude_code")).toBe("claude_code");
    expect(pickAgent("Claude Code".replace(" ", ""))).toBe("claude_code");
    expect(pickAgent("open")).toBe("opencode");
    expect(pickAgent("g")).toBeNull(); // GitHub Copilot and Grok Build
    expect(pickAgent("nope")).toBeNull();
  });
  it("finds the effort steps an agent has", () => {
    expect(pickEffort("HIGH", "codex")).toBe("high");
    expect(pickEffort("max", "codex")).toBeUndefined();
    expect(pickEffort("default", "codex")).toBeNull();
    expect(pickEffort("high", "kimi")).toBeUndefined();
  });
});

describe("running", () => {
  const ctx = () => ({
    harness: "claude_code" as HarnessKind,
    clear: vi.fn(async () => {}),
    stop: vi.fn(async () => {}),
    setAgent: vi.fn(),
    setEffort: vi.fn(),
  });
  it("clears, and sends what follows as the message", async () => {
    const c = ctx();
    expect(await runCommand({ name: "clear", args: "start with the tests" }, c)).toEqual({ ok: true, rest: "start with the tests" });
    expect(c.clear).toHaveBeenCalledOnce();
  });
  it("says what it cannot do instead of doing it", async () => {
    const c = { ...ctx(), clear: undefined, stop: undefined };
    expect((await runCommand({ name: "clear", args: "" }, c)).ok).toBe(false);
    expect((await runCommand({ name: "stop", args: "" }, c)).ok).toBe(false);
    const d = ctx();
    expect(await runCommand({ name: "agent", args: "nope" }, d)).toEqual({ ok: false, message: "No agent called “nope”" });
    expect(await runCommand({ name: "effort", args: "ultra" }, d)).toMatchObject({ ok: false });
    expect(d.setAgent).not.toHaveBeenCalled();
    expect(d.setEffort).not.toHaveBeenCalled();
  });
  it("switches agent and effort, keeping the rest as the message", async () => {
    const c = ctx();
    expect(await runCommand({ name: "agent", args: "Claude Code fix the bug" }, c)).toEqual({ ok: true, rest: "fix the bug" });
    expect(c.setAgent).toHaveBeenLastCalledWith("claude_code");
    expect(await runCommand({ name: "agent", args: "codex" }, c)).toEqual({ ok: true, rest: "" });
    expect(c.setAgent).toHaveBeenLastCalledWith("codex");
    expect(await runCommand({ name: "effort", args: "xhigh go" }, c)).toEqual({ ok: true, rest: "go" });
    expect(c.setEffort).toHaveBeenLastCalledWith("xhigh");
    expect(await runCommand({ name: "effort", args: "default" }, c)).toEqual({ ok: true, rest: "" });
    expect(c.setEffort).toHaveBeenLastCalledWith(null);
    expect(await runCommand({ name: "effort", args: "high" }, { ...c, harness: "kimi" })).toEqual({ ok: false, message: "This agent has no effort levels" });
  });
});
