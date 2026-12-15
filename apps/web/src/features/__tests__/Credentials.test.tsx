import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Credential, CredentialPreset } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { handleServerEvent, resetAppStore } from "../../store/app";
import { buildTimeline, waitingForUser } from "../../lib/timeline";
import { block, callBody, event, mockFetch, node, pick, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});
afterEach(() => {
  location.hash = "";
});

const preset = (o: Partial<CredentialPreset>): CredentialPreset => ({
  id: "gh",
  label: "GitHub (gh)",
  name: "GitHub",
  agents: [],
  vars: ["GH_TOKEN"],
  reads: "gh auth token",
  named_file: false,
  check: "gh auth status",
  careful: null,
  revoke_url: null,
  ...o,
});
const cred = (o: Partial<Credential> = {}): Credential => ({
  id: "c1",
  name: "GitHub",
  tool: "gh",
  policy: "ask",
  computers: true,
  sandboxes: false,
  projects: null,
  check: "gh auth status",
  env: ["GH_TOKEN"],
  files: [],
  read_from: "laptop",
  read_at: Date.now(),
  updated_at: Date.now(),
  uses: [],
  ...o,
});

describe("Settings → Credentials", () => {
  function mount(list: Credential[] = []) {
    location.hash = "#/settings/credentials";
    let current = list;
    const fetch = mockFetch({
      "GET /credentials": () => current,
      "GET /credentials/presets": () => [preset({}), preset({ id: "custom", label: "Other", name: "", vars: [], reads: null, check: null })],
      "GET /credentials/presets/gh/login": () => ({ node_name: "laptop", env: { GH_TOKEN: "•••" }, files: {}, note: null }),
      "POST /credentials": (b) => {
        const c = cred({ name: (b as { name: string }).name });
        current = [c];
        return c;
      },
      "POST /credentials/c1/remove-everywhere": () => ({}),
      "GET /projects": () => [project()],
      "GET /nodes": () => [node({ id: "n1", name: "laptop" }), node({ id: "vm", name: "box", isolation_tier: "sandboxed" })],
    });
    render(<SettingsView tab="credentials" />);
    return fetch;
  }

  it("copies a login after showing it masked, and starts it on Ask", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add credential" }));
    const dialog = within(screen.getByRole("dialog"));
    await pick("Tool", "GitHub (gh)");
    expect((dialog.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.click(dialog.getByRole("button", { name: "Show what would be copied" }));
    expect(await dialog.findByText("GH_TOKEN=•••")).toBeTruthy();
    await userEvent.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /credentials")).toMatchObject({
        name: "GitHub",
        tool: "gh",
        policy: "ask",
        computers: true,
        sandboxes: false,
        projects: null,
        from_node: "n1",
        env: {},
      }),
    );
    expect(await screen.findByText("GH_TOKEN")).toBeTruthy();
  });

  it("types a value that is never shown again", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add credential" }));
    await pick("Tool", "Other");
    const dialog = within(screen.getByRole("dialog"));
    await userEvent.type(dialog.getByRole("textbox", { name: /^Name/ }), "Deploy");
    await userEvent.click(dialog.getByRole("button", { name: "Add variable" }));
    const inputs = dialog.getAllByRole("textbox");
    await userEvent.type(inputs[inputs.length - 2], "DEPLOY_TOKEN");
    await userEvent.type(dialog.getByLabelText(/value/i, { selector: "input[type=password], input" }), "tok-secret");
    await userEvent.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(callBody(fetch, "POST /credentials")).toMatchObject({ name: "Deploy", tool: "custom", env: { DEPLOY_TOKEN: "tok-secret" } }));
    expect(document.body.textContent).not.toContain("tok-secret");
  });

  it("says which chats have it and takes it back everywhere", async () => {
    const fetch = mount([
      cred({
        uses: [{ request_id: "g1", block_id: "b1", project_id: "p1", chat: "Fix the release", node: "laptop", state: "given", reason: "push the fix", at: Date.now() }],
      }),
    ]);
    await userEvent.click(await screen.findByRole("button", { name: "In 1 chat" }));
    expect(screen.getByText("Fix the release")).toBeTruthy();
    expect(screen.getByText("“push the fix”")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Remove everywhere" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove everywhere" }));
    await waitFor(() => expect(fetch.mock.calls.some(([u, i]) => String(u).endsWith("/credentials/c1/remove-everywhere") && i?.method === "POST")).toBe(true));
  });
});

describe("A chat asks for a credential", () => {
  it("shows a card until the user answers", async () => {
    const b = block({ id: "b1", status: "needs_approval", title: "Release", work: work("b1") });
    const fetch = mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
      "GET /blocks/b1/events": () => [
        event("b1", 1, { type: "user_prompt", text: "Ship it", attachments: [] }),
        event("b1", 2, { type: "credential_req", request_id: "g1", credential_id: "c1", name: "GitHub", tool: "gh", reason: "push the release tag" }),
      ],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "POST /blocks/b1/credential-requests/g1": () => ({ ...b, status: "running" }),
    });
    render(<BlockView blockId="b1" tab="session" />);
    const gate = within(await screen.findByRole("group", { name: "Needs you" }));
    expect(gate.getByText("“push the release tag”")).toBeTruthy();
    await userEvent.click(gate.getByRole("button", { name: "Give it to this chat" }));
    expect(callBody(fetch, "POST /blocks/b1/credential-requests/g1")).toEqual({ allow: true });
    handleServerEvent({ type: "session_event_appended", event: event("b1", 3, { type: "credential_res", request_id: "g1", allowed: true }) });
    expect(await screen.findByText("Given")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Give it to this chat" })).toBeNull();
  });
  it("stops asking once the agent stopped waiting, and still takes an answer for the next message", async () => {
    const b = block({ id: "b1", status: "completed", title: "Release" });
    const fetch = mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
      "GET /blocks/b1/events": () => [
        event("b1", 1, { type: "user_prompt", text: "Ship it", attachments: [] }),
        event("b1", 2, { type: "credential_req", request_id: "g1", credential_id: "c1", name: "GitHub", tool: "gh", reason: "push the release tag" }),
        event("b1", 3, {
          type: "tool_call",
          tool_call_id: "turnout-credential-g1",
          title: "The agent stopped waiting for “GitHub”",
          status: "completed",
          raw: { turnout: "credential", request_id: "g1", output: "" },
        }),
      ],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
      "POST /blocks/b1/credential-requests/g1": () => b,
    });
    render(<BlockView blockId="b1" tab="session" />);
    expect(await screen.findByText(/the agent stopped waiting/)).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Needs you" })).toBeNull();
    expect(screen.queryByText("The agent stopped waiting for “GitHub”")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Give it with the next message" }));
    expect(callBody(fetch, "POST /blocks/b1/credential-requests/g1")).toEqual({ allow: true });
  });

  it("replaces a request the agent stopped waiting for when it asks again", () => {
    const req = (seq: number, id: string) =>
      event("b1", seq, { type: "credential_req", request_id: id, credential_id: "c1", name: "GitHub", tool: "gh", reason: "push" });
    const stopped = event("b1", 3, { type: "tool_call", tool_call_id: "turnout-credential-g1", title: "The agent stopped waiting", status: "completed", raw: { turnout: "credential", request_id: "g1" } });
    const items = buildTimeline([event("b1", 1, { type: "user_prompt", text: "Ship it", attachments: [] }), req(2, "g1"), stopped, req(4, "g2")]);
    const asks = items.filter((i) => i.kind === "credential");
    expect(asks.map((i) => (i as { replaced?: boolean }).replaced ?? false)).toEqual([true, false]);
    expect(waitingForUser(items)).toHaveLength(1);
  });
});
