import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { SessionEvent, SessionPayload, SubagentState } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { setToken } from "../../api/client";
import { handleServerEvent, resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { applyChunk, settle } from "../../lib/live";
import { buildTimeline, withLive, type ItemOf } from "../../lib/timeline";
import { block, callBody, event, mockFetch, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

type Sub = Extract<SessionPayload, { type: "subagent" }>;
const sub = (state: SubagentState, o: Partial<Sub> = {}): SessionPayload => ({
  type: "subagent",
  session_id: "child",
  parent: null,
  title: "Find the parser",
  description: "explore",
  state,
  stop_reason: state === "idle" ? "end_turn" : null,
  error: null,
  prompt: null,
  result: null,
  can_cancel: state === "running",
  harness: "claude_code",
  ...o,
});
const said = (text: string, session = "child"): SessionPayload => ({ type: "subagent_msg", session_id: session, text, harness: "claude_code" });
const used = (id: string, title: string, status = "completed", session = "child", raw: unknown = { kind: "read" }): SessionPayload => ({
  type: "subagent_tool",
  session_id: session,
  tool_call_id: id,
  title,
  status,
  raw,
});

const seq = (payloads: SessionPayload[]): SessionEvent[] => payloads.map((p, i) => event("b", i + 1, p));

describe("subagents on the timeline", () => {
  it("are one item, with their messages and calls on their own track", () => {
    const events = seq([
      { type: "user_prompt", text: "Where is the parser?", attachments: [] },
      { type: "agent_msg", text: "I'll look.", harness: "claude_code" },
      sub("running"),
      said("Looking in src."),
      used("c1", "Read src/lib.rs", "in_progress"),
      used("c1", "Read src/lib.rs", "completed"),
      sub("idle", { result: "It is in lib.rs." }),
      { type: "agent_msg", text: "Found it.", harness: "claude_code" },
    ]);
    const items = buildTimeline(events);
    // The chat's own messages never absorb the subagent's, and the subagent is where it began.
    expect(items.map((i) => i.kind)).toEqual(["user", "agent", "subagent", "agent"]);
    const [, first, s, last] = items;
    expect(first).toMatchObject({ payload: { text: "I'll look." } });
    expect(last).toMatchObject({ payload: { text: "Found it." } });
    expect(s).toMatchObject({
      kind: "subagent",
      ids: ["e-b-3", "e-b-7"],
      rev: 7,
      payload: { state: "idle", result: "It is in lib.rs." },
      inner: [
        { kind: "agent", payload: { text: "Looking in src." } },
        { kind: "tool", payload: { tool_call_id: "c1", status: "completed" } },
      ],
    });
  });

  it("nest subagents of subagents, and a change anywhere inside is a change of the whole", () => {
    const events = seq([
      sub("running"),
      sub("running", { session_id: "grandchild", parent: "child", title: "Read the tests" }),
      used("g1", "Read tests/a.rs", "completed", "grandchild"),
    ]);
    const [top] = buildTimeline(events);
    const [inner] = (top as ItemOf<"subagent">).inner as ItemOf<"subagent">[];
    expect(inner).toMatchObject({ kind: "subagent", payload: { session_id: "grandchild" }, inner: [{ kind: "tool" }] });
    expect(top.rev).toBe(3);
    // Unchanged items are the ones from before.
    const before = buildTimeline(events);
    expect(buildTimeline(events, before)[0]).toBe(before[0]);
    const more = [...events, event("b", 4, said("Done.", "grandchild"))];
    expect(buildTimeline(more, before)[0]).not.toBe(before[0]);
  });

  it("don't end the turn that is over, nor join the next text to the last", () => {
    const events = seq([
      { type: "user_prompt", text: "Go", attachments: [] },
      { type: "agent_msg", text: "Started it.", harness: "claude_code" },
      { type: "diff", files_changed: 0, lines_added: 0, lines_deleted: 0, stat: "", patch: null },
      sub("running"),
      said("hm"),
      sub("idle"),
      { type: "agent_msg", text: "It finished.", harness: "claude_code" },
    ]);
    expect(buildTimeline(events).map((i) => i.kind)).toEqual(["user", "agent", "subagent", "agent"]);
  });

  it("show what a subagent is writing right now on its own track, not the chat's", () => {
    const events = seq([{ type: "user_prompt", text: "Go", attachments: [] }, sub("running"), used("c1", "cargo test", "in_progress", "child", { kind: "execute" })]);
    let live = applyChunk([], { block_id: "b", id: "e-b-4", part: "text", at: 0, text: "Reading ", subagent: "child" })!;
    live = applyChunk(live, { block_id: "b", id: "e-b-4", part: "text", at: 8, text: "the file", subagent: "child" })!;
    live = applyChunk(live, { block_id: "b", id: "c1", part: "tool_output", at: 0, text: "running", subagent: "child" })!;
    const { items } = withLive(buildTimeline(events), live, events, work("b", 1));
    expect(items.map((i) => i.kind)).toEqual(["user", "subagent"]);
    const inner = (items[1] as ItemOf<"subagent">).inner;
    expect(inner).toMatchObject([{ kind: "tool", live: { output: "running" } }, { kind: "agent", id: "e-b-4", payload: { text: "Reading the file" } }]);
    // When it is stored, the live text is gone.
    const done = [...events, event("b", 4, said("Reading the file"))];
    expect(settle(live, done[3]).map((l) => l.id)).toEqual(["c1"]);
  });
});

function chat(events: SessionPayload[], status: "running" | "completed" = "completed") {
  const b = block({ id: "b1", status, title: "Parser", work: status === "running" ? work("b1", 1) : null });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [event("b1", 1, { type: "user_prompt", text: "Where is the parser?", attachments: [] }), ...events.map((p, i) => event("b1", i + 2, p))],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/actions": () => b,
  });
  render(<BlockView blockId="b1" tab="session" />);
  return fetch;
}

/** The line of the subagent, not its Stop button. */
const lineOf = async () => (await screen.findAllByRole("button", { name: /Find the parser/ })).find((b) => b.hasAttribute("aria-expanded"))!;

describe("a subagent in a chat", () => {
  it("is a closed line with its title, which opens into its own track", async () => {
    chat([
      sub("idle", { prompt: "Find where the parser lives", result: "It is in lib.rs." }),
      said("Looking in src."),
      used("c1", "Read src/lib.rs"),
      said("It is in lib.rs."),
    ]);
    const line = await lineOf();
    expect(line.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("Looking in src.")).toBeNull();
    await userEvent.click(line);
    expect(screen.getByText("Looking in src.")).toBeTruthy();
    expect(screen.getByText("Find where the parser lives")).toBeTruthy();
    // Its tool calls are drawn as the chat's are.
    expect(screen.getByText("src/lib.rs")).toBeTruthy();
    // Its result is its last message: not shown twice.
    expect(screen.getAllByText("It is in lib.rs.")).toHaveLength(1);
    // Nothing to press but the line itself: it can't be written to, and it is not running.
    expect(screen.queryByRole("button", { name: "Stop Find the parser" })).toBeNull();
  });

  it("says what it is doing, and can be stopped while it works", async () => {
    const fetch = chat([sub("running"), used("c1", "Read src/lib.rs", "in_progress")], "running");
    const line = await lineOf();
    expect(within(line).getByText("Reading src/lib.rs")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Stop Find the parser" }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "stop_subagent", session_id: "child" });
    // It is going; once it is, there is nothing to stop any more.
    act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 9, sub("idle", { stop_reason: "cancelled" })) }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop Find the parser" })).toBeNull());
    expect(screen.getByText("Stopped")).toBeTruthy();
  });

  it("says plainly that it failed, and why", async () => {
    chat([sub("idle", { stop_reason: "error", error: "rate limited" })]);
    const line = await lineOf();
    expect(within(line).getByText("Failed")).toBeTruthy();
    await userEvent.click(line);
    expect(screen.getByText("rate limited")).toBeTruthy();
  });

  it("says when it needs the user", async () => {
    chat([sub("requires_action")]);
    const line = await lineOf();
    expect(within(line).getByText("Needs you")).toBeTruthy();
  });
});
