import { beforeEach, describe, expect, it } from "vitest";
import { render, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { isSettled } from "../../store/settled";
import { block, graph, lane, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

function mount() {
  const a = block({ id: "c-a", branch: "main", kind: "chat", title: "Fix flaky test", updated_at: 20 });
  const b = block({ id: "c-b", branch: "feat/x", kind: "chat", title: "Add JWT", updated_at: 10 });
  appStore.set((s) => ({
    ...s,
    projects: [project(), project({ id: "p2", name: "web" })],
    nodes: [],
    graphs: { p1: graph([lane({ branch: "main", blocks: [a] }), lane({ branch: "feat/x", parent_branch: "main", blocks: [b] })]) },
  }));
  render(
    <Layout route={{ name: "project", projectId: "p1" }}>
      <div>timeline</div>
    </Layout>,
  );
  const aside = document.querySelector("aside")!;
  return { a, b, side: within(aside as HTMLElement) };
}

describe("project-locked sidebar", () => {
  it("shows the project switcher, Timeline, New chat and active chats — not the top-level nav", () => {
    const { side } = mount();
    expect(side.getByRole("button", { name: "Switch project (current: api)" })).toBeTruthy();
    const nav = side.getByRole("navigation", { name: "Project" });
    expect(within(nav).getByRole("link", { name: /Timeline/ })).toBeTruthy();
    expect(within(nav).getByRole("button", { name: /New chat/ })).toBeTruthy();
    expect(side.queryByRole("navigation", { name: "Main" })).toBeNull();
    expect(side.queryByRole("link", { name: /^Projects$/ })).toBeNull();
    const chats = within(side.getByRole("region", { name: "Chats" }));
    expect(chats.getByText("Fix flaky test")).toBeTruthy();
    expect(chats.getByText("Add JWT")).toBeTruthy();
    expect(chats.getByLabelText("2 active chats")).toBeTruthy();
  });

  it("settling moves a chat into the collapsed Settled drawer; restoring brings it back", async () => {
    const { a, side } = mount();
    const chats = () => within(side.getByRole("region", { name: "Chats" }));
    const row = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(row).getByRole("button", { name: "Settle chat" }));
    expect(isSettled(a.id)).toBe(true);
    expect(chats().getByLabelText("1 active chats")).toBeTruthy();
    // Collapsed by default: the settled chat is hidden until the drawer opens.
    const drawer = chats().getByRole("button", { name: "Settled (1)" });
    expect(drawer.getAttribute("aria-expanded")).toBe("false");
    expect(chats().queryByText("Fix flaky test")).toBeNull();
    await userEvent.click(drawer);
    const settledRow = chats().getByText("Fix flaky test").closest("li")!;
    await userEvent.click(within(settledRow).getByRole("button", { name: "Restore chat" }));
    expect(isSettled(a.id)).toBe(false);
    await waitFor(() => expect(chats().queryByRole("button", { name: /Settled \(/ })).toBeNull());
    expect(chats().getByLabelText("2 active chats")).toBeTruthy();
  });
});
