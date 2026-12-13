import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, callBody, event, mockFetch, pick, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

function setup(overrides = {}) {
  const b = block({ id: "b1", status: "running", title: "Implement auth", ...overrides });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Add login" }),
      event("b1", 2, { type: "agent_msg", text: "On it.", harness: "claude_code" }),
      event("b1", 3, { type: "tool_call", tool_call_id: "t1", title: "edit src/auth.rs", status: "completed", raw: {} }),
      event("b1", 4, { type: "diff", files_changed: 1, lines_added: 12, lines_deleted: 0, stat: " src/auth.rs | 12 +", patch: "+fn login() {}" }),
      event("b1", 5, { type: "approval_req", request_id: "r1", title: "Run cargo test?", options: ["allow_once", "allow_always"] }),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/actions": (a) => ({ ...b, status: (a as { action: string }).action === "cancel" ? "failed" : b.status }),
    "POST /blocks/b1/prompt": (p) => event("b1", 6, { type: "user_prompt", text: (p as { text: string }).text }),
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
    expect(screen.getByText("edit src/auth.rs")).toBeTruthy();
    expect(screen.getByText(/src\/auth.rs \| 12/)).toBeTruthy();
    expect(screen.getByText("Run cargo test?")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: /allow_always/ }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "approve", request_id: "r1", choice: "allow_always" });

    // A realtime approval_res closes the gate.
    handleServerEvent({ type: "session_event_appended", event: event("b1", 6, { type: "approval_res", request_id: "r1", choice: "allow_always" }) });
    await waitFor(() => expect(screen.queryByRole("button", { name: /allow_once/ })).toBeNull());
  });

  it("settles and reopens the chat from the session header", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await userEvent.click(screen.getByRole("button", { name: "Settle" }));
    expect(isSettled("b1")).toBe(true);
    expect(screen.getByText("Settled")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Reopen" }));
    expect(isSettled("b1")).toBe(false);
    expect(screen.getByRole("button", { name: "Settle" })).toBeTruthy();
  });

  it("sends prompts from the composer", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await userEvent.type(screen.getByLabelText("Prompt"), "Also add logout{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "Also add logout" }));
    await waitFor(() => expect(appStore.get().events.b1.at(-1)?.seq).toBe(6));
    expect((screen.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("");
  });

  it("switching agent mid-session triggers a confirmed handoff", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    await pick("Agent", /^Codex/);
    await userEvent.click(screen.getByRole("button", { name: /Hand off to Codex/ }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "handoff", to: "codex" });
  });

  it("plan review offers Approve & continue / Split into branch steps", async () => {
    const { fetch } = setup({ kind: "plan", plan_mode: true, status: "completed" });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Plan ready for review")).toBeTruthy();
    await userEvent.click(await screen.findByRole("button", { name: /Split into branch steps/ }));
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({ action: "explode_to_graph" });
    expect(screen.getByRole("button", { name: /Approve & continue/ })).toBeTruthy();
  });

  it("session-level approval gate without a pending request", async () => {
    mockFetch({
      "GET /blocks/b1": () => ({ block: block({ id: "b1", kind: "merge", status: "needs_approval" }), dependencies: [] }),
      "GET /blocks/b1/events": () => [],
      "GET /projects": () => [],
      "GET /nodes": () => [],
    });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Waiting for approval")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Approve & merge/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: /Reject/ })).toBeTruthy();
  });

  it("preview tab points at the Hub reverse-proxy host", async () => {
    setup({ branch: "feat/Auth" });
    render(<BlockView blockId="b1" tab="preview" />);
    const frame = (await screen.findByTitle("Web preview")) as HTMLIFrameElement;
    expect(frame.src).toBe(`http://feat-auth.api.localhost${location.port ? `:${location.port}` : ""}/`);
  });
});
