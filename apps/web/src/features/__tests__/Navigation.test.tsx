import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import type { Route } from "../../lib/router";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { getMemory } from "../../store/remembered";
import { block, graph, lane, project } from "../../test/fixtures";

/** jsdom has no screen: say whether the shell is the phone's or the desk's (`desk:` in index.css). */
function phone(on: boolean) {
  const real = window.matchMedia;
  window.matchMedia = ((q: string) => ({ ...real(q), matches: q.includes("48rem") ? !on : false, addEventListener() {}, removeEventListener() {} })) as typeof window.matchMedia;
  return () => (window.matchMedia = real);
}

const a = block({ id: "c-a", branch: "main", title: "Fix flaky test", updated_at: 20 });
const b = block({ id: "c-b", branch: "feat/x", title: "Add JWT", updated_at: 10 });
const w = block({ id: "c-w", project_id: "p2", branch: "main", title: "Rate limit", status: "needs_approval", updated_at: 5 });

beforeEach(() => {
  setToken("t");
  resetAppStore();
  appStore.set((s) => ({
    ...s,
    projects: [project(), project({ id: "p2", name: "web" })],
    nodes: [],
    graphs: {
      p1: graph([lane({ branch: "main", blocks: [a], on_hub: true }), lane({ branch: "feat/x", parent_branch: "main", blocks: [b], on_hub: true })]),
      p2: { ...graph([lane({ branch: "main", blocks: [w] })]), project_id: "p2" },
    },
  }));
});

function mount(start: Route) {
  const page = (route: Route) => (
    <Layout route={route}>
      <div>page</div>
    </Layout>
  );
  const r = render(page(start));
  return { go: (route: Route) => r.rerender(page(route)) };
}

const crumbs = () => within(screen.getByRole("navigation", { name: "Breadcrumb" }));

describe("navigation: project › branch › place", () => {
  let restore = () => {};
  beforeEach(() => (restore = phone(false)));
  afterEach(() => restore());

  it("says where you are: project, the branch's switcher, the place", () => {
    mount({ name: "code", projectId: "p1", branch: "feat/x" });
    const items = crumbs().getAllByRole("listitem").map((li) => li.textContent);
    expect(items[0]).toMatch(/api$/);
    expect(items[1]).toContain("feat/x");
    expect(items[2]).toBe("Code");
    expect(crumbs().getByRole("button", { name: "Branch: feat/x" })).toBeTruthy();
  });

  it("has the branch's four places, always, and the project's three at project level", () => {
    const { go } = mount({ name: "code", projectId: "p1", branch: "feat/x" });
    const row = () => within(screen.getByRole("navigation", { name: /^Places of/ }));
    expect(row().getAllByRole("link").map((l) => l.textContent)).toEqual(["Chat", "Code", "Terminal", "App"]);
    expect(row().getByRole("link", { name: "Code" }).getAttribute("aria-current")).toBe("page");
    expect(row().getByRole("link", { name: "Chat" }).getAttribute("href")).toBe("#/blocks/c-b");
    go({ name: "artifacts", projectId: "p1" });
    expect(row().getAllByRole("link").map((l) => l.textContent)).toEqual(["Timeline", "Artifacts", "Dashboards"]);
    expect(row().getByRole("link", { name: "Dashboards" }).getAttribute("href")).toBe("#/projects/p1/dashboards");
    fireEvent.keyDown(window, { key: "3", ctrlKey: true });
    expect(location.hash).toBe("#/projects/p1/dashboards");
    go({ name: "dashboards", projectId: "p1", dashboard: "fan-out" });
    expect(crumbs().getByText("Dashboards").getAttribute("aria-current")).toBe("page");
    expect(within(document.querySelector("aside")!).getByRole("link", { name: "Dashboards" }).getAttribute("aria-current")).toBe("page");
    expect(getMemory("p1").dashboard).toBe("fan-out");
  });

  it("offers per-project settings beside the project switcher and returns to where you were", () => {
    location.hash = "#/projects/p1/code?branch=feat%2Fx";
    const { go } = mount({ name: "code", projectId: "p1", branch: "feat/x" });
    const side = within(document.querySelector("aside")!);
    const gear = side.getByRole("link", { name: "Project settings for api" });
    expect(gear.getAttribute("href")).toBe("#/projects/p1/settings");
    go({ name: "project-settings", projectId: "p1" });
    expect(gear.getAttribute("aria-current")).toBe("page");
    expect(crumbs().getByText("Settings").getAttribute("aria-current")).toBe("page");
    const back = screen.getByRole("link", { name: /Back to\s*api › feat\/x › Code/ });
    expect(back.getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fx");
  });

  it("switching branch keeps the place, and the file you had there", async () => {
    const { go } = mount({ name: "code", projectId: "p1", branch: "main", path: "src/lib.rs" });
    go({ name: "code", projectId: "p1", branch: "feat/x", path: "README.md" });
    expect(getMemory("p1").branches.main).toMatchObject({ place: "code", path: "src/lib.rs" });
    await userEvent.click(crumbs().getByRole("button", { name: "Branch: feat/x" }));
    await userEvent.click(screen.getByRole("option", { name: /^main/ }));
    expect(location.hash).toBe("#/projects/p1/code?branch=main&path=src%2Flib.rs");
  });

  it("lists branches with their chats in the sidebar, and a branch goes back to where you were", () => {
    const { go } = mount({ name: "terminal", projectId: "p1", branch: "feat/x" });
    go({ name: "project", projectId: "p1" });
    const side = within(document.querySelector("aside")!);
    const x = within(side.getByRole("region", { name: "feat/x" }));
    expect(x.getByRole("link", { name: /Add JWT/ })).toBeTruthy();
    expect(x.getAllByRole("link")[0].getAttribute("href")).toBe("#/projects/p1/terminal?branch=feat%2Fx");
    for (const gone of [/^Code$/, /^Terminal$/, /^Application$/]) expect(side.queryByRole("link", { name: gone })).toBeNull();
  });

  it("counts the chats that need you in every project, and N goes to the next", async () => {
    mount({ name: "code", projectId: "p1", branch: "main" });
    const count = screen.getByRole("button", { name: "1 chat needs you" });
    await userEvent.click(count);
    expect(within(screen.getByRole("menu", { name: "Needs you" })).getByRole("menuitem", { name: /Rate limit/ }).getAttribute("href")).toBe("#/blocks/c-w");
    await userEvent.keyboard("{Escape}");
    fireEvent.keyDown(window, { key: "n" });
    expect(location.hash).toBe("#/blocks/c-w");
  });

  it("Ctrl+2 goes to the branch's Code", () => {
    mount({ name: "terminal", projectId: "p1", branch: "feat/x" });
    fireEvent.keyDown(window, { key: "2", ctrlKey: true });
    expect(location.hash).toBe("#/projects/p1/code?branch=feat%2Fx");
  });

  it("Settings offers the way back to exactly where you were", () => {
    location.hash = "#/projects/p1/code?branch=feat%2Fx";
    const { go } = mount({ name: "code", projectId: "p1", branch: "feat/x" });
    go({ name: "settings" });
    const back = screen.getByRole("link", { name: /Back to\s*api › feat\/x › Code/ });
    expect(back.getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fx");
  });

  it("on a phone: the branch is the bar's title, and the bottom bar has the tree and the places", () => {
    restore();
    restore = phone(true);
    mount({ name: "code", projectId: "p1", branch: "feat/x" });
    expect(screen.queryByRole("navigation", { name: "Breadcrumb" })).toBeNull();
    expect(screen.getByRole("button", { name: "Branch: feat/x" }).closest("header")).toBeTruthy();
    const bottom = within(screen.getByRole("navigation", { name: "Places" }));
    expect(bottom.getByRole("button", { name: /Tree/ })).toBeTruthy();
    expect(bottom.getAllByRole("link").map((l) => l.textContent)).toEqual(["Chat", "Code", "Terminal", "App"]);
  });

  it("shows meaningful branch entries with monograms and rich tooltips when the sidebar is collapsed", async () => {
    localStorage.removeItem("turnout.sidebar.collapsed");
    mount({ name: "code", projectId: "p1", branch: "feat/x" });
    const aside = document.querySelector("aside")!;
    await userEvent.click(within(aside).getByRole("button", { name: "Collapse sidebar" }));

    const branches = within(within(aside).getByRole("region", { name: "Branches" }));
    const mainLink = branches.getByRole("link", { name: /main/ });
    const featLink = branches.getByRole("link", { name: /feat\/x/ });

    expect(mainLink.textContent).toBe("ma");
    expect(featLink.textContent).toBe("x");
    expect(featLink.getAttribute("aria-current")).toBe("page");
    expect(mainLink.getAttribute("title")).toContain("main");
    expect(mainLink.getAttribute("title")).toContain("Fix flaky test");
    expect(featLink.getAttribute("title")).toContain("feat/x");
    expect(featLink.getAttribute("title")).toContain("Add JWT");

    localStorage.removeItem("turnout.sidebar.collapsed");
  });
});
