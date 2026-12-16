import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { drafts } from "../blocks/drafts";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, event, mockFetch, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

/** A chat at work on its first message; `reason`: why the Hub says a message can't go now. */
function setup(can_steer: boolean | null, reason: string | null = null) {
  const b = block({ id: "b1", status: "running", title: "Parser", work: { ...work("b1"), can_steer } });
  return mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] }),
      event("b1", 2, { type: "agent_msg", text: "On it.", harness: "claude_code" }),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/prompt": (p) => event("b1", 3, { type: "user_prompt", text: (p as { text: string }).text, attachments: [] }),
    "POST /blocks/b1/messages/e-b1-3/steer": () => ({ delivered: reason === null, reason }),
  });
}

const wrote = () => act(() => handleServerEvent({ type: "session_event_appended", event: event("b1", 3, { type: "user_prompt", text: "Use sqlite", attachments: [] }) }));
const steers = (fetch: ReturnType<typeof setup>) => fetch.mock.calls.filter(([url, init]) => String(url).endsWith("/steer") && init?.method === "POST").length;

describe("Send now", () => {
  it("is offered on a waiting message when the agent takes messages while it works", async () => {
    const fetch = setup(true);
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    wrote();
    expect(await screen.findByText("Sent when Claude Code is done")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Send now" }));
    await waitFor(() => expect(steers(fetch)).toBe(1));
  });

  it("is not offered when the agent can't, or has not said", async () => {
    for (const can of [false, null]) {
      const fetch = setup(can);
      const { unmount } = render(<BlockView blockId="b1" tab="session" />);
      await screen.findByText("On it.");
      wrote();
      await screen.findByText("Sent when Claude Code is done");
      expect(screen.queryByRole("button", { name: "Send now" })).toBeNull();
      expect(steers(fetch)).toBe(0);
      unmount();
      resetAppStore();
    }
  });

  it("says why a message keeps waiting", async () => {
    setup(true, "The agent's turn is over. It gets it next.");
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    wrote();
    await userEvent.click(await screen.findByRole("button", { name: "Send now" }));
    await waitFor(() => expect(appStore.get().notices.map((n) => n.message)).toContain("The agent's turn is over. It gets it next."));
  });

  it("Ctrl+Enter sends a new message into the turn, Enter after it", async () => {
    const fetch = setup(true);
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("On it.");
    await userEvent.type(screen.getByRole("textbox", { name: "Prompt" }), "Use sqlite{Control>}{Enter}{/Control}");
    await waitFor(() => expect(steers(fetch)).toBe(1));
    await userEvent.type(screen.getByRole("textbox", { name: "Prompt" }), "and tests{Enter}");
    await waitFor(() => expect(fetch.mock.calls.filter(([u]) => String(u).endsWith("/prompt")).length).toBe(2));
    expect(steers(fetch)).toBe(1);
  });
});
