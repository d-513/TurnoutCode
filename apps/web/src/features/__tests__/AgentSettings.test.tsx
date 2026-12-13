import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { AgentAccess, AgentNodeSync, AgentSyncEntry, HarnessKind, UpdateAgentAccessRequest } from "../../bindings";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { callBody, mockFetch, node, pick } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});
afterEach(() => {
  location.hash = "";
});

const access = (harness: HarnessKind, o: Partial<AgentAccess> = {}): AgentAccess => ({ harness, shared_with: [], env: [], files: [], mcp_servers: [], ...o });
const on = (node_id: string, o: Partial<AgentNodeSync> = {}): AgentNodeSync => ({
  node_id,
  node_name: node_id,
  sandbox: false,
  reachable: true,
  installed: true,
  signed_in: true,
  entries: [],
  ...o,
});
const entry = (kind: AgentSyncEntry["kind"], name: string, state: AgentSyncEntry["state"]): AgentSyncEntry => ({ kind, name, state });

type Content = { content: string; masked?: boolean };
function mount({
  claude = {},
  codex = {},
  nodes = [on("laptop")],
  codexNodes = [],
  contents = {},
  hash = "#/settings/agents",
}: {
  claude?: Partial<AgentAccess>;
  codex?: Partial<AgentAccess>;
  nodes?: AgentNodeSync[];
  codexNodes?: AgentNodeSync[];
  /** Keyed `kind:name` or `kind:name@node`. */
  contents?: Record<string, Content>;
  hash?: string;
} = {}) {
  location.hash = hash;
  let current = access("claude_code", claude);
  const patch = (b: unknown) => {
    const env = (b as UpdateAgentAccessRequest).env ?? {};
    const set = new Set(current.env);
    for (const [k, v] of Object.entries(env)) v == null ? set.delete(k) : set.add(k);
    return (current = { ...current, env: [...set] });
  };
  const read = (_: unknown, url: URL) => {
    const q = url.searchParams;
    const key = `${q.get("kind")}:${q.get("name")}${q.get("node_id") ? `@${q.get("node_id")}` : ""}`;
    const c = contents[key];
    return c ? { kind: q.get("kind"), name: q.get("name"), masked: false, ...c } : new Response("{}", { status: 404 });
  };
  const fetch = mockFetch({
    "GET /nodes": () => [node({ id: "n1", name: "laptop" })],
    "GET /agent-access": () => [current, access("codex", codex)],
    "GET /agent-access/claude_code/sync": () => ({ harness: "claude_code", nodes }),
    "GET /agent-access/codex/sync": () => ({ harness: "codex", nodes: codexNodes }),
    "GET /agent-access/claude_code/entry": read,
    "GET /agent-access/codex/entry": read,
    "PATCH /agent-access/claude_code": patch,
    "PATCH /agent-access/codex": () => access("codex", codex),
    "GET /nodes/n1/agent-config": () => [
      { harness: "claude_code", path: ".claude/settings.json", label: "Settings", size: 120, secret: false },
      { harness: "claude_code", path: ".claude/.credentials.json", label: "Login", size: 300, secret: true },
      { harness: "claude_code", path: "mcp:db", label: "MCP server", size: 40, secret: true },
    ],
    "POST /nodes/n1/agent-config/import": () => (current = { ...current, files: [".claude/settings.json"] }),
    "POST /nodes/laptop/agent-config/import": () => current,
  });
  render(<SettingsView />);
  return fetch;
}
const called = (fetch: ReturnType<typeof mockFetch>, method: string) => fetch.mock.calls.some(([, i]) => i?.method === method);
const paste = async (text: string) => {
  await userEvent.click(await screen.findByRole("button", { name: "Add server" }));
  fireEvent.change(within(screen.getByRole("dialog")).getByLabelText("From the server's docs"), { target: { value: text } });
  return within(screen.getByRole("dialog"));
};

describe("SettingsView — Agents", () => {
  it("says which agents can work and why not", async () => {
    mount({ nodes: [on("laptop"), on("tower", { reachable: false, installed: false })], codexNodes: [on("laptop", { signed_in: false })] });
    const list = within(await screen.findByRole("navigation", { name: "Agents" }));
    expect(await list.findByText("Ready on laptop")).toBeTruthy();
    expect(await list.findByText("Needs sign-in")).toBeTruthy();
    await userEvent.click(list.getByRole("link", { name: /Codex/ }));
    expect(await screen.findByRole("article", { name: "Codex" })).toBeTruthy();
  });

  it("adds a login without ever showing it again", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add Anthropic API key" }));
    const dialog = screen.getByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Token or key"), "sk-secret");
    await userEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(callBody(fetch, "PATCH /agent-access/claude_code")).toMatchObject({ env: { ANTHROPIC_API_KEY: "sk-secret" } }));
    expect(await screen.findByRole("button", { name: "Replace Anthropic API key" })).toBeTruthy();
    expect(document.body.textContent).not.toContain("sk-secret");
  });

  it("copies config files from a computer, leaving the login unticked", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("button", { name: "Copy from a computer" }));
    const boxes = (await within(screen.getByRole("dialog")).findAllByRole("checkbox")) as HTMLInputElement[];
    expect(boxes.map((b) => b.checked)).toEqual([true, false, true]);
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Copy 2" }));
    await waitFor(() => expect(callBody(fetch, "POST /nodes/n1/agent-config/import")).toEqual({ harness: "claude_code", paths: [".claude/settings.json", "mcp:db"] }));
  });

  it("adds a pasted MCP server to several agents, asking for the value the docs left out", async () => {
    const fetch = mount();
    const d = await paste('{"mcpServers":{"github":{"command":"npx","args":["-y","gh"],"env":{"GITHUB_TOKEN":"<your token>"}}}}');
    expect(d.getByText("npx -y gh")).toBeTruthy();
    const add = d.getByRole("button", { name: /^Add server/ }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    await userEvent.type(d.getByLabelText("GITHUB_TOKEN"), "ghp_1");
    await userEvent.click(d.getByRole("button", { name: "All agents" }));
    await userEvent.click(d.getByRole("button", { name: "Add server to 2 agents" }));
    const body = { mcp_servers: { github: { command: "npx", args: ["-y", "gh"], env: { GITHUB_TOKEN: "ghp_1" } } } };
    await waitFor(() => expect(callBody(fetch, "PATCH /agent-access/codex")).toEqual(body));
    expect(callBody(fetch, "PATCH /agent-access/claude_code")).toEqual(body);
  });

  it("writes a shared setup once", async () => {
    const fetch = mount({ claude: { shared_with: ["codex"] }, codex: { shared_with: ["claude_code"] } });
    const d = await paste("https://mcp.linear.app/mcp");
    await userEvent.click(d.getByRole("button", { name: "All agents" }));
    await userEvent.click(d.getByRole("button", { name: "Add server to 2 agents" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fetch.mock.calls.filter(([, i]) => i?.method === "PATCH")).toHaveLength(1);
  });

  it("adds a server by hand", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add server" }));
    const d = within(screen.getByRole("dialog"));
    await userEvent.click(d.getByRole("tab", { name: "Fill in" }));
    await userEvent.type(d.getByLabelText("Name"), "docs");
    await userEvent.click(d.getByRole("radio", { name: /Somewhere else/ }));
    await userEvent.type(d.getByLabelText("URL"), "https://docs.dev/sse");
    await pick("Protocol", /SSE/);
    await userEvent.click(d.getByRole("button", { name: "Add server" }));
    await waitFor(() =>
      expect(callBody(fetch, "PATCH /agent-access/claude_code")).toEqual({ mcp_servers: { docs: { type: "sse", url: "https://docs.dev/sse", headers: {} } } }),
    );
  });

  it("never saves the mask of an MCP server back", async () => {
    const fetch = mount({
      claude: { mcp_servers: ["linear"] },
      contents: { "mcp_server:linear": { masked: true, content: '{"type":"http","url":"https://mcp.linear.app/mcp","headers":{"Authorization":"•••"}}' } },
    });
    expect(await screen.findByText("https://mcp.linear.app/mcp")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Edit linear" }));
    const d = within(screen.getByRole("dialog"));
    const save = d.getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    expect(d.getByText(/stored but never shown/)).toBeTruthy();
    await userEvent.type(d.getByLabelText("Value 1"), "Bearer new");
    await userEvent.click(save);
    await waitFor(() =>
      expect(callBody(fetch, "PATCH /agent-access/claude_code")).toEqual({
        mcp_servers: { linear: { type: "http", url: "https://mcp.linear.app/mcp", headers: { Authorization: "Bearer new" } } },
      }),
    );
  });

  it("shows a file and refuses to save it while a secret is masked", async () => {
    const path = ".claude/settings.json";
    const fetch = mount({ claude: { files: [path] }, contents: { [`file:${path}`]: { masked: true, content: '{"env":{"K":"•••"}}' } } });
    await userEvent.click(await screen.findByRole("button", { name: /^Open .*settings\.json/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const box = screen.getByRole("textbox", { name: `~/${path}` });
    const save = screen.getByRole("button", { name: "Save file" }) as HTMLButtonElement;
    fireEvent.change(box, { target: { value: '{"env":{"K":"•••","L":"1"}}' } });
    expect(save.disabled).toBe(true);
    fireEvent.change(box, { target: { value: '{"env":{"K":"real"}}' } });
    await userEvent.click(save);
    await waitFor(() => expect(callBody(fetch, "PATCH /agent-access/claude_code")).toEqual({ files: { [path]: '{"env":{"K":"real"}}' } }));
  });

  it("compares nodes: what differs, what is only there, and who couldn't be asked", async () => {
    const settings = ".claude/settings.json";
    const fetch = mount({
      hash: "#/settings/agents/claude_code/compare",
      nodes: [
        on("laptop", { entries: [entry("file", settings, "differs"), entry("file", ".claude/commands/x.md", "only_node"), entry("login", ".claude/.credentials.json", "only_node")] }),
        on("box", { sandbox: true, entries: [entry("file", settings, "in_sync")] }),
        on("tower", { reachable: false, installed: false }),
        on("old", { installed: false }),
      ],
      contents: { [`file:${settings}`]: { content: "a\nb\n" }, [`file:${settings}@laptop`]: { content: "a\nc\n" } },
    });
    // The computer's own login is fine where it is, so it isn't one of the two.
    expect(await screen.findByText("2 things on your nodes aren't what Turnout has")).toBeTruthy();
    expect(within(screen.getByRole("row", { name: /settings\.json/ })).getByText("Differs")).toBeTruthy();
    expect(screen.getByText(/is offline/).textContent).toContain("tower");
    expect(screen.getByText(/have Claude Code installed/).textContent).toContain("old");

    await userEvent.click(screen.getByRole("button", { name: "Copy ~/.claude/commands/x.md to Turnout" }));
    await waitFor(() => expect(callBody(fetch, "POST /nodes/laptop/agent-config/import")).toEqual({ harness: "claude_code", paths: [".claude/commands/x.md"] }));

    await userEvent.click(screen.getByRole("button", { name: `Compare ~/${settings}` }));
    const both = await screen.findByTestId("side-by-side");
    expect(both.textContent).toContain("In Turnout");
    expect(both.textContent).toContain("On laptop");
    await userEvent.click(screen.getByRole("button", { name: "Use laptop's version" }));
    await waitFor(() => expect(fetch.mock.calls.filter(([, i]) => i?.method === "POST")).toHaveLength(2));
  });

  it("copies an MCP server from a node by name, secrets and all", async () => {
    const fetch = mount({ hash: "#/settings/agents/claude_code/compare", nodes: [on("laptop", { entries: [entry("mcp_server", "db", "only_node")] })] });
    await userEvent.click(await screen.findByRole("button", { name: "Copy db to Turnout" }));
    await waitFor(() => expect(callBody(fetch, "POST /nodes/laptop/agent-config/import")).toEqual({ harness: "claude_code", paths: ["mcp:db"] }));
    expect(called(fetch, "PATCH")).toBe(false);
  });

  it("says so when the check fails, and can try again", async () => {
    location.hash = "#/settings/agents/claude_code/compare";
    let ok = false;
    mockFetch({
      "GET /agent-access": () => [access("claude_code")],
      "GET /agent-access/claude_code/sync": () => (ok ? { harness: "claude_code", nodes: [on("laptop")] } : new Response("{}", { status: 500 })),
    });
    render(<SettingsView />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    ok = true;
    await act(async () => retry.click());
    expect(await screen.findByText("Nothing to compare yet")).toBeTruthy();
  });

  it("offers a way out when the stored setup can't be read", async () => {
    let broken = true;
    mockFetch({
      "GET /agent-access": () => (broken ? new Response(JSON.stringify({ code: "conflict", message: "can't be decrypted" }), { status: 409 }) : [access("claude_code")]),
      "GET /harness-profiles": () => [{ id: "h1", name: "claude_code" }],
      "DELETE /harness-profiles/h1": () => ((broken = false), {}),
      "GET /agent-access/claude_code/sync": () => ({ harness: "claude_code", nodes: [] }),
    });
    render(<SettingsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Remove claude_code" }));
    expect(await screen.findByRole("article", { name: "Claude Code" })).toBeTruthy();
  });
});
