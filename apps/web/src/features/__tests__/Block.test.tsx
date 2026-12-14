import { beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { moveWarnings } from "../blocks/MoveControls";
import { elapsed } from "../blocks/EventStream";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, callBody, event, lane, mockFetch, node, pick, project } from "../../test/fixtures";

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

  it("says how long the agent has been working, without a spinner", async () => {
    setup();
    const { container } = render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText("Working")).toBeTruthy();
    expect(container.querySelector(".animate-spin")).toBeNull();
    expect([elapsed(-5), elapsed(59_000), elapsed(84_000), elapsed(3_720_000)]).toEqual(["0s", "59s", "1m 24s", "1h 2m"]);
  });

  it("shows a command and its output while they are being written", async () => {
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
    expect(screen.getByText("On branch main")).toBeTruthy();
    live("text", 0, "Nothing to", "m1");
    expect(await screen.findByText("Nothing to")).toBeTruthy();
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

  it("changes the effort, back to the agent's default too", async () => {
    const { fetch } = setup({ effort: "high" });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Add login");
    expect(screen.getByRole("button", { name: "Effort: High" })).toBeTruthy();
    await pick("Effort", /^Default effort/);
    expect(callBody(fetch, "PATCH /blocks/b1")).toEqual({ effort: null });
  });

  it("switches branch at once when nothing is at stake, and asks before stopping the agent", async () => {
    const graph = { project_id: "p1", lanes: [lane(), lane({ branch: "feat/x" })], dependencies: [], branches: ["main", "feat/x"] };
    const open = async (status: "completed" | "running") => {
      const { fetch } = setup({ status });
      render(<BlockView blockId="b1" tab="session" />);
      await screen.findByText("Add login");
      act(() => appStore.set((s) => ({ ...s, graphs: { p1: graph } })));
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
