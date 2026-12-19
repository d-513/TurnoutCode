import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { NewChatView } from "../graph/NewChatView";
import { drafts } from "../blocks/drafts";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, callBody, event, graph, lane, mockFetch, node, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
  localStorage.clear();
});

const OFFERED = [
  { name: "compact", description: "Free up context", hint: "<what to keep>" },
  { name: "code-review", description: "Review the current diff", hint: null },
  { name: "init", description: "Set up a CLAUDE.md", hint: null },
];

function chat(offered = OFFERED) {
  const b = block({ id: "b1", status: "completed", title: "Parser", harness: "claude_code" });
  return mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] }),
      event("b1", 2, { type: "agent_msg", text: "Done.", harness: "claude_code" }),
    ],
    "GET /agent-commands": () => ({ harness: "claude_code", node_id: "n1", commands: offered, updated_at: 1 }),
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/prompt": (p) => event("b1", 3, { type: "user_prompt", text: (p as { text: string }).text, attachments: [] }),
    "POST /blocks/b1/clear": () => event("b1", 3, { type: "cleared" }),
    "PATCH /blocks/b1": (p) => ({ ...b, ...(p as object) }),
  });
}

const bar = () => screen.getByRole("textbox", { name: "Prompt" });
const options = () => within(screen.getByRole("listbox", { name: "Commands" })).getAllByRole("option").map((o) => o.textContent);
const prompts = (fetch: ReturnType<typeof chat>) => fetch.mock.calls.filter(([u, i]) => String(u).endsWith("/prompt") && i?.method === "POST").length;

async function open() {
  const fetch = chat();
  render(<BlockView blockId="b1" tab="session" />);
  await screen.findByText("Done.");
  await userEvent.click(bar());
  return fetch;
}

describe("the command menu in a chat", () => {
  it("opens with a slash and lists Turnout's commands, then the agent's", async () => {
    await open();
    await userEvent.type(bar(), "/");
    await waitFor(() => expect(options()).toContain("/compact<what to keep>Free up context"));
    const all = options();
    expect(all[0]).toMatch(/^\/clearThe agent starts over/);
    expect(all.findIndex((o) => o?.startsWith("/compact"))).toBeGreaterThan(all.findIndex((o) => o?.startsWith("/effort")));
    const menu = within(screen.getByRole("listbox", { name: "Commands" }));
    expect(menu.getByText("Turnout")).toBeTruthy();
    expect(menu.getByText("Claude Code")).toBeTruthy();
  });

  it("is not there for a message, and filters as you type", async () => {
    await open();
    await userEvent.type(bar(), "no slash");
    expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
    await userEvent.clear(bar());
    await userEvent.type(bar(), "/co");
    await waitFor(() => expect(options().map((o) => o?.split(/[^a-z-]/)[1])).toEqual(["compact", "code-review"]));
    await userEvent.type(bar(), "x");
    expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
  });

  it("moves with the arrows, completes with Tab and sends the command as typed", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/co");
    await screen.findByRole("listbox", { name: "Commands" });
    await userEvent.keyboard("{ArrowDown}{ArrowUp}{ArrowDown}{Tab}");
    expect((bar() as HTMLTextAreaElement).value).toBe("/code-review ");
    expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
    await userEvent.type(bar(), "--fix{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toMatchObject({ text: "/code-review --fix" }));
  });

  it("completes with Enter while it is only part of a name, and clicks", async () => {
    await open();
    await userEvent.type(bar(), "/ini{Enter}");
    expect((bar() as HTMLTextAreaElement).value).toBe("/init ");
    await userEvent.clear(bar());
    await userEvent.type(bar(), "/comp");
    await userEvent.click(await screen.findByRole("option", { name: /compact/ }));
    expect((bar() as HTMLTextAreaElement).value).toBe("/compact ");
  });

  it("closes with Escape until the text changes", async () => {
    await open();
    await userEvent.type(bar(), "/co");
    await screen.findByRole("listbox", { name: "Commands" });
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
    await userEvent.type(bar(), "m");
    expect(await screen.findByRole("listbox", { name: "Commands" })).toBeTruthy();
  });

  it("sends a command of the agent that is all there with Enter, as it is", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/init{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toMatchObject({ text: "/init" }));
  });

  it("chooses a step when it is completed, and Enter then sends it without a word", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/bui{Enter}");
    expect((bar() as HTMLTextAreaElement).value).toBe("");
    expect(screen.getByRole("group", { name: "Build step" })).toBeTruthy();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toMatchObject({ text: "", step: "build", step_input: { plan: null, problems: [] } }));
  });

  it("clears: the Hub is told, nothing is sent to the agent", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/clear{Enter}");
    await waitFor(() => expect(fetch.mock.calls.some(([u, i]) => String(u).endsWith("/blocks/b1/clear") && i?.method === "POST")).toBe(true));
    expect(prompts(fetch)).toBe(0);
    await waitFor(() => expect((bar() as HTMLTextAreaElement).value).toBe(""));
    expect(await screen.findByText(/Cleared\. The agent starts over/)).toBeTruthy();
  });

  it("clears and sends what follows as the first message", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/clear start with the tests{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toMatchObject({ text: "start with the tests" }));
  });

  it("switches the agent for the next message, or says it doesn't know one", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/agent codex{Enter}");
    await waitFor(() => expect(callBody(fetch, "PATCH /blocks/b1")).toMatchObject({ harness: "codex" }));
    expect(prompts(fetch)).toBe(0);
    await userEvent.type(bar(), "/agent nobody{Enter}");
    await waitFor(() => expect(appStore.get().notices.map((n) => n.message)).toContain("No agent called “nobody”"));
    expect((bar() as HTMLTextAreaElement).value).toBe("/agent nobody");
  });

  it("takes the list the Hub has, also when it changes", async () => {
    const fetch = await open();
    await userEvent.type(bar(), "/");
    await screen.findByRole("listbox", { name: "Commands" });
    const calls = () => fetch.mock.calls.filter(([u]) => String(u).includes("/agent-commands")).length;
    const before = calls();
    act(() => handleServerEvent({ type: "agent_commands_changed", node_id: "n1", harness: "claude_code" }));
    await waitFor(() => expect(calls()).toBe(before + 1));
  });
});

describe("the command menu on the New chat page", () => {
  it("has no clear or stop, takes the agent's commands and sets the agent", async () => {
    const g = graph([lane({ branch: "main", blocks: [] })]);
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [node()],
      "GET /projects/p1/graph": () => g,
      "GET /projects/p1/code/file": () => new Response(JSON.stringify({ code: "not_found", message: "no" }), { status: 404 }),
      "GET /agent-commands": () => ({ harness: "claude_code", node_id: "n1", commands: OFFERED, updated_at: 1 }),
    });
    render(<NewChatView projectId="p1" />);
    await screen.findByRole("form", { name: "New chat on main" });
    await userEvent.type(bar(), "/");
    await waitFor(() => expect(options().some((o) => o?.startsWith("/compact"))).toBe(true));
    expect(options().some((o) => o?.startsWith("/clear") || o?.startsWith("/stop"))).toBe(false);
    expect(options()[0]).toMatch(/^\/plan/);
    await userEvent.clear(bar());
    await userEvent.type(bar(), "/agent codex{Enter}");
    await waitFor(() => expect(JSON.parse(localStorage.getItem("turnout.composer.v1") ?? "{}")).toMatchObject({ harness: "codex" }));
    expect((bar() as HTMLTextAreaElement).value).toBe("");
    expect(fetch.mock.calls.some(([u, i]) => i?.method === "POST" && String(u).includes("/blocks"))).toBe(false);
  });
});
