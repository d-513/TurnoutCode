import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Block, Round, Task, Trial } from "../../bindings";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { NewChatView } from "../graph/NewChatView";
import { BlockView } from "../blocks/BlockView";
import { TrialView } from "../tasks/TrialView";
import { BranchGraph } from "../graph/BranchGraph";
import {
  block,
  callBody,
  event,
  graph,
  lane,
  mockFetch,
  node,
  pick,
  project,
} from "../../test/fixtures";
import { STEPS } from "../../lib/steps";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
  localStorage.clear();
});

const round = (o: Partial<Round>): Round =>
  ({ round: 1, message: "m", automatic: false, problems: [], ...o }) as Round;
const task = (o: Partial<Task>): Task =>
  ({
    goal: "Login with passkeys",
    review: true,
    limit: 3,
    round: 1,
    state: "working",
    open: [],
    rounds: [],
    ...o,
  }) as Task;

function composer(toml: string | null) {
  const g = graph([lane({ branch: "main", blocks: [] })]);
  return mockFetch({
    "GET /projects": () => [project()],
    "GET /nodes": () => [node()],
    "GET /projects/p1/graph": () => g,
    "GET /projects/p1/code/file": () =>
      toml === null
        ? new Response(JSON.stringify({ code: "not_found", message: "no" }), {
            status: 404,
          })
        : {
            path: ".turnout.toml",
            size: 1,
            text: toml,
            binary: false,
            too_large: false,
          },
    "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "new-1" }),
    "POST /projects/p1/trials": () => ({ trial: { id: "t1" }, tries: [] }),
  });
}

describe("Tasks", () => {
  it("starts a task on a branch of its own and says what decides it is done", async () => {
    const fetch = composer('check_cmd = "make test"\n');
    render(<NewChatView projectId="p1" />);
    await screen.findByRole("form", { name: "New chat on main" });
    await pick("Step", /^Task/);
    await userEvent.type(
      screen.getByLabelText("Prompt"),
      "Login with passkeys",
    );
    expect(await screen.findByText("make test")).toBeTruthy();
    expect(screen.getByText(/Done when the check passes/)).toBeTruthy();
    expect(screen.getByText("task/login-with-passkeys")).toBeTruthy();
    await userEvent.click(
      screen.getByRole("checkbox", { name: "A reviewer must agree" }),
    );
    expect(
      screen.getByText(/the check passes and a reviewer agrees/),
    ).toBeTruthy();
    await pick("Limit", /^5 rounds/);
    await userEvent.click(screen.getByRole("button", { name: "Start task" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({
      branch: "task/login-with-passkeys",
      parent_branch: "main",
      step: "build",
      task: { goal: "Login with passkeys", review: true, limit: 5 },
    });
    expect(
      (
        callBody(fetch, "POST /projects/p1/blocks") as { prompt: string }
      ).prompt.startsWith(STEPS[1].instruction),
    ).toBe(true);
  });

  it("says so when the repo has no check, and tries several times with other agents", async () => {
    const fetch = composer(null);
    render(<NewChatView projectId="p1" />);
    await screen.findByRole("form", { name: "New chat on main" });
    await pick("Step", /^Task/);
    expect(
      await screen.findByText(/no check, no reviewer, so it is just Build/),
    ).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Fix the flaky test");
    await pick("Tries", /^Try 3×/);
    expect(
      screen.getByRole("button", { name: /^Agent of try 2: / }),
    ).toBeTruthy();
    await pick("Agent of try 3", /^Claude Code/);
    await userEvent.click(
      screen.getByRole("button", { name: "Start 3 tries" }),
    );
    await waitFor(() => expect(location.hash).toBe("#/projects/p1/tries/t1"));
    const body = callBody(fetch, "POST /projects/p1/trials") as {
      chat: { task: unknown; branch: string };
      agents: string[];
    };
    expect(body.agents).toEqual(["claude_code", "codex", "claude_code"]);
    expect(body.chat.branch).toBe("task/fix-the-flaky-test");
    expect(body.chat.task).toEqual({
      goal: "Fix the flaky test",
      review: false,
      limit: 3,
    });
  });

  it("shows rounds on the track and what is open when it needs you", async () => {
    const t = task({
      state: "needs_you",
      round: 3,
      why: "3 rounds, and a reviewer still finds problems.",
      open: ["Handle the expired challenge."],
      rounds: [
        round({ round: 1, message: "e-b1-1", check: "failed" }),
        round({
          round: 2,
          message: "e-b1-3",
          automatic: true,
          check: "passed",
          commit: "abcdef123456",
          reviewer: "codex",
          verdict: false,
          problems: ["x"],
        }),
      ],
    });
    const b = block({
      id: "b1",
      status: "needs_approval",
      branch: "task/login",
      task: t,
    });
    const fetch = mockFetch({
      "GET /blocks/b1": () => ({
        block: b,
        dependencies: [],
        lease: null,
        workspace: null,
        pr: null,
        live: [],
        pins: [],
      }),
      "GET /blocks/b1/events": () => [
        event("b1", 1, {
          type: "user_prompt",
          text: `${STEPS[1].instruction}\n\nLogin with passkeys`,
          attachments: [],
          step: "build",
        }),
        event(
          "b1",
          2,
          { type: "agent_msg", text: "Done.", harness: "claude_code" },
          1,
        ),
        event("b1", 3, {
          type: "user_prompt",
          text: "Round 2 of 3. Turnout's check failed.",
          attachments: [],
          step: "build",
        }),
      ],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "POST /blocks/b1/task": () => ({
        ...b,
        status: "running",
        task: { ...t, state: "working", limit: 4, round: 4 },
      }),
    });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Task · Round 1 of 3")).toBeTruthy();
    expect(screen.getByText("Turnout · Round 2 of 3")).toBeTruthy();
    expect(screen.getByText(/committed abcdef1/)).toBeTruthy();
    const gate = within(screen.getByRole("group", { name: "Needs you" }));
    expect(
      gate.getByText("3 rounds, and a reviewer still finds problems."),
    ).toBeTruthy();
    expect(gate.getByText("Handle the expired challenge.")).toBeTruthy();
    await userEvent.click(gate.getByRole("button", { name: "One more round" }));
    expect(callBody(fetch, "POST /blocks/b1/task")).toEqual({
      action: "continue",
    });
    await waitFor(() =>
      expect(screen.queryByRole("group", { name: "Needs you" })).toBeNull(),
    );
  });

  it("compares the tries and keeps one", async () => {
    const tries: Block[] = [1, 2].map((i) =>
      block({
        id: `b${i}`,
        branch: `task/x-${i}`,
        harness: i === 1 ? "claude_code" : "codex",
        task: task({
          state: "done",
          round: i,
          rounds: [round({ check: "passed" })],
        }),
      }),
    );
    const trial: Trial = {
      id: "t1",
      project_id: "p1",
      title: "Fix it",
      base: "main",
      tries: ["b1", "b2"],
      state: "compared",
      reviewer_block: "r1",
      pick: "b2",
      reason: "Try 2 is smaller.",
      kept: null,
      created_at: 1,
    };
    let now = trial;
    const fetch = mockFetch({
      "GET /trials/t1": () => ({ trial: now, tries }),
      "GET /projects/p1/graph": () => graph([lane({ branch: "main" })]),
      "POST /trials/t1/keep": () => {
        now = { ...trial, state: "kept", kept: "b2" };
        return { trial: now, deleted: { deleted: ["task/x-1"], refused: [] } };
      },
    });
    render(<TrialView projectId="p1" trialId="t1" />);
    expect(await screen.findByText("Try 2 is smaller.")).toBeTruthy();
    expect(screen.getByText(/The reviewer recommends/).textContent).toContain(
      "task/x-2",
    );
    const rows = screen.getAllByRole("listitem");
    expect(within(rows[1]).getByText("Recommended")).toBeTruthy();
    await userEvent.click(
      within(rows[1]).getByRole("button", { name: "Keep this one" }),
    );
    expect(
      within(rows[1]).getByText(/other branches are deleted/),
    ).toBeTruthy();
    await userEvent.click(
      within(rows[1]).getByRole("button", { name: "Keep task/x-2" }),
    );
    expect(callBody(fetch, "POST /trials/t1/keep")).toEqual({ block_id: "b2" });
    expect(await within(rows[0]).findByText("Deleted")).toBeTruthy();
    expect(within(rows[1]).getByText("Kept")).toBeTruthy();
  });

  it("shows a task's rounds on the timeline", () => {
    const b = block({ id: "b1", branch: "task/x", status: "running", created_at: Date.now() - 600_000, updated_at: Date.now(), task: task({ round: 2, rounds: [round({}), round({ round: 2 })] }) });
    render(<BranchGraph project={project()} graph={graph([lane({ branch: "main" }), lane({ branch: "task/x", parent_branch: "main", blocks: [b] })])} nodes={[]} />);
    expect(screen.getByRole("link", { name: /task: Round 2 of 3/ })).toBeTruthy();
  });
});
