import { beforeEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { PaletteButton, openPalette } from "../../components/Palette";
import type { Route } from "../../lib/router";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled, settleChat } from "../../store/settled";
import { getRecent } from "../../store/recent";
import { block, dashboard, graph, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

function mount(route: Route = { name: "project", projectId: "p1" }) {
  const a = block({ id: "c-a", branch: "main", title: "Fix flaky test", updated_at: 20 });
  const b = block({ id: "c-b", branch: "feat/login", title: "Add JWT", updated_at: 10, status: "needs_approval" });
  const old = block({ id: "c-old", project_id: "p2", branch: "main", title: "Migrate the billing tables", updated_at: 5 });
  settleChat("c-old");
  appStore.set((s) => ({
    ...s,
    projects: [project(), project({ id: "p2", name: "webshop" })],
    nodes: [],
    graphs: {
      p1: graph([lane({ branch: "main", blocks: [a] }), lane({ branch: "feat/login", parent_branch: "main", blocks: [b] })]),
      p2: { ...graph([lane({ branch: "main", blocks: [old] })]), project_id: "p2" },
    },
  }));
  return render(<PaletteButton route={route} />);
}

const options = () => within(screen.getByRole("listbox", { name: "Results" })).getAllByRole("option");

describe("command palette", () => {
  it("opens with Ctrl+K, finds a settled chat of another project, and Enter opens it", async () => {
    mount();
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
    await userEvent.keyboard("{Control>}k{/Control}");
    const box = screen.getByRole("combobox", { name: /Search chats/ });
    await waitFor(() => expect(document.activeElement).toBe(box));

    await userEvent.type(box, "billing");
    const first = options()[0];
    expect(first.textContent).toContain("Migrate the billing tables");
    expect(first.textContent).toContain("webshop › main");
    expect(first.textContent).toContain("Chat");
    expect(isSettled("c-old")).toBe(true);

    await userEvent.keyboard("{Enter}");
    expect(location.hash).toBe("#/blocks/c-old");
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
  });

  it("closes with Escape, and Ctrl+K toggles", async () => {
    mount();
    await userEvent.keyboard("{Control>}k{/Control}");
    expect(screen.getByRole("dialog", { name: "Search" })).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();

    await userEvent.keyboard("{Control>}k{/Control}");
    await userEvent.keyboard("{Control>}k{/Control}");
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
  });

  it("leaves Ctrl+K to a terminal", async () => {
    mount();
    const term = document.createElement("div");
    term.className = "xterm";
    const area = document.createElement("textarea");
    term.appendChild(area);
    document.body.appendChild(term);
    area.focus();
    await userEvent.keyboard("{Control>}k{/Control}");
    expect(screen.queryByRole("dialog", { name: "Search" })).toBeNull();
    term.remove();
  });

  it("starts with chats that need you, then moves with the arrows; places of a branch are found by words", async () => {
    mount();
    act(() => openPalette());
    expect(options()[0].textContent).toContain("Add JWT");

    await userEvent.type(screen.getByRole("combobox"), "login code");
    expect(options()[0].textContent).toContain("feat/login › Code");
    await userEvent.keyboard("{ArrowDown}{ArrowUp}{Enter}");
    expect(location.hash).toBe("#/projects/p1/code?branch=feat%2Flogin");
  });

  it("remembers where you went and offers it as Recent", async () => {
    mount();
    act(() => {
      location.hash = "#/nodes";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
      location.hash = "#/projects/p1/new?attach=x.md";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(getRecent().slice(0, 2)).toEqual(["#/projects/p1/new", "#/nodes"]);

    act(() => {
      location.hash = "#/projects/p1";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    act(() => openPalette());
    expect(screen.getByText("Recent")).toBeTruthy();
    expect(options()[0].textContent).toContain("New chat");
    expect(options()[1].textContent).toContain("Nodes");
  });

  it("lists the branch's files on the Code page", async () => {
    mockFetch({ "GET /projects/p1/code/files": () => ({ commit: null, entries: [{ path: "src/auth/login.ts", size: 10 }, { path: "gone.ts", change: "deleted" }], truncated: false }) });
    mount({ name: "code", projectId: "p1", branch: "feat/login" });
    act(() => openPalette());
    await userEvent.type(screen.getByRole("combobox"), "login.ts");
    await waitFor(() => expect(options()[0].textContent).toContain("src/auth"));
    await userEvent.keyboard("{Enter}");
    expect(location.hash).toBe("#/projects/p1/code?branch=feat%2Flogin&path=src%2Fauth%2Flogin.ts");
  });

  it("settles the chat on screen", async () => {
    mount({ name: "block", blockId: "c-a", tab: "session" });
    act(() => openPalette());
    await userEvent.type(screen.getByRole("combobox"), "settle this");
    await userEvent.keyboard("{Enter}");
    expect(isSettled("c-a")).toBe(true);
  });

  it("finds the project's dashboards by title and folder", async () => {
    mockFetch({ "GET /projects/p1/dashboards": () => [dashboard({ name: "fan-out", title: "Test runs" })] });
    mount();
    await userEvent.keyboard("{Control>}k{/Control}");
    await userEvent.type(screen.getByRole("combobox", { name: /Search chats/ }), "fan-out");
    await waitFor(() => expect(options()[0].textContent).toContain("Test runs"));
    await userEvent.keyboard("{Enter}");
    expect(location.hash).toBe("#/projects/p1/dashboards?name=fan-out");
  });

  it("jumps directly to a setting anchor from the command palette", async () => {
    mount();
    act(() => openPalette());
    await userEvent.type(screen.getByRole("combobox", { name: /Search chats/ }), "sign out");
    await waitFor(() => expect(options()[0].textContent).toContain("Sign out"));
    await userEvent.keyboard("{Enter}");
    expect(location.hash).toBe("#/settings/hub?at=hub.sign_out");
  });
});
