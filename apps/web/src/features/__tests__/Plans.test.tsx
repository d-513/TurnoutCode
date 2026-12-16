import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { PlanEntry, PlanStatus, SessionEvent, SessionPayload } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { currentPlans, fraction, planName, progress } from "../../lib/plans";
import { buildTimeline } from "../../lib/timeline";
import { block, event, mockFetch, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

const entries = (...e: [string, PlanStatus][]): PlanEntry[] => e.map(([content, status]) => ({ content, status }));
const plan = (e: PlanEntry[], plan_id = "plan", session_id: string | null = null): SessionPayload => ({ type: "plan", plan_id, session_id, entries: e });
const seq = (payloads: SessionPayload[]): SessionEvent[] => payloads.map((p, i) => event("b", i + 1, p));

const three = (done: number) => entries(...(["Read", "Write", "Test"] as const).map((c, i): [string, PlanStatus] => [c, i < done ? "completed" : i === done ? "in_progress" : "pending"]));

describe("task lists in events", () => {
  it("the latest event of a list is how it is now; a removed list is gone", () => {
    const events = seq([plan(three(0)), plan(three(1)), plan(three(1), "plan:toolu_1"), plan(three(0), "plan", "child")]);
    const lists = currentPlans(events);
    // The chat's own first.
    expect(lists.map((l) => l.key)).toEqual(["/plan", "child/plan", "/plan:toolu_1"]);
    expect(progress(lists[0].entries)).toEqual({ done: 1, total: 3, current: "Write" });
    expect(fraction(progress(lists[0].entries))).toBe("1/3");
    const removed = currentPlans([...events, event("b", 9, plan([]))]);
    expect(removed.map((l) => l.key)).not.toContain("/plan");
  });

  it("are named by whose they are", () => {
    expect(planName({ session: null, planId: "plan" })).toBe("Plan");
    expect(planName({ session: null, planId: "plan:t1" })).toBe("Subagent plan");
    expect(planName({ session: "c", planId: "plan" }, "Parser")).toBe("Parser plan");
  });

  it("each change is one item on the track, a removal none, a subagent's list is on its own track", () => {
    const events = seq([
      { type: "user_prompt", text: "Go", attachments: [] },
      plan(three(0)),
      { type: "tool_call", tool_call_id: "c", title: "Read a", status: "completed", raw: { kind: "read" } },
      plan(three(1)),
      {
        type: "subagent",
        session_id: "child",
        parent: null,
        title: "Helper",
        description: null,
        state: "running",
        stop_reason: null,
        error: null,
        prompt: null,
        result: null,
        can_cancel: false,
        harness: "claude_code",
      },
      plan(three(0), "plan", "child"),
      plan([]),
    ]);
    const items = buildTimeline(events);
    expect(items.map((i) => i.kind)).toEqual(["user", "plan", "tool", "plan", "subagent"]);
    const sub = items[4];
    expect(sub.kind === "subagent" && sub.inner.map((i) => i.kind)).toEqual(["plan"]);
    // The change inside is a change of the subagent.
    expect(sub.rev).toBe(6);
  });
});

function chat(payloads: SessionPayload[], o: Partial<ReturnType<typeof block>> = {}) {
  const running = o.status === "running";
  const b = block({ id: "b1", status: "completed", title: "Parser", work: running ? work("b1", 1) : null, ...o });
  mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [event("b1", 1, { type: "user_prompt", text: "Do it", attachments: [] }), ...payloads.map((p, i) => event("b1", i + 2, p))],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
  });
  render(<BlockView blockId="b1" tab="session" />);
}

describe("the task list in a chat", () => {
  it("is pinned above the message bar as one line with the entry that is being done, and opens into all entries", async () => {
    chat([plan(three(1)), plan(three(2))], { status: "running" });
    const panel = await screen.findByRole("region", { name: "Task list" });
    const line = within(panel).getByRole("button", { name: /Plan/ });
    expect(line.getAttribute("aria-expanded")).toBe("false");
    expect(line.textContent).toContain("2/3");
    expect(line.textContent).toContain("Test");
    // The entry that is being done has ink passing along it while the agent works.
    expect(line.querySelector(".shimmer")?.textContent).toBe("Test");
    expect(within(panel).queryByText("Read")).toBeNull();
    await userEvent.click(line);
    const items = within(panel).getAllByRole("listitem");
    expect(items.map((i) => i.getAttribute("data-status"))).toEqual(["completed", "completed", "in_progress"]);
    expect(items[2].querySelector(".shimmer")).toBeTruthy();
  });

  it("shows nothing when the agent has no list, and nothing moves when it is not at work", async () => {
    chat([{ type: "agent_msg", text: "Hello", harness: "claude_code" }]);
    await screen.findByText("Hello");
    expect(screen.queryByRole("region", { name: "Task list" })).toBeNull();
  });

  it("is also on the track, once per change, each opening into the list as it was then", async () => {
    chat([plan(three(0)), plan(three(1))]);
    const panel = await screen.findByRole("region", { name: "Task list" });
    expect(within(panel).getByRole("button", { name: /Plan/ }).textContent).toContain("1/3");
    const lines = (await screen.findAllByRole("button", { name: /^Plan: \d\/3/ })).filter((b) => !panel.contains(b));
    expect(lines.map((l) => l.textContent)).toEqual(["Plan: 0/3Read", "Plan: 1/3Write"]);
    await userEvent.click(lines[0]);
    // Opened it shows that list, not the current one.
    const open = screen.getAllByRole("listitem").filter((li) => li.hasAttribute("data-status"));
    expect(open.map((i) => i.getAttribute("data-status"))).toEqual(["in_progress", "pending", "pending"]);
  });

  it("keeps a subagent's list, which has no track of its own, as a second closed list", async () => {
    chat([plan(three(0)), plan(entries(["Dig", "in_progress"], ["Report", "pending"]), "plan:toolu_9")], { status: "running" });
    const panel = await screen.findByRole("region", { name: "Task list" });
    const buttons = within(panel).getAllByRole("button");
    expect(buttons.map((b) => b.getAttribute("aria-expanded"))).toEqual(["false", "false"]);
    expect(buttons[1].textContent).toContain("Subagent plan");
    expect(buttons[1].textContent).toContain("0/2");
  });

  it("falls back to the summary when the list itself was not loaded", async () => {
    chat([{ type: "agent_msg", text: "Hello", harness: "claude_code" }], { plan: { done: 3, total: 7, current: "Fix the build" }, status: "running" });
    const panel = await screen.findByRole("region", { name: "Task list" });
    expect(panel.textContent).toContain("3/7");
    expect(panel.textContent).toContain("Fix the build");
    expect(within(panel).queryByRole("button")).toBeNull();
  });
});
