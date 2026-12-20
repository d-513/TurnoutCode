import { beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import { parseRoute, type Route } from "../../lib/router";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { getStrip, handOverTab } from "../../store/tabs";
import { block, graph, lane, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

/** The app's shell following the address, as `App` does. */
function mount(start: Route, o: { lanes?: ReturnType<typeof lane>[] } = {}) {
  const a = block({ id: "c-a", branch: "main", title: "Fix flaky test", updated_at: 20 });
  const b = block({ id: "c-b", branch: "feat/x", title: "Add JWT", updated_at: 10 });
  const c = block({ id: "c-c", branch: "main", title: "Docs", updated_at: 5 });
  appStore.set((s) => ({
    ...s,
    projects: [project()],
    nodes: [],
    graphs: { p1: graph(o.lanes ?? [lane({ branch: "main", blocks: [a, c] }), lane({ branch: "feat/x", parent_branch: "main", blocks: [b] })]) },
  }));
  const page = (route: Route) => (
    <Layout route={route}>
      <div>page</div>
    </Layout>
  );
  const view = render(page(start));
  const go = (to: Route | string) => {
    const route = typeof to === "string" ? parseRoute(to) : to;
    act(() => view.rerender(page(route)));
  };
  // Following a link or a close: render what the address now says.
  const follow = () => go(location.hash);
  const strip = () => screen.queryByRole("navigation", { name: "Open tabs" });
  const tabs = () => within(strip()!).getAllByRole("link").map((l) => `${l.hasAttribute("data-preview") ? "~" : ""}${l.querySelector("[data-label]")?.textContent}${l.getAttribute("aria-current") ? "*" : ""}`);
  return { go, follow, strip, tabs };
}

const chat = (id: string): Route => ({ name: "block", blockId: id, tab: "session" });

describe("open tabs", () => {
  it("has none until you open a place, and the Timeline is never one", () => {
    const { go, strip } = mount({ name: "project", projectId: "p1" });
    expect(strip()).toBeNull();
    go({ name: "code", projectId: "p1", branch: "feat/x" });
    expect(within(strip()!).getAllByRole("link")).toHaveLength(1);
    go({ name: "project", projectId: "p1" });
    // Still open, none of them is where you are.
    expect(within(strip()!).getByRole("link").getAttribute("aria-current")).toBeNull();
  });

  it("opens a preview that the next place replaces; working in it or a double click keeps it", async () => {
    const { go, tabs } = mount(chat("c-a"));
    expect(tabs()).toEqual(["~Fix flaky test*"]);
    go(chat("c-c"));
    expect(tabs()).toEqual(["~Docs*"]);
    // Typing on the page keeps it.
    fireEvent.input(document.querySelector("main")!);
    go({ name: "code", projectId: "p1" });
    expect(tabs()).toEqual(["Docs", "~Code*"]);
    await userEvent.dblClick(within(screen.getByRole("navigation", { name: "Open tabs" })).getByRole("link", { name: /^Code/ }));
    go(chat("c-b"));
    expect(tabs()).toEqual(["Docs", "Code", "~Add JWT*"]);
  });

  it("names each tab's branch only when they are on more than one", () => {
    const { go, strip } = mount(chat("c-a"));
    fireEvent.input(document.querySelector("main")!);
    go(chat("c-c"));
    expect(within(strip()!).queryByText("main")).toBeNull();
    fireEvent.input(document.querySelector("main")!);
    go(chat("c-b"));
    expect(within(strip()!).getAllByText("main")).toHaveLength(2);
    expect(within(strip()!).getByText("feat/x")).toBeTruthy();
  });

  it("closes with ×, a middle click or the menu, and goes to the neighbour, then home", async () => {
    const { go, follow, tabs } = mount(chat("c-a"));
    for (const r of [chat("c-c"), chat("c-b"), { name: "code", projectId: "p1" } as Route]) {
      fireEvent.input(document.querySelector("main")!);
      go(r);
    }
    expect(tabs()).toEqual(["Fix flaky test", "Docs", "Add JWT", "~Code*"]);
    go(chat("c-c"));
    await userEvent.click(screen.getByRole("button", { name: "Close Docs" }));
    follow();
    expect(tabs()).toEqual(["Fix flaky test", "Add JWT*", "~Code"]);
    fireEvent(within(screen.getByRole("navigation", { name: "Open tabs" })).getByRole("link", { name: /^Code/ }), new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }));
    expect(tabs()).toEqual(["Fix flaky test", "Add JWT*"]);
    fireEvent.contextMenu(within(screen.getByRole("navigation", { name: "Open tabs" })).getByRole("link", { name: /Add JWT/ }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Close others" }));
    expect(tabs()).toEqual(["Add JWT*"]);
    await userEvent.click(screen.getByRole("button", { name: "Close Add JWT" }));
    expect(location.hash).toBe("#/projects/p1");
    follow();
    expect(screen.queryByRole("navigation", { name: "Open tabs" })).toBeNull();
  });

  it("closes and moves with the keys a browser leaves free", () => {
    const { go, follow, tabs } = mount(chat("c-a"));
    fireEvent.input(document.querySelector("main")!);
    go(chat("c-b"));
    fireEvent.input(document.querySelector("main")!);
    fireEvent.keyDown(window, { key: "PageUp", code: "PageUp", altKey: true, shiftKey: true });
    expect(tabs()).toEqual(["Add JWT*", "Fix flaky test"]);
    fireEvent.keyDown(window, { key: "PageDown", code: "PageDown", altKey: true });
    follow();
    expect(tabs()).toEqual(["Add JWT", "Fix flaky test*"]);
    fireEvent.keyDown(window, { key: "w", code: "KeyW", altKey: true });
    follow();
    expect(tabs()).toEqual(["Add JWT*"]);
  });

  it("hands the New chat tab to the chat it started, keeps the tabs per project and drops a deleted chat's", () => {
    const { go, tabs } = mount(chat("c-a"));
    fireEvent.input(document.querySelector("main")!);
    go({ name: "new-chat", projectId: "p1", branch: "main" });
    expect(tabs()).toEqual(["Fix flaky test", "~New chat*"]);
    handOverTab();
    go(chat("c-c"));
    expect(tabs()).toEqual(["Fix flaky test", "Docs*"]);
    expect(JSON.parse(localStorage.getItem("turnout.tabs.p1")!).tabs.map((t: { key: string }) => t.key)).toEqual(["chat:c-a", "chat:c-c"]);
    // c-a is deleted.
    act(() => appStore.set((s) => ({ ...s, graphs: { p1: graph([lane({ branch: "main", blocks: [block({ id: "c-c", branch: "main", title: "Docs" })] })]) } })));
    expect(getStrip("p1").tabs.map((t) => t.key)).toEqual(["chat:c-c"]);
  });

  it("drags a tab to another place", () => {
    const { go, tabs } = mount(chat("c-a"));
    fireEvent.input(document.querySelector("main")!);
    go(chat("c-b"));
    fireEvent.input(document.querySelector("main")!);
    const [first, second] = screen.getByRole("navigation", { name: "Open tabs" }).querySelectorAll("[data-tab]");
    // The first tab over the second one's right half: after it. (jsdom has no boxes, so every point is past the middle.)
    fireEvent.dragStart(within(first as HTMLElement).getByRole("link"), { dataTransfer: { setData() {}, effectAllowed: "" } });
    fireEvent.dragOver(second);
    fireEvent.drop(screen.getByRole("navigation", { name: "Open tabs" }));
    expect(tabs()).toEqual(["Add JWT*", "Fix flaky test"]);
  });
});
