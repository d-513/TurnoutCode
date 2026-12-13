import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { AgentAccess, HarnessKind, UpdateAgentAccessRequest } from "../../bindings";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { callBody, mockFetch, node } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const access = (harness: HarnessKind, o: Partial<AgentAccess> = {}): AgentAccess => ({ harness, shared_with: [], env: [], files: [], mcp_servers: [], ...o });

function mount(claude: Partial<AgentAccess> = {}) {
  let current = access("claude_code", claude);
  const fetch = mockFetch({
    "GET /nodes": () => [node({ id: "n1", name: "laptop" })],
    "GET /agent-access": () => [current, access("codex")],
    "PATCH /agent-access/claude_code": (b) => {
      const env = (b as UpdateAgentAccessRequest).env ?? {};
      const set = new Set(current.env);
      for (const [k, v] of Object.entries(env)) v == null ? set.delete(k) : set.add(k);
      return (current = { ...current, env: [...set] });
    },
    "GET /nodes/n1/agent-config": () => [
      { harness: "claude_code", path: ".claude/settings.json", label: "Settings", size: 120, secret: false },
      { harness: "claude_code", path: ".claude/.credentials.json", label: "Login", size: 300, secret: true },
    ],
    "POST /nodes/n1/agent-config/import": () => (current = { ...current, files: [".claude/settings.json"] }),
  });
  render(<SettingsView />);
  return fetch;
}

/** Agents fold open; make sure Claude's details are showing. */
async function openClaude() {
  const row = await screen.findByRole("button", { name: /^Claude/ });
  if (row.getAttribute("aria-expanded") !== "true") await userEvent.click(row);
}

describe("SettingsView — Agents", () => {
  it("adds a login without ever showing it again", async () => {
    const fetch = mount();
    await openClaude();
    await userEvent.click(screen.getByRole("button", { name: "Add Anthropic API key" }));
    const dialog = screen.getByRole("dialog");
    await userEvent.type(dialog.querySelector("input")!, "sk-secret");
    await userEvent.click(dialog.querySelector("button[type=submit]")!);
    await waitFor(() => expect(callBody(fetch, "PATCH /agent-access/claude_code")).toMatchObject({ env: { ANTHROPIC_API_KEY: "sk-secret" } }));
    expect(await screen.findByRole("button", { name: "Replace Anthropic API key" })).toBeTruthy();
    expect(document.body.textContent).not.toContain("sk-secret");
  });

  it("copies config files from a computer, leaving the login unticked", async () => {
    const fetch = mount();
    await openClaude();
    await userEvent.click(screen.getByRole("button", { name: /Copy from/ }));
    const boxes = (await within(screen.getByRole("dialog")).findAllByRole("checkbox")) as HTMLInputElement[];
    expect(boxes.map((b) => b.checked)).toEqual([true, false]);
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /^Copy/ }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /nodes/n1/agent-config/import")).toEqual({ harness: "claude_code", paths: [".claude/settings.json"] }),
    );
  });
});
