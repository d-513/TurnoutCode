import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { BranchTerminals, Terminal } from "../../bindings";
import { setToken } from "../../api/client";
import { resetHubLink } from "../../api/hub";
import { appStore, resetAppStore } from "../../store/app";
import { callBody, mockFetch, node, project } from "../../test/fixtures";
import { TerminalView } from "../terminal/TerminalView";

// The xterm and its socket are not what is tested here.
vi.mock("../terminal/TerminalPane", () => ({
  TerminalPane: ({ terminalId, ended }: { terminalId: string; ended?: string | null }) => (
    <div data-testid="pane">
      {terminalId}
      {ended ? ` ${ended}` : ""}
    </div>
  ),
}));

const term = (id: string, number: number, o: Partial<Terminal> = {}): Terminal => ({
  id,
  project_id: "p1",
  branch: "main",
  node_id: "laptop",
  number,
  shell: "/bin/bash",
  state: "running",
  exit_code: null,
  reason: null,
  started_at: number,
  ended_at: null,
  ports: null,
  ...o,
});

const place = (terminals: Terminal[], node_id: string | null = "laptop"): BranchTerminals => ({ branch: "main", node_id, busy: null, terminals });

describe("Terminal page", () => {
  beforeEach(() => {
    setToken("t");
    resetAppStore();
    resetHubLink("online");
    appStore.set((s) => ({
      ...s,
      projects: [project()],
      nodes: [node({ id: "laptop", name: "laptop" }), node({ id: "desktop", name: "desktop" })],
    }));
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("opens a shell on the branch's node when the place has none", async () => {
    let list: Terminal[] = [];
    const fetch = mockFetch({
      "GET /projects/p1/terminals": () => place(list),
      "POST /projects/p1/terminals": () => {
        list = [term("t1", 1)];
        return list[0];
      },
    });
    render(<TerminalView projectId="p1" />);
    expect(await screen.findByTestId("pane")).toHaveProperty("textContent", "t1");
    expect(callBody(fetch, "POST /projects/p1/terminals")).toEqual({ branch: "main", node_id: null, move_branch: false });
    expect(screen.getByRole("tab", { name: "Terminal 1" }).getAttribute("aria-selected")).toBe("true");
  });

  it("has a tab per terminal of the place, says how one ended, and closes one with its ×", async () => {
    let list = [term("t1", 1), term("t2", 2, { state: "exited", exit_code: 3 })];
    const fetch = mockFetch({
      "GET /projects/p1/terminals": () => place(list),
      "DELETE /terminals/t2": () => {
        list = [list[0]];
        return new Response(null, { status: 204 });
      },
    });
    render(<TerminalView projectId="p1" branch="main" />);
    expect((await screen.findByTestId("pane")).textContent).toBe("t1");
    await userEvent.click(screen.getByRole("tab", { name: "Terminal 2" }));
    expect(screen.getByTestId("pane").textContent).toBe("t2 The shell ended (exit 3)");
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Close terminal 2" }));
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Terminal 2" })).toBeNull());
    expect(fetch.mock.calls.some(([u, i]) => String(u).includes("/terminals/t2") && i?.method === "DELETE")).toBe(true);
    // Nothing was opened: the place had a shell.
    expect(fetch.mock.calls.some(([, i]) => i?.method === "POST")).toBe(false);
  });

  it("closes a tab with a middle click", async () => {
    let list = [term("t1", 1), term("t2", 2)];
    const fetch = mockFetch({
      "GET /projects/p1/terminals": () => place(list),
      "DELETE /terminals/t2": () => {
        list = [list[0]];
        return new Response(null, { status: 204 });
      },
    });
    render(<TerminalView projectId="p1" branch="main" />);
    await screen.findByTestId("pane");
    fireEvent(screen.getByRole("tab", { name: "Terminal 2" }), new MouseEvent("auxclick", { bubbles: true, button: 1 }));
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Terminal 2" })).toBeNull());
    expect(fetch.mock.calls.some(([u, i]) => String(u).includes("/terminals/t2") && i?.method === "DELETE")).toBe(true);
    // The shown one stays shown.
    expect(screen.getByTestId("pane").textContent).toBe("t1");
  });

  it("another node than the branch's is a move, after a yes", async () => {
    let list = [term("t1", 1)];
    let holder = "laptop";
    const fetch = mockFetch({
      "GET /projects/p1/terminals": () => place(list, holder),
      "POST /projects/p1/terminals": () => {
        holder = "desktop";
        list = [term("t9", 1, { node_id: "desktop" })];
        return list[0];
      },
    });
    render(<TerminalView projectId="p1" branch="main" node="desktop" />);
    expect(await screen.findByText("main is on laptop")).toBeTruthy();
    expect(screen.queryByTestId("pane")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Move it to desktop" }));
    await userEvent.click(await screen.findByRole("button", { name: "Move and open" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/terminals")).toEqual({ branch: "main", node_id: "desktop", move_branch: true }));
  });

  it("asks before moving when the branch went to another node meanwhile", async () => {
    mockFetch({
      "GET /projects/p1/terminals": () => place([], null),
      "POST /projects/p1/terminals": () => new Response(JSON.stringify({ code: "branch_elsewhere", message: "main is on laptop" }), { status: 409 }),
    });
    render(<TerminalView projectId="p1" branch="main" node="desktop" />);
    expect(await screen.findByRole("button", { name: "Move and open" })).toBeTruthy();
    expect(screen.getByText("Move main to desktop?")).toBeTruthy();
  });
});
