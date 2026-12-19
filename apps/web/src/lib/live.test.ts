import { describe, expect, it } from "vitest";
import type { LiveChunk, LivePart } from "../bindings";
import { applyChunk, settle } from "./live";
import { buildTimeline, withLive } from "./timeline";
import { event, work } from "../test/fixtures";

const chunk = (id: string, part: LivePart, at: number, text: string): LiveChunk => ({ block_id: "b", id, part, at, text });

describe("live text", () => {
  it("grows, survives overlaps with a reload and notices a missing beginning", () => {
    let items = applyChunk([], chunk("m", "text", 0, "Hi 👍"))!;
    expect(applyChunk(items, chunk("m", "text", 0, "Hi "))).toBe(items);
    items = applyChunk(items, chunk("m", "text", 3, "👍 there"))!;
    expect(items).toEqual([{ id: "m", part: "text", text: "Hi 👍 there" }]);
    expect(applyChunk(items, chunk("m", "text", 99, "x"))).toBeNull();
    expect(applyChunk([], chunk("m", "text", 4, "x"))).toBeNull();
  });

  it("forgets thoughts when something else comes, and finished items", () => {
    const items = applyChunk(applyChunk([], chunk("x", "thought", 0, "hm"))!, chunk("t", "tool_input", 0, "ls"))!;
    expect(items.map((i) => i.part)).toEqual(["tool_input"]);
    const call = (status: string) => event("b", 1, { type: "tool_call", tool_call_id: "t", title: "ls", status, raw: {} });
    expect(settle(items, call("pending"))).toBe(items);
    expect(settle(items, call("completed"))).toEqual([]);
  });

  it("is shown in its tool call and at the end of the conversation", () => {
    const events = [event("b", 1, { type: "tool_call", tool_call_id: "t", title: "Terminal", status: "pending", raw: {} })];
    const live = [
      { id: "t", part: "tool_input" as const, text: "git st" },
      { id: "e-b-1", part: "text" as const, text: "stored already" },
      { id: "m", part: "text" as const, text: "Let me" },
    ];
    const { items } = withLive(buildTimeline(events), live, events, work("b", 1, "codex"));
    expect(items).toMatchObject([
      { kind: "tool", live: { input: "git st" } },
      { kind: "agent", seq: 2, payload: { text: "Let me", harness: "codex" } },
    ]);
  });

  it("follows a command in the background after the turn, until its call ends", () => {
    const call = (status: string) => event("b", 1, { type: "tool_call", tool_call_id: "t", title: "npm run dev", status, raw: { kind: "execute" } });
    let live = applyChunk([], chunk("t", "tool_output", 0, "Command running in background"))!;
    live = applyChunk(live, chunk("t", "background", 0, ""))!;
    live = settle(live, call("background"));
    expect(live.map((l) => l.part)).toEqual(["background"]);
    live = applyChunk(live, chunk("t", "background", 0, "ready"))!;
    // Nobody is at work any more.
    const events = [call("background")];
    const { items } = withLive(buildTimeline(events), live, events, null);
    expect(items).toMatchObject([{ kind: "tool", live: { output: "ready" } }]);
    expect(settle(live, call("completed"))).toEqual([]);
  });

  it("stays above the messages that wait for the agent", () => {
    const say = (seq: number, text: string) => event("b", seq, { type: "user_prompt", text, attachments: [] });
    const told = (w: ReturnType<typeof work> | null, events = [say(1, "FIVE"), say(2, "SIX"), say(3, "SEVEN")]) => {
      const { items, waiting } = withLive(buildTimeline(events), [{ id: "m", part: "text", text: "5" }], events, w);
      return [items.map((i) => (i.payload as { text: string }).text).join(" "), waiting];
    };
    expect(told(work("b"))).toEqual(["FIVE 5 SIX SEVEN", 2]);
    expect(told(work("b", 3))).toEqual(["FIVE SIX SEVEN 5", 0]);
    expect(told(null)).toEqual(["FIVE SIX SEVEN", 0]);
    // It goes on with the text it had already written.
    expect(told(work("b"), [say(1, "FIVE"), say(2, "SIX"), event("b", 3, { type: "agent_msg", text: "4+1=", harness: "claude_code" })])).toEqual(["FIVE 4+1=5 SIX", 1]);
  });
});
