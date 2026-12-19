import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CheckState, SessionPayload } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { checkQuote, took } from "../blocks/CheckRun";
import { drafts } from "../blocks/drafts";
import { BranchCheckMark, checkSummary, isOutdated } from "../graph/BranchCheck";
import { setToken } from "../../api/client";
import { handleServerEvent, resetAppStore } from "../../store/app";
import { applyChunk, settle } from "../../lib/live";
import { buildTimeline, withLive } from "../../lib/timeline";
import { block, callBody, event, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

const OUTPUT = Array.from({ length: 80 }, (_, i) => `line ${i + 1}`).join("\n") + "\nerror: 2 tests failed";

const check = (state: CheckState, o: Partial<Extract<SessionPayload, { type: "check" }>> = {}): SessionPayload => ({
  type: "check",
  check_id: "c1",
  command: "make test",
  state,
  exit_code: state === "passed" ? 0 : state === "failed" ? 2 : null,
  duration_ms: state === "running" ? 0 : 42_000,
  output: state === "running" ? "" : OUTPUT,
  commit: "0123456789abcdef",
  snapshot: null,
  ...o,
});

function setup(events: SessionPayload[]) {
  const b = block({ id: "b1", status: "completed", title: "Implement auth", work: null });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] }),
      event("b1", 2, { type: "agent_msg", text: "All tests pass.", harness: "claude_code" }),
      ...events.map((p, i) => event("b1", 3 + i, p)),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/prompt": (p) => event("b1", 9, { type: "user_prompt", text: (p as { text: string }).text, attachments: [] }),
  });
  return { b, fetch };
}

describe("the check after a turn", () => {
  it("is one item from start to end, with its output live in between, also after the turn", () => {
    const events = [event("b", 1, check("running"))];
    let live = applyChunk([], { block_id: "b", id: "c1", part: "check", at: 0, text: "running 3 tests" })!;
    const { items } = withLive(buildTimeline(events), live, events, null);
    expect(items).toMatchObject([{ kind: "check", live: "running 3 tests" }]);
    const done = [...events, event("b", 2, check("failed"))];
    live = settle(live, done[1]);
    expect(live).toEqual([]);
    expect(buildTimeline(done)).toMatchObject([{ kind: "check", ids: ["e-b-1", "e-b-2"], payload: { state: "failed" } }]);
  });

  it("shows a quiet stop and its output folded away", async () => {
    setup([check("running"), check("passed", { output: "ok" })]);
    render(<BlockView blockId="b1" tab="session" />);
    const stop = await screen.findByRole("group", { name: "Check passed: make test" });
    expect(stop.textContent).toContain("Check passedmake test42s");
    expect(within(stop).queryByText("ok")).toBeNull();
    await userEvent.click(within(stop).getByRole("button", { name: /Check passed/ }));
    expect(within(stop).getByText("ok")).toBeTruthy();
    expect(within(stop).queryByRole("button", { name: "Send to agent" })).toBeNull();
  });

  it("streams what a running check prints, folded away until opened", async () => {
    setup([check("running")]);
    render(<BlockView blockId="b1" tab="session" />);
    const stop = await screen.findByRole("group", { name: "Checking: make test" });
    act(() => handleServerEvent({ type: "live", chunk: { block_id: "b1", id: "c1", part: "check", at: 0, text: "compiling" } }));
    const line = within(stop).getByRole("button", { name: /Checking/ });
    expect(line.getAttribute("aria-expanded")).toBe("false");
    expect(within(stop).queryByText("compiling")).toBeNull();
    await userEvent.click(line);
    expect(await within(stop).findByText("compiling")).toBeTruthy();
    act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 4, check("failed")) }));
    expect(await screen.findByRole("group", { name: "Check failed: make test" })).toBeTruthy();
  });

  it("sends the end of a failed check to the agent as a quote", async () => {
    const { fetch } = setup([check("running"), check("failed")]);
    render(<BlockView blockId="b1" tab="session" />);
    const stop = await screen.findByRole("group", { name: "Check failed: make test" });
    await userEvent.click(within(stop).getByRole("button", { name: /Check failed/ }));
    expect(within(stop).getByText(/error: 2 tests failed/)).toBeTruthy();
    expect(within(stop).getByText("0123456")).toBeTruthy();
    await userEvent.click(within(stop).getByRole("button", { name: "Send to agent" }));
    const quoted = drafts.get().b1.quotes;
    expect(quoted).toHaveLength(1);
    expect(quoted[0].startsWith("The check failed: `make test` (exit code 2)\n\n```\nline 22\n")).toBe(true);
    expect(quoted[0].endsWith("line 80\nerror: 2 tests failed\n```")).toBe(true);
    expect(screen.getByRole("list", { name: "Quoted" })).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Prompt"), "Fix it{Enter}");
    await waitFor(() => expect((callBody(fetch, "POST /blocks/b1/prompt") as { text: string }).text).toMatch(/^> The check failed: `make test`[\s\S]*\n\nFix it$/));
  });

  it("says how long it took, and quotes output with backticks safely", () => {
    expect([took(4_200), took(65_000), took(600_000)]).toEqual(["4s", "1m 5s", "10m"]);
    const p = check("timed_out", { output: "a ``` b" }) as Extract<SessionPayload, { type: "check" }>;
    expect(checkQuote(p)).toBe("The check failed: `make test` (stopped after 42s)\n\n````\na ``` b\n````");
  });
});

describe("the check on the timeline", () => {
  const last = { state: "failed" as const, command: "make test", exit_code: 2, duration_ms: 1000, commit: "abc", dirty: false, block_id: "b1", finished_at: 5000 };
  const tip = { sha: "abc", subject: "s", body: "", author: "a", committed_at: 1, parents: [], on_origin: false };

  it("marks a branch passed or failed and opens the chat", () => {
    const failed = lane({ tip, check: { last, running_since: null } });
    render(<BranchCheckMark lane={failed} />);
    const link = screen.getByRole("link", { name: "Check failed" });
    expect(link.getAttribute("href")).toBe("#/blocks/b1");
    expect(link.className).toContain("text-err");
    expect(checkSummary(failed, 65_000)).toBe("check failed 1m ago");
  });

  it("is grey when the branch has moved on, and says so", () => {
    const moved = lane({ tip: { ...tip, sha: "def" }, check: { last: { ...last, state: "passed" }, running_since: null } });
    expect(isOutdated(moved)).toBe(true);
    render(<BranchCheckMark lane={moved} />);
    expect(screen.getByRole("link", { name: "Check passed" }).className).toContain("text-muted");
    expect(checkSummary(moved, 65_000)).toBe("check passed 1m ago on an earlier version");
    expect(checkSummary(lane({ check: { last: null, running_since: 5000 } }), 65_000)).toBe("check running since 1m ago");
  });
});
