import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { moveWarnings } from "../blocks/MoveControls";
import { waitReason } from "../blocks/Composer";
import { drafts } from "../blocks/drafts";
import { elapsed } from "../../lib/format";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, callBody, event, handoff, lane, mockFetch, node, pick, project, work, chooseRun } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

function setup(overrides = {}, pins: string[] = []) {
  const b = block({ id: "b1", status: "running", title: "Implement auth", work: work("b1"), ...overrides });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] }),
      event("b1", 2, { type: "agent_msg", text: "On it.", harness: "claude_code" }),
      event("b1", 3, { type: "tool_call", tool_call_id: "t1", title: "edit src/auth.rs", status: "completed", raw: {} }),
      event("b1", 4, { type: "diff", files_changed: 1, lines_added: 12, lines_deleted: 0, stat: " src/auth.rs | 12 +", patch: "+fn login() {}" }),
      event("b1", 5, { type: "approval_req", request_id: "r1", title: "Run cargo test?", options: [
        { id: "once", name: "Yes", kind: "allow_once" },
        { id: "always", name: "Yes, and don't ask again", kind: "allow_always" },
        { id: "no", name: "No", kind: "reject_once" },
      ] }),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/actions": (a) => ({ ...b, status: (a as { action: string }).action === "cancel" ? "failed" : b.status }),
    "POST /blocks/b1/prompt": (p) => event("b1", 6, { type: "user_prompt", text: (p as { text: string }).text, attachments: [] }),
    "PATCH /blocks/b1": (p) => ({ ...b, ...(p as object) }),
  });
  return { b, fetch };
}

describe("BlockView", () => {
  it("renders the live session stream and resolves an approval", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Add login")).toBeTruthy();
    expect(screen.getByText("On it.")).toBeTruthy();
    // A tool call is one line: what was done, to what.
    expect(screen.getByRole("button", { name: /Edited src\/auth.rs/ })).toBeTruthy();
    // What a turn changed is on the Code page.
    expect(screen.queryByText(/src\/auth.rs \| 12/)).toBeNull();
    expect(screen.getByText("Run cargo test?")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Yes, and don't ask again" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "approve", request_id: "r1", choice: "always" });

    // A realtime approval_res closes the gate.
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "approval_res", request_id: "r1", choice: "always" }) });
    await waitFor(() => expect(screen.queryByRole("button", { name: "Yes" })).toBeNull());
  });

  it("offers the agent's own answers once, safest first", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    const gate = within(await screen.findByRole("group", { name: "Needs you" }));
    expect(gate.getAllByRole("button").map((b) => b.textContent)).toEqual(["Yes", "Yes, and don't ask again", "No"]);
    await userEvent.click(gate.getByRole("button", { name: "No" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "approve", request_id: "r1", choice: "no" });
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "approval_res", request_id: "r1", choice: "no" }) });
    expect(await screen.findByText("Rejected")).toBeTruthy();
  });

  it("asks the agent's question with its choices and the user's own words", async () => {
    const b = block({ id: "b1", status: "needs_approval", title: "Plan", work: work("b1") });
    const fetch = mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
      "GET /blocks/b1/events": () => [
        event("b1", 1, { type: "user_prompt", text: "Plan the storage", attachments: [] }),
        event("b1", 2, {
          type: "question",
          request_id: "q1",
          message: "Please answer the following questions.",
          url: null,
          answer_later: false,
          fields: [
            {
              id: "question_0",
              title: "Database",
              description: "Which database?",
              required: false,
              input: { type: "choice", multiple: false, default: [], other: "question_0_custom", options: [
                { value: "Postgres", label: "Postgres", description: "Relational, a server" },
                { value: "SQLite", label: "SQLite", description: null },
              ] },
            },
            { id: "question_1", title: "Extras", description: "Which extras?", required: false, input: { type: "choice", multiple: true, default: [], other: null, options: [
              { value: "Auth", label: "Auth" },
              { value: "Search", label: "Search" },
            ] } },
          ],
        }),
      ],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "POST /blocks/b1/actions": () => ({ ...b, status: "running" }),
    });
    render(<BlockView blockId="b1" tab="session" />);
    const gate = within(await screen.findByRole("group", { name: "Needs you" }));
    expect(gate.getByText("Please answer the following questions.")).toBeTruthy();
    expect(gate.getByText("Relational, a server")).toBeTruthy();
    await userEvent.click(gate.getByRole("radio", { name: "SQLite" }));
    await userEvent.type(gate.getByRole("textbox", { name: "Other answer to Database" }), "in WAL mode");
    await userEvent.click(gate.getByRole("checkbox", { name: "Search" }));
    await userEvent.click(gate.getByRole("button", { name: "Answer" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({
      action: "answer",
      request_id: "q1",
      answer: { action: "accept", values: { question_0: "SQLite", question_0_custom: "in WAL mode", question_1: ["Search"] } },
    });
    handleServerEvent({
      type: "session_event_appended",
      event: event("b1", 3, { type: "answer", request_id: "q1", note: null, answer: { action: "accept", values: { question_0: "SQLite", question_0_custom: "in WAL mode", question_1: ["Search"] } } }),
    });
    expect(await screen.findByText("You answered: SQLite, in WAL mode; Search")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Answer" })).toBeNull();
  });

  it("lets the user skip a question, and says when nobody waits for it any more", async () => {
    const b = block({ id: "b1", status: "needs_approval", title: "Ask", work: work("b1") });
    const q = (id: string, n: number) =>
      event("b1", n, { type: "question", request_id: id, message: "Which port?", url: null, answer_later: true, fields: [{ id: "q1", required: true, input: { type: "text" } }] });
    const fetch = mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
      "GET /blocks/b1/events": () => [
        q("a", 1),
        event("b1", 2, { type: "answer", request_id: "a", note: "The agent stopped waiting for an answer.", answer: { action: "cancel", values: {} } }),
        q("b", 3),
      ],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "POST /blocks/b1/actions": () => b,
    });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("The agent stopped waiting for an answer.")).toBeTruthy();
    const gate = within(await screen.findByRole("group", { name: "Needs you" }));
    // A required answer is asked for before anything is sent.
    await userEvent.click(gate.getByRole("button", { name: "Answer" }));
    expect(gate.getByText("Needs an answer")).toBeTruthy();
    expect(fetch.mock.calls.some(([u]) => String(u).includes("/actions"))).toBe(false);
    await userEvent.click(gate.getByRole("button", { name: "Skip" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "answer", request_id: "b", answer: { action: "decline", values: {} } });
  });

  it("renders replies as Markdown without loading or running anything in them", async () => {
    setup();
    const { container } = render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    const text = "\n\n- [x] **Shipped** [docs](https://example.com) [file](src/a.ts:1) ![pic](https://example.com/p.png) <img src=x>";
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "agent_msg", text, harness: "claude_code" }) });
    expect((await screen.findByText("Shipped")).tagName).toBe("STRONG");
    expect(screen.getByRole("link", { name: "docs" }).getAttribute("href")).toBe("https://example.com");
    expect(screen.queryByRole("link", { name: "file" })).toBeNull();
    expect(container.querySelector("img")).toBeNull();
  });

  it("says how long the agent has been working", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Working")).toBeTruthy();
    expect([elapsed(-5), elapsed(59_000), elapsed(84_000), elapsed(3_720_000)]).toEqual(["0s", "59s", "1m 24s", "1h 2m"]);
  });

  it("shows a command while it is being written, and its output when opened", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "tool_call", tool_call_id: "t2", title: "", status: "pending", raw: { kind: "execute" } }) });
    const live = (part: "tool_input" | "tool_output" | "text", at: number, text: string, id = "t2") =>
      handleServerEvent({ type: "live", chunk: { block_id: "b1", id, part, at, text } });
    live("tool_input", 0, "git st");
    expect(await screen.findByText("git st")).toBeTruthy();
    live("tool_input", 6, "atus");
    live("tool_output", 0, "On branch main");
    expect(await screen.findByText("git status")).toBeTruthy();
    expect(screen.queryByText("On branch main")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /git status/ }));
    expect(screen.getByText("On branch main")).toBeTruthy();
    live("text", 0, "Nothing to", "m1");
    expect(await screen.findByText("Nothing to")).toBeTruthy();
  });

  it("keeps what the agent thinks folded away until opened", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    handleServerEvent({ type: "live", chunk: { block_id: "b1", id: "x1", part: "thought", at: 0, text: "Maybe the session cookie" } });
    const thinking = await screen.findByRole("button", { name: /Thinking/ });
    expect(thinking.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("Maybe the session cookie")).toBeNull();
    await userEvent.click(thinking);
    expect(screen.getByText("Maybe the session cookie")).toBeTruthy();
  });

  it("settles and reopens the chat from the session header", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    // One mark, no words: held down while the chat is settled.
    const mark = screen.getByRole("button", { name: "Settle chat" });
    expect(mark.textContent).toBe("");
    expect(mark.getAttribute("aria-pressed")).toBe("false");
    await userEvent.click(mark);
    expect(isSettled("b1")).toBe(true);
    expect(screen.getByRole("button", { name: "Bring back" }).getAttribute("aria-pressed")).toBe("true");
    await userEvent.click(screen.getByRole("button", { name: "Bring back" }));
    expect(isSettled("b1")).toBe(false);
    expect(screen.getByRole("button", { name: "Settle chat" })).toBeTruthy();
  });

  it("pins and unpins the chat from the session header", async () => {
    const { b, fetch } = setup();
    const was = fetch.getMockImplementation()!;
    fetch.mockImplementation(async (url, init) => {
      if (String(url).endsWith("/blocks/b1") && init?.method === "PATCH") {
        const body = JSON.parse(String(init.body)) as { pinned?: boolean };
        return new Response(JSON.stringify({ ...b, pinned_at: body.pinned ? 12345 : null }), { headers: { "Content-Type": "application/json" } });
      }
      return was(url, init);
    });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    const pin = screen.getByRole("button", { name: "Pin chat" });
    expect(pin.getAttribute("aria-pressed")).toBe("false");
    await userEvent.click(pin);
    await waitFor(() => expect(callBody(fetch, "PATCH /blocks/b1")).toEqual({ pinned: true }));
    expect(screen.getByRole("button", { name: "Unpin chat" }).getAttribute("aria-pressed")).toBe("true");
    await userEvent.click(screen.getByRole("button", { name: "Unpin chat" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Pin chat" }).getAttribute("aria-pressed")).toBe("false"));
  });

  it("sends prompts from the composer", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await userEvent.type(screen.getByLabelText("Prompt"), "Also add logout{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "Also add logout", attachments: [] }));
    await waitFor(() => expect(appStore.get().events.b1.at(-1)?.seq).toBe(6));
    expect((screen.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("");
  });

  it("switches agent at once, also while one is working", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await chooseRun("Agent", /^Codex/);
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(callBody(fetch, "PATCH /blocks/b1")).toEqual({ harness: "codex" });
    // Until that message, the first one goes on and is named as such.
    expect(await screen.findByPlaceholderText("Your next message goes to Codex")).toBeTruthy();
    handleServerEvent({ type: "live", chunk: { block_id: "b1", id: "m1", part: "text", at: 0, text: "Still here" } });
    expect(await screen.findByText("Still here")).toBeTruthy();
    expect(screen.queryByText("Codex", { selector: "li span" })).toBeNull();
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, handoff("claude_code", "codex")) });
    expect(await screen.findByText("Codex took over")).toBeTruthy();
  });

  it("changes the effort directly in the bar, back to the agent's default too", async () => {
    const { fetch } = setup({ effort: "high" });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    expect(screen.getByRole("button", { name: "Effort: High" })).toBeTruthy();
    await pick("Effort", /^Default effort/);
    expect(callBody(fetch, "PATCH /blocks/b1")).toEqual({ effort: null });
  });

  it("moves to another branch from its menu: at once when nothing is at stake, else it asks before stopping the agent", async () => {
    const graph = { project_id: "p1", lanes: [lane(), lane({ branch: "feat/x" })], dependencies: [], branches: ["main", "feat/x"] };
    const open = async (status: "completed" | "running") => {
      const { fetch } = setup({ status });
      render(<BlockView blockId="b1" tab="session" />);
      await screen.findByText("Add login");
      act(() => appStore.set((s) => ({ ...s, graphs: { p1: graph } })));
      await userEvent.click(screen.getByRole("button", { name: "Session actions" }));
      await userEvent.click(screen.getByRole("menuitem", { name: /Move to another branch/ }));
      await pick("Branch", /^feat\/x/);
      return fetch;
    };
    const move = { action: "move", branch: "feat/x", new_from: null, with_changes: false, node_id: null };
    let fetch = await open("completed");
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual(move);
    cleanup();
    resetAppStore();
    fetch = await open("running");
    expect(screen.getByText(/The agent is stopped/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Switch branch" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual(move);
  });

  it("has no bar of its own: the facts are in the top bar, the node in the message bar", async () => {
    const graph = { project_id: "p1", lanes: [lane({ dirty: { files: 1, synced_at: 1, node_name: "laptop", node_online: true, unfinished: null } })], dependencies: [], branches: ["main"] };
    setup({ status: "completed", files_changed: 6, lines_added: 411, lines_deleted: 0 });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    act(() => appStore.set((s) => ({ ...s, graphs: { p1: graph } })));
    // What changed, in full.
    const facts = screen.getByTestId("chat-facts");
    expect(facts.textContent).toContain("6 files +411 −0");
    expect(await within(facts).findByText(/1 uncommitted/)).toBeTruthy();
    // The node is in the message bar.
    const bar = document.querySelector("[data-message-bar]")!;
    expect(within(bar as HTMLElement).getByRole("button", { name: /^Node: / })).toBeTruthy();
  });

  it("says what a move costs", () => {
    const b = block({ status: "completed", permission_mode: "bypass" });
    const to = node({ name: "laptop" });
    const move = { with_changes: false, node_id: to.id };
    expect(moveWarnings({ block: { ...b, permission_mode: "auto" }, move, from: node(), to })).toEqual([]);
    expect(moveWarnings({ block: b, move, from: node({ isolation_tier: "sandboxed", status: "offline" }), to })).toHaveLength(2);
    const dirty = { files: 3, synced_at: 1, node_name: "laptop", node_online: true };
    expect(moveWarnings({ block: b, move: { branch: "x", with_changes: false }, dirty })[0]).toMatch(/^3 uncommitted files stay on main/);
    expect(moveWarnings({ block: b, move: { branch: "x", new_from: "main", with_changes: true }, dirty })).toEqual([]);
  });

  it("a written plan is a result with its next move: Build this plan, chosen with one click", async () => {
    const { fetch } = setup({ status: "completed" });
    const was = fetch.getMockImplementation()!;
    const events = [
      event("b1", 1, { type: "user_prompt", text: "Plan auth", attachments: [], step: "plan" }),
      event("b1", 2, { type: "step_brief", input: { plan: null, base: null, problems: [] }, brief: "Plan this with me." }),
      event("b1", 3, { type: "artifact", path: "plans/auth.md", deleted: false }),
      event("b1", 4, { type: "agent_msg", text: "Plan written.", harness: "claude_code" }),
    ];
    fetch.mockImplementation(async (url, init) => (/\/events/.test(String(url)) ? new Response(JSON.stringify(events), { headers: { "Content-Type": "application/json" } }) : was(url, init)));
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Plan written.")).toBeTruthy();
    // The message shows the user's words under the step; what the agent was told is closed.
    expect(screen.getByText("Plan", { selector: "span" })).toBeTruthy();
    expect(screen.queryByText("Plan this with me.")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "What the agent was told" }));
    expect(screen.getByText("Plan this with me.")).toBeTruthy();
    expect(screen.getByText("Plan: auth.md")).toBeTruthy();
    // On the result and, while the bar is empty, in the bar.
    const moves = screen.getAllByRole("button", { name: "Build this plan" });
    expect(moves).toHaveLength(2);
    await userEvent.click(moves[0]);
    expect(screen.getByRole("group", { name: "Build step" })).toBeTruthy();
    expect(screen.queryAllByRole("button", { name: "Build this plan" })).toHaveLength(1);
    await userEvent.type(screen.getByLabelText("Prompt"), "{Enter}");
    await waitFor(() =>
      expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({
        text: "",
        attachments: [],
        step: "build",
        step_input: { plan: "plans/auth.md", base: null, problems: [] },
      }),
    );
  });

  it("a review's problems go back as a Fix, word for word", async () => {
    const { fetch } = setup({ status: "completed" });
    const was = fetch.getMockImplementation()!;
    const events = [
      event("b1", 1, { type: "user_prompt", text: "", attachments: ["plans/auth.md"], step: "review" }),
      event("b1", 2, { type: "step_brief", input: { plan: "plans/auth.md", base: "main", problems: [] }, brief: "Review the changes." }),
      event("b1", 3, { type: "verdict", ok: false, problems: ["No test for logout"] }),
    ];
    fetch.mockImplementation(async (url, init) => (/\/events/.test(String(url)) ? new Response(JSON.stringify(events), { headers: { "Content-Type": "application/json" } }) : was(url, init)));
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Review: 1 problem")).toBeTruthy();
    expect(screen.getByText("No test for logout")).toBeTruthy();
    expect(screen.getByText(", since main")).toBeTruthy();
    // Typing leaves the offer be: it is gone from the bar, the result keeps it.
    await userEvent.type(screen.getByLabelText("Prompt"), "x");
    expect(screen.getAllByRole("button", { name: "Fix the problem" })).toHaveLength(1);
    await userEvent.clear(screen.getByLabelText("Prompt"));
    await userEvent.click(screen.getAllByRole("button", { name: "Fix the problem" })[0]);
    expect(screen.getByRole("group", { name: "Fix step" }).textContent).toContain("the problem the review found");
    await userEvent.type(screen.getByLabelText("Prompt"), "{Enter}");
    await waitFor(() =>
      expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({
        text: "",
        attachments: [],
        step: "build",
        step_input: { plan: "plans/auth.md", base: null, problems: ["No test for logout"] },
      }),
    );
  });

  it("session-level approval gate without a pending request", async () => {
    mockFetch({
      "GET /blocks/b1": () => ({ block: block({ id: "b1", reconciling: true, status: "needs_approval" }), dependencies: [], live: [], pins: [] }),
      "GET /blocks/b1/events": () => [],
      "GET /projects": () => [],
      "GET /nodes": () => [],
    });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByRole("group", { name: "Needs you" })).toBeTruthy();
    expect(screen.getByRole("button", { name: /Approve and merge/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: /Reject/ })).toBeTruthy();
  });
});

describe("message bar", () => {
  const open = async (status: string, events: unknown[] | null = null) => {
    const { fetch, b } = setup({ status });
    if (events) {
      const was = fetch.getMockImplementation()!;
      fetch.mockImplementation(async (url, init) => (/\/events/.test(String(url)) ? new Response(JSON.stringify(events), { headers: { "Content-Type": "application/json" } }) : was(url, init)));
    }
    render(<BlockView blockId="b1" tab="session" />);
    const bar = await screen.findByLabelText("Prompt");
    return { fetch, b, bar, button: (name: RegExp | string) => screen.queryByRole("button", { name }) };
  };
  const done = [event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] })];

  it("stops, and still sends, while the agent works", async () => {
    const { fetch, bar, button } = await open("running", done);
    expect(button(/^Send/)).toBeNull();
    await userEvent.type(bar, "And logout");
    expect(button(/^Send/)).toBeTruthy();
    await userEvent.click(button(/^Stop/)!);
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "cancel" });
    expect((bar as HTMLTextAreaElement).value).toBe("And logout");
  });

  it("stops on the second Escape only", async () => {
    const { fetch, bar, button } = await open("running", done);
    await userEvent.type(bar, "{Escape}");
    expect(button("Esc again to stop")).toBeTruthy();
    expect(() => callBody(fetch, "POST /blocks/b1/actions")).toThrow();
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "cancel" }));
  });

  it("retries a failed chat, but not on an empty Enter", async () => {
    const { fetch, bar, button } = await open("failed", done);
    await userEvent.type(bar, "{Enter}");
    expect(() => callBody(fetch, "POST /blocks/b1/actions")).toThrow();
    await userEvent.type(bar, "x");
    expect(button("Retry")).toBeNull();
    await userEvent.clear(bar);
    await userEvent.click(button("Retry")!);
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "run" });
  });

  it("starts a planned chat with what is in it", async () => {
    const { fetch, bar, button } = await open("planned", []);
    await userEvent.type(bar, "Use OAuth");
    await userEvent.click(button("Start")!);
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "run" }));
    expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "Use OAuth", attachments: [] });
  });

  it("says what a chat waits for", () => {
    const b = block({ status: "queued_for_lease", branch: "feat/x" });
    const here = node({ id: "n1", name: "laptop" });
    const there = node({ id: "n2", name: "server" });
    const lease = { project_id: "p1", branch: "feat/x", holder_node_id: "n2", lease_epoch: 1, active_count: 1, latest_seq: 1, updated_at: 1 };
    const why = (o: { lease?: typeof lease; nodes?: (typeof here)[]; block?: typeof b }) => waitReason({ block: b, dependencies: [], ...o }, o.nodes ?? [here, there], new Map([["a", "Schema"]]));
    expect(why({ lease })).toEqual({ text: "Waiting for the chat that works on feat/x on server", unlock: true });
    expect(why({ lease, nodes: [here, { ...there, status: "offline" }] })).toEqual({ text: "Waiting for server, which has feat/x and is offline", unlock: true });
    expect(why({ nodes: [{ ...here, status: "offline" }] }).text).toMatch(/none that runs chats is online/);
    expect(why({ block: { ...b, target_node_id: "n1" }, nodes: [{ ...here, status: "offline" }] }).text).toBe("Waiting for laptop, which is offline");
    expect(why({ block: { ...b, harness: "antigravity" } }).text).toMatch(/a node with Antigravity/);
    expect(waitReason({ block: { ...b, status: "blocked" }, dependencies: [{ parent_block_id: "a", child_block_id: b.id, require_approval: false }] }, [], new Map([["a", "Schema"]])).text).toBe("Starts after “Schema”");
  });
});

describe("messages", () => {
  const menu = async (text: string, item: string) => {
    const li = (await screen.findByText(text)).closest("li")!;
    await userEvent.click(within(li).getByRole("button", { name: "Message actions" }));
    await userEvent.click(screen.getByRole("menuitem", { name: item }));
  };

  it("shows its actions beside a message under the pointer", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    const names = () => [...screen.getByTestId("message-row").querySelectorAll("button")].map((b) => b.getAttribute("aria-label"));
    const hover = (text: string) => fireEvent.pointerEnter(screen.getByText(text).closest("li")!, { pointerType: "mouse" });
    await screen.findByText("Add login");
    hover("Add login");
    expect(names()).toEqual(["Copy", "Quote", "Pin", "Edit", "Delete"]);
    fireEvent.pointerLeave(screen.getByText("Add login").closest("li")!);
    hover("On it.");
    expect(names()).toEqual(["Copy", "Quote", "Pin"]);
  });

  it("copies the text as it was written", async () => {
    setup();
    const write = vi.fn(async () => {});
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "agent_msg", text: "Use **this**:\n\n```sh\nls\n```", harness: "claude_code" }) }));
    await userEvent.click(within((await screen.findByText("this")).closest("li")!).getByRole("button", { name: "Message actions" }));
    Object.defineProperty(navigator, "clipboard", { value: { writeText: write }, configurable: true });
    await userEvent.click(screen.getByRole("menuitem", { name: "Copy" }));
    expect(write).toHaveBeenCalledWith("Use **this**:\n\n```sh\nls\n```");
    expect(screen.getByText("sh")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Copy code" }));
    expect(write).toHaveBeenCalledWith("ls");
  });

  it("puts what the agent still says before the messages that wait for it", async () => {
    const six = event("b1", 6, { type: "user_prompt", text: "SIX", attachments: [] });
    const late = event("b1", 7, { type: "agent_msg", text: "Still at", harness: "claude_code" });
    const order = () => [...screen.getByRole("list").children].map((li) => /Add login|Still at.*|Working|SIX/.exec(li.textContent ?? "")?.[0]).filter(Boolean);
    const { b } = setup({ harness: "codex" });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    act(() => {
      handleServerEvent({ type: "session_event_appended", event: six });
      handleServerEvent({ type: "session_event_appended", event: late });
      handleServerEvent({ type: "live", chunk: { block_id: "b1", id: "m1", part: "text", at: 0, text: " your first" } });
    });
    const want = ["Add login", "Still at your first", "Working", "SIX"];
    await waitFor(() => expect(order()).toEqual(want));
    expect(screen.getByText("Sent to Codex when Claude Code is done")).toBeTruthy();

    // The same for whoever opens the page now.
    cleanup();
    resetAppStore();
    const { fetch } = setup({ harness: "codex" });
    const was = fetch.getMockImplementation()!;
    fetch.mockImplementation(async (url, init) => {
      const r = await was(url, init);
      const path = String(url);
      if (!path.includes("/blocks/b1")) return r;
      const d = await r.json();
      return new Response(JSON.stringify(path.includes("/events") ? [...d, six, late] : { ...d, live: [{ id: "m1", part: "text", text: " your first" }] }), { headers: { "Content-Type": "application/json" } });
    });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("SIX");
    await waitFor(() => expect(order()).toEqual(want));

    // It can go without stopping anybody, the one being answered can't.
    await menu("SIX", "Delete");
    expect(screen.getByRole("group", { name: "Delete message" }).textContent).toContain("Delete this message? It hasn't been sent yet.");
    await userEvent.keyboard("{Escape}");
    await menu("Add login", "Delete");
    expect(screen.getByRole("group", { name: "Delete message" }).textContent).toContain("The agent stops.");
    await userEvent.keyboard("{Escape}");

    // Being changed when its turn comes: the text is still there, but now somebody is on it.
    await menu("SIX", "Edit");
    await userEvent.type(screen.getByLabelText("Edit message"), "TEEN");
    act(() => handleServerEvent({ type: "block_upserted", block: { ...b, harness: "codex", work: work("b1", 6, "codex") } }));
    expect((screen.getByLabelText("Edit message") as HTMLTextAreaElement).value).toBe("SIXTEEN");
    expect(screen.getByText(/The agent stops/)).toBeTruthy();
    expect(screen.queryByText(/Sent to Codex/)).toBeNull();
  });

  it("edits a message in place and drops what came after it", async () => {
    const { fetch, b } = setup();
    const was = fetch.getMockImplementation()!;
    fetch.mockImplementation(async (url, init) => {
      const path = String(url);
      const gone = fetch.mock.calls.some(([u]) => String(u).endsWith("/rewind"));
      const json = (d: unknown) => new Response(JSON.stringify(d), { headers: { "Content-Type": "application/json" } });
      if (path.endsWith("/rewind")) return json({ ...b, status: "running" });
      if (gone && /\/events/.test(path)) return json([]);
      return was(url, init);
    });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await userEvent.type(screen.getByLabelText("Prompt"), "{ArrowUp}");
    const field = screen.getByLabelText("Edit message") as HTMLTextAreaElement;
    expect(field.value).toBe("Add login");
    // Dictation works while editing, too.
    expect(screen.getAllByRole("button", { name: /Dictate/ })).toHaveLength(2); // the bar's and the edit's
    expect(screen.getByText(/Everything after this message goes.*Files stay as they are/)).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByLabelText("Edit message")).toBeNull();

    await menu("Add login", "Edit");
    await userEvent.type(screen.getByLabelText("Edit message"), " with OAuth{Enter}");
    expect(callBody(fetch, "POST /blocks/b1/rewind")).toEqual({ event_id: "e-b1-1", text: "Add login with OAuth", attachments: [], restore_files: false });
    await waitFor(() => expect(screen.queryByText("On it.")).toBeNull());
    expect(screen.queryByLabelText("Edit message")).toBeNull();
  });

  it("asks before it deletes", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await menu("Add login", "Delete");
    expect(() => callBody(fetch, "POST /blocks/b1/rewind")).toThrow();
    await userEvent.click(within(screen.getByRole("group", { name: "Delete message" })).getByRole("button", { name: "Delete" }));
    expect(callBody(fetch, "POST /blocks/b1/rewind")).toEqual({ event_id: "e-b1-1", text: null, restore_files: false });
  });

  it("pins a message, lists it and unpins it", async () => {
    const { fetch } = setup();
    const was = fetch.getMockImplementation()!;
    fetch.mockImplementation(async (url, init) =>
      String(url).includes("/pins/") ? new Response(JSON.stringify(init?.method === "PUT" ? ["e-b1-2"] : []), { headers: { "Content-Type": "application/json" } }) : was(url, init),
    );
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    expect(screen.queryByRole("navigation", { name: "Pinned messages" })).toBeNull();
    await menu("On it.", "Pin");
    expect(fetch.mock.calls.some(([u, i]) => String(u).endsWith("/blocks/b1/pins/e-b1-2") && i?.method === "PUT")).toBe(true);
    const pins = within(await screen.findByRole("navigation", { name: "Pinned messages" }));
    expect(pins.getByRole("button", { name: /^Agent:\s*On it\.$/ })).toBeTruthy();
    await userEvent.click(pins.getByRole("button", { name: "Unpin" }));
    await waitFor(() => expect(screen.queryByRole("navigation", { name: "Pinned messages" })).toBeNull());
  });

  it("quotes into the message bar, and shows quotes as quotes", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await menu("Add login", "Quote");
    await menu("On it.", "Quote");
    const quotes = within(screen.getByRole("list", { name: "Quoted" }));
    await userEvent.click(quotes.getAllByRole("button", { name: "Remove quote" })[0]);
    await userEvent.type(screen.getByLabelText("Prompt"), "Sure?{Enter}");
    expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "> On it.\n\nSure?", attachments: [] });
    await waitFor(() => expect(screen.queryByRole("list", { name: "Quoted" })).toBeNull());
    act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 7, { type: "user_prompt", text: "> On it.\n\nReally?", attachments: [] }) }));
    expect((await screen.findByText("Really?")).closest("li")!.querySelector("blockquote")!.textContent).toBe("On it.");
  });

  it("typesets formulas and leaves prices alone", async () => {
    setup();
    const { container } = render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    const text = "\n\nAt $5 or $10, \\(x^2\\) and\n\n\\[\n\\frac{a}{b}\n\\]\n\n`$HOME$`";
    act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "agent_msg", text, harness: "claude_code" }) }));
    await waitFor(() => expect(container.querySelectorAll(".katex")).toHaveLength(2), { timeout: 5000 });
    expect(container.querySelectorAll(".katex-display")).toHaveLength(1);
    expect(screen.getByText(/At \$5 or \$10,/)).toBeTruthy();
    expect(screen.getByText("$HOME$").tagName).toBe("CODE");
  });
});
