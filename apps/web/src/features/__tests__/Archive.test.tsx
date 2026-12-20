// Merged is not over, archived is a choice: what the sidebar, the branch menu and the chat do about it.
import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Layout } from "../../components/Layout";
import type { BranchLane } from "../../bindings";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { useBranchActions } from "../graph/branchActions";
import { filterBranches } from "../graph/BranchPanel";
import { branchOptions } from "../graph/ChatComposer";
import { block, callBody, graph, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const merge = { head: "feat/x", base: "main", commit: "abc", merged_at: 5 };

function Items({ l, lanes }: { l: BranchLane; lanes: BranchLane[] }) {
  const { actions } = useBranchActions({ project: project(), graph: graph(lanes), nodes: [], onNewChat: () => {}, onCreated: () => {} });
  return (
    <ul>
      {actions.items(l).map((i, n) => (
        <li key={n}>{i === "separator" ? "-" : <button onClick={i.onSelect}>{i.label}</button>}</li>
      ))}
    </ul>
  );
}

describe("archiving", () => {
  it("a merged branch keeps every action but the merge it has nothing left to do for", () => {
    const main = lane({ branch: "main" });
    const feat = lane({ branch: "feat/x", parent_branch: "main", merged_into: merge, merges: [merge], on_hub: true });
    render(<Items l={feat} lanes={[main, feat]} />);
    for (const label of ["New chat", "New branch from here…", "Browse code", "Bring in main…", "Keep up to date with main", "Archive"]) expect(screen.getByText(label)).toBeTruthy();
    expect(screen.queryByText("Merge into main…")).toBeNull();
  });

  it("offers Merge into again once it has new commits", () => {
    const main = lane({ branch: "main" });
    const feat = lane({ branch: "feat/x", parent_branch: "main", merged_into: null, merges: [merge], on_hub: true });
    render(<Items l={feat} lanes={[main, feat]} />);
    expect(screen.getByText("Merge into main…")).toBeTruthy();
  });

  it("Archive and Unarchive ask the Hub, and are not for the default branch", async () => {
    const fetch = mockFetch({ "PUT /projects/p1/branches/archive": () => undefined, "GET /projects/p1/graph": () => graph([]) });
    const main = lane({ branch: "main", on_hub: true });
    const feat = lane({ branch: "feat/x", parent_branch: "main", on_hub: true });
    const { unmount } = render(<Items l={main} lanes={[main, feat]} />);
    expect(screen.queryByText("Archive")).toBeNull();
    unmount();
    const first = render(<Items l={feat} lanes={[main, feat]} />);
    await userEvent.click(screen.getByRole("button", { name: "Archive" }));
    await waitFor(() => expect(callBody(fetch, "PUT /projects/p1/branches/archive")).toEqual({ branches: ["feat/x"], archived: true }));
    first.unmount();
    const archived = { ...feat, archived_at: 5 };
    render(<Items l={archived} lanes={[main, archived]} />);
    expect(screen.queryByText("Archive")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Unarchive" }));
    const puts = () => fetch.mock.calls.filter(([u, init]) => String(u).endsWith("/branches/archive") && init?.method === "PUT").map(([, init]) => JSON.parse(String(init?.body)));
    await waitFor(() => expect(puts()).toEqual([{ branches: ["feat/x"], archived: true }, { branches: ["feat/x"], archived: false }]));
  });

  it("a refused Archive says why", async () => {
    mockFetch({ "PUT /projects/p1/branches/archive": () => new Response(JSON.stringify({ code: "conflict", message: "\"Chat\" is working on feat/x" }), { status: 409 }) });
    const main = lane({ branch: "main", on_hub: true });
    const feat = lane({ branch: "feat/x", parent_branch: "main", on_hub: true });
    render(<Items l={feat} lanes={[main, feat]} />);
    await userEvent.click(screen.getByRole("button", { name: "Archive" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toMatch(/Not archived.*working on feat\/x/));
  });

  it("archived branches are listed under their own filter, and not offered in pickers", () => {
    const lanes = [lane({ branch: "main" }), lane({ branch: "feat/x" }), lane({ branch: "feat/old", archived_at: 5 })];
    const o = { query: "", scope: null, defaultBranch: "main" };
    expect(filterBranches(lanes, { ...o, filter: "all" }).map((l) => l.branch)).toEqual(["main", "feat/x"]);
    expect(filterBranches(lanes, { ...o, filter: "archived" }).map((l) => l.branch)).toEqual(["feat/old"]);
    expect(branchOptions(["main", "feat/x", "feat/old"], lanes).map((o) => o.value)).toEqual(["main", "feat/x"]);
    // The branch a page is on stays in its own picker, so it never shows blank.
    expect(branchOptions(["main", "feat/x", "feat/old"], lanes, ["feat/old"]).map((o) => o.value)).toEqual(["main", "feat/x", "feat/old"]);
  });

  it("the chats of an archived branch wait under Archived in the sidebar, and open from there", async () => {
    const chat = block({ id: "old", branch: "feat/old", title: "Old work", status: "completed" });
    const live = block({ id: "new", branch: "feat/new", title: "New work", status: "completed" });
    appStore.set((s) => ({
      ...s,
      projects: [project()],
      nodes: [],
      graphs: { p1: graph([lane({ branch: "main" }), lane({ branch: "feat/old", parent_branch: "main", blocks: [chat], archived_at: 5 }), lane({ branch: "feat/new", parent_branch: "main", blocks: [live] })]) },
    }));
    render(
      <Layout route={{ name: "project", projectId: "p1" }}>
        <div>page</div>
      </Layout>,
    );
    const side = within(document.querySelector("aside") as HTMLElement);
    expect(side.getByText("New work")).toBeTruthy();
    expect(side.queryByText("Old work")).toBeNull();
    await userEvent.click(side.getByRole("button", { name: /Archived \(1\)/ }));
    expect(side.getByText("Old work")).toBeTruthy();
  });
});
