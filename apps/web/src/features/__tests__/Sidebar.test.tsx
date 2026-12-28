import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import type { Block } from "../../bindings";
import type { Route } from "../../lib/router";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, callBody, graph, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

function mount(start: Route = { name: "project", projectId: "p1" }, p2Chats: Block[] = []) {
  const a = block({ id: "c-a", branch: "main", title: "Fix flaky test", updated_at: 20 });
  const b = block({ id: "c-b", branch: "feat/x", title: "Add JWT", updated_at: 10 });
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
      for (const link of [/^Nodes/, /^Settings$/, /^Timeline$/, /^Artifacts$/, /^New chat/]) expect(side.getByRole("link", { name: link })).toBeTruthy();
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

  it("rolls a chat that needs you in another project up to the project switcher", async () => {
    const waiting = block({ id: "c-w", project_id: "p2", title: "Dark mode", status: "needs_approval" });
    const { side, go } = mount({ name: "project", projectId: "p1" }, [waiting]);
    await userEvent.click(side.getByRole("button", { name: "Switch project (current: api), another project needs you" }));
    expect(within(screen.getByRole("menuitem", { name: /web/ })).getByRole("img", { name: "Needs you" })).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    go({ name: "project", projectId: "p2" });
    expect(side.getByRole("button", { name: "Switch project (current: web)" })).toBeTruthy();
  });

  it("settling folds a chat into its branch's \"N settled\"; restoring brings it back", async () => {
    const { a, side } = mount();
    const chats = () => within(side.getByRole("region", { name: "main" }));
    const row = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(row).getByRole("button", { name: "Settle chat" }));
    expect(isSettled(a.id)).toBe(true);
    // The branch now has nothing live: folded, so unfold it, then the settled ones are behind their own fold.
    await userEvent.click(side.getByRole("button", { name: "Unfold main" }));
    const drawer = chats().getByRole("button", { name: "1 settled" });
    expect(drawer.getAttribute("aria-expanded")).toBe("false");
    expect(chats().queryByText("Fix flaky test")).toBeNull();
    await userEvent.click(drawer);
    const settledRow = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(settledRow).getByRole("button", { name: "Bring back" }));
    expect(isSettled(a.id)).toBe(false);
    await waitFor(() => expect(chats().queryByRole("button", { name: /settled/ })).toBeNull());
  });

  it("pins a chat into the Pinned section and unpins it again via the Hub API", async () => {
    const { a, side } = mount();
    const fetch = mockFetch({
      [`PATCH /blocks/${a.id}`]: (body) => ({
        ...a,
        pinned_at: (body as { pinned?: boolean }).pinned ? 123456 : null,
      }),
    });
    expect(side.queryByRole("region", { name: "Pinned" })).toBeNull();
    const main = within(side.getByRole("region", { name: "main" }));
    const row = main.getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(row).getByRole("button", { name: "Pin chat" }));

    await waitFor(() => expect(callBody(fetch, `PATCH /blocks/${a.id}`)).toEqual({ pinned: true }));
    const pinned = within(await side.findByRole("region", { name: "Pinned" }));
    expect(pinned.getByText("Fix flaky test")).toBeTruthy();
    expect(pinned.getByText("main")).toBeTruthy();

    await userEvent.click(pinned.getByRole("button", { name: "Unpin chat" }));
    await waitFor(() => expect(side.queryByRole("region", { name: "Pinned" })).toBeNull());
  });

  it("switches grouping between Branch, Flat, and Status and filters active chats via the filter button", async () => {
    const a = block({ id: "c-a", branch: "main", title: "Fix flaky test", status: "completed", updated_at: 20 });
    const b = block({ id: "c-b", branch: "feat/x", title: "Add JWT", status: "running", updated_at: 10 });
    appStore.set((s) => ({
      ...s,
      projects: [project()],
      nodes: [],
      graphs: {
        p1: graph([lane({ branch: "main", blocks: [a] }), lane({ branch: "feat/x", parent_branch: "main", blocks: [b] })]),
      },
    }));
    render(
      <Layout route={{ name: "project", projectId: "p1" }}>
        <div>page</div>
      </Layout>,
    );
    const side = within(document.querySelector("aside") as HTMLElement);

    // Default: Branches grouping.
    expect(side.getByRole("region", { name: "Branches" })).toBeTruthy();

    // Switch to Flat view: shows chats in a flat list with their branch subtitle.
    await userEvent.click(side.getByRole("button", { name: "Group and filter chats" }));
    await userEvent.click(screen.getByRole("menuitemradio", { name: /Flat/ }));
    const flatSection = within(side.getByRole("region", { name: "Chats" }));
    expect(flatSection.getByText("Fix flaky test")).toBeTruthy();
    expect(flatSection.getByText("Add JWT")).toBeTruthy();
    expect(flatSection.getByText("feat/x")).toBeTruthy();
    expect(side.queryByRole("region", { name: "feat/x" })).toBeNull();

    // Switch to Status grouping: puts Working and Ready into collapsible sections.
    await userEvent.click(side.getByRole("button", { name: "Group and filter chats" }));
    await userEvent.click(screen.getByRole("menuitemradio", { name: /Status/ }));
    expect(within(side.getByRole("region", { name: "Working" })).getByText("Add JWT")).toBeTruthy();
    expect(within(side.getByRole("region", { name: "Ready" })).getByText("Fix flaky test")).toBeTruthy();

    // Filter to Active only: Ready disappears, Working remains.
    await userEvent.click(side.getByRole("button", { name: "Group and filter chats" }));
    await userEvent.click(screen.getByRole("menuitemradio", { name: /Active/ }));
    expect(side.queryByRole("region", { name: "Ready" })).toBeNull();
    expect(within(side.getByRole("region", { name: "Working" })).getByText("Add JWT")).toBeTruthy();

    // Reset restores Branch grouping and All chats.
    await userEvent.click(side.getByRole("button", { name: "Group and filter chats" }));
    await userEvent.click(screen.getByRole("button", { name: "Reset" }));
    expect(side.getByRole("region", { name: "Branches" })).toBeTruthy();
    expect(side.getByRole("region", { name: "main" })).toBeTruthy();
  });
});

describe("subagents in the tree", () => {
  it("lists a subagent on a branch of its own under its parent, and that branch gets no row", async () => {
    const parent = block({ id: "c-p", branch: "main", title: "Demo across languages", updated_at: 20 });
    const kid = block({ id: "c-k", branch: "main-rust-demo", title: "Rust part", status: "running", updated_at: 30, started_by: { chat: "c-p", detached: false, persistent: false } });
    appStore.set((s) => ({
      ...s,
      projects: [project()],
      nodes: [],
      graphs: { p1: graph([lane({ branch: "main", blocks: [parent] }), lane({ branch: "main-rust-demo", on_hub: true, blocks: [kid] })]) },
    }));
    render(
      <Layout route={{ name: "project", projectId: "p1" }}>
        <div>page</div>
      </Layout>,
    );
    const side = within(document.querySelector("aside") as HTMLElement);
    expect(side.queryByRole("region", { name: "main-rust-demo" })).toBeNull();
    const main = within(side.getByRole("region", { name: "main" }));
    await userEvent.click(main.getByRole("button", { name: "1 subagent running" }));
    expect(main.getByText("Rust part")).toBeTruthy();
  });

  it("opening a subagent of a settled chat opens that branch's settled list, and no other branch's", () => {
    const parent = block({ id: "c-p", branch: "main", title: "Demo across languages", updated_at: 20 });
    const kid = block({ id: "c-k", branch: "main-rust-demo", title: "Rust part", status: "completed", updated_at: 30, started_by: { chat: "c-p", detached: false, persistent: true } });
    localStorage.setItem("turnout.settled.v1", JSON.stringify(["c-p"]));
    window.dispatchEvent(new StorageEvent("storage", { key: "turnout.settled.v1" }));
    appStore.set((s) => ({
      ...s,
      projects: [project()],
      nodes: [],
      graphs: { p1: graph([lane({ branch: "main", blocks: [parent] }), lane({ branch: "main-rust-demo", on_hub: true, blocks: [kid] })]) },
    }));
    render(
      <Layout route={{ name: "block", blockId: "c-k", tab: "session" }}>
        <div>page</div>
      </Layout>,
    );
    const side = within(document.querySelector("aside") as HTMLElement);
    expect(side.queryByRole("region", { name: "main-rust-demo" })).toBeNull();
    const main = within(side.getByRole("region", { name: "main" }));
    expect(main.getByRole("button", { name: "1 settled" }).getAttribute("aria-expanded")).toBe("true");
    expect(main.getByText("Rust part").closest("a")!.getAttribute("aria-current")).toBe("page");
  });
});

describe("hierarchy", () => {
  it("lists the chats under their branch, newest work first", () => {
    const { side } = mount();
    const groups = side.getAllByRole("region").map((r) => r.getAttribute("aria-label"));
    expect(groups).toEqual(["Branches", "main", "feat/x"]);
    const x = within(side.getByRole("region", { name: "feat/x" }));
    expect(x.getByText("Add JWT")).toBeTruthy();
    // The branch's name goes to where you were on it: here, its newest chat.
    expect(x.getAllByRole("link")[0].getAttribute("href")).toBe("#/blocks/c-b");
  });

  it("has back and forward in the bar", () => {
    mount();
    expect(screen.getAllByRole("button", { name: "Back" }).length).toBeGreaterThan(0);
    expect((screen.getByRole("button", { name: "Forward" }) as HTMLButtonElement).disabled).toBe(true);
  });
});
