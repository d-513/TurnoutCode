import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import type { Block } from "../../bindings";
import type { Route } from "../../lib/router";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, graph, lane, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

function mount(start: Route = { name: "project", projectId: "p1" }, p2Chats: Block[] = []) {
  const a = block({ id: "c-a", branch: "main", kind: "chat", title: "Fix flaky test", updated_at: 20 });
  const b = block({ id: "c-b", branch: "feat/x", kind: "chat", title: "Add JWT", updated_at: 10 });
  appStore.set((s) => ({
    ...s,
    projects: [project(), project({ id: "p2", name: "web" })],
    nodes: [],
    graphs: {
      p1: graph([lane({ branch: "main", blocks: [a] }), lane({ branch: "feat/x", parent_branch: "main", blocks: [b] })]),
      p2: graph([lane({ branch: "main", blocks: p2Chats })]),
    },
  }));
  const page = (route: Route) => (
    <Layout route={route}>
      <div>page</div>
    </Layout>
  );
  const { rerender } = render(page(start));
  const aside = document.querySelector("aside")!;
  return { a, b, side: within(aside as HTMLElement), go: (route: Route) => rerender(page(route)) };
}

describe("sidebar", () => {
  it("keeps its frame on every page, and the last project when you leave it", () => {
    const { side, go } = mount({ name: "projects" });
    const check = (name: string) => {
      expect(side.getByRole("link", { name: "Turnout home" }).textContent).toContain("Turnout");
      for (const link of [/^Projects$/, /^Nodes/, /^Settings$/, /^Timeline$/, /^Code$/, /^New chat/]) expect(side.getByRole("link", { name: link })).toBeTruthy();
      expect(side.getByRole("button", { name: `Switch project (current: ${name})` })).toBeTruthy();
    };
    check("api"); // never been in one: the first

    go({ name: "project", projectId: "p2" });
    check("web");
    expect(side.getByRole("link", { name: "Timeline" }).getAttribute("aria-current")).toBe("page");
    expect(side.queryByText("Fix flaky test")).toBeNull();

    go({ name: "nodes" });
    check("web");
    expect(side.getByRole("link", { name: "Timeline" }).getAttribute("aria-current")).toBeNull();
    expect(localStorage.getItem("turnout.sidebar.project")).toBe("p2");
  });

  it("switches project from the menu", async () => {
    const { side } = mount();
    await userEvent.click(side.getByRole("button", { name: "Switch project (current: api)" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "web" }));
    expect(location.hash).toBe("#/projects/p2");
  });

  it("says when a chat in another project needs you, and leads there", () => {
    const waiting = block({ id: "c-w", project_id: "p2", title: "Dark mode", status: "needs_approval" });
    const { side, go } = mount({ name: "project", projectId: "p1" }, [waiting]);
    expect(side.getByRole("link", { name: "web: Needs you" }).getAttribute("href")).toBe("#/blocks/c-w");
    go({ name: "project", projectId: "p2" });
    expect(side.queryByRole("link", { name: "web: Needs you" })).toBeNull();
  });

  it("settling moves a chat into the collapsed Settled drawer; restoring brings it back", async () => {
    const { a, side } = mount();
    const chats = () => within(side.getByRole("region", { name: "Chats" }));
    const row = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(row).getByRole("button", { name: "Settle chat" }));
    expect(isSettled(a.id)).toBe(true);
    // Collapsed by default: the settled chat is hidden until the drawer opens.
    const drawer = chats().getByRole("button", { name: "Settled (1)" });
    expect(drawer.getAttribute("aria-expanded")).toBe("false");
    expect(chats().queryByText("Fix flaky test")).toBeNull();
    await userEvent.click(drawer);
    const settledRow = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(settledRow).getByRole("button", { name: "Restore chat" }));
    expect(isSettled(a.id)).toBe(false);
    await waitFor(() => expect(chats().queryByRole("button", { name: /Settled \(/ })).toBeNull());
  });
});
