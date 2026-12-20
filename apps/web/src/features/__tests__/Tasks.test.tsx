import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Round, Task } from "../../bindings";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { NewChatView } from "../graph/NewChatView";
import { BlockView } from "../blocks/BlockView";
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
      (callBody(fetch, "POST /projects/p1/blocks") as { prompt: string })
        .prompt,
    ).toBe("Login with passkeys");
  });

  it("says so when the repo has no check", async () => {
    const fetch = composer(null);
    render(<NewChatView projectId="p1" />);
    await screen.findByRole("form", { name: "New chat on main" });
    await pick("Step", /^Task/);
    expect(
      await screen.findByText(/no check, no reviewer, so it is just Build/),
    ).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Fix the flaky test");
    await userEvent.click(screen.getByRole("button", { name: "Start task" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    const body = callBody(fetch, "POST /projects/p1/blocks") as {
      branch: string;
      task: unknown;
    };
    expect(body.branch).toBe("task/fix-the-flaky-test");
    expect(body.task).toEqual({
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
          text: "Login with passkeys",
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

  it("shows a task's rounds on the timeline", () => {
    const b = block({ id: "b1", branch: "task/x", status: "running", created_at: Date.now() - 600_000, updated_at: Date.now(), task: task({ round: 2, rounds: [round({}), round({ round: 2 })] }) });
    render(<BranchGraph project={project()} graph={graph([lane({ branch: "main" }), lane({ branch: "task/x", parent_branch: "main", blocks: [b] })])} nodes={[]} />);
    expect(screen.getByRole("link", { name: /task: Round 2 of 3/ })).toBeTruthy();
  });
});
