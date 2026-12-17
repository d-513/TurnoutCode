import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { BranchCompare, MergeBranchesResponse } from "../../bindings";
import { BringTogetherDialog } from "../graph/BringTogether";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, pick, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const compare = (o: Partial<BranchCompare> = {}): BranchCompare => ({
  head: "feat/a",
  base: "main",
  status: "clean",
  commits: ["abc1234 Add login"],
  behind: 1,
  files: [{ path: "src/login.ts", added: 12, deleted: 1 }],
  conflicts: [],
  uncommitted: [],
  blocked: null,
  ...o,
});

const result = (o: Partial<MergeBranchesResponse>): MergeBranchesResponse => ({
  outcome: "merged",
  commit: null,
  merged: [],
  stopped_at: null,
  conflicts: [],
  remaining: [],
  chat: null,
  ...o,
});

function mount(preview: BranchCompare[], res: MergeBranchesResponse, heads = ["feat/a"]) {
  const fetch = mockFetch({
    "POST /projects/p1/branches/merge/preview": () => preview,
    "POST /projects/p1/branches/merge": () => res,
    "POST /projects/p1/branches/push": () => ({ commit: "def5678" }),
    "GET /projects/p1/graph": () => graph([]),
  });
  render(<BringTogetherDialog project={project()} heads={heads} base="main" branches={["main", "feat/a", "feat/b", "feat/c"]} onClose={() => {}} />);
  return fetch;
}

describe("BringTogetherDialog", () => {
  it("previews one branch, brings it in with one click, then offers to push", async () => {
    const fetch = mount([compare()], result({ commit: "def5678aaaa", merged: ["feat/a"] }));
    expect(await screen.findByText("Add login")).toBeTruthy();
    expect(screen.getByText("src/login.ts")).toBeTruthy();
    expect(screen.getByText(/One click, no agent/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Bring into main" }));
    expect(await screen.findByText("Brought into main")).toBeTruthy();
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toEqual({ heads: ["feat/a"], base: "main", message: null, reconcile: null, archive: false });
    await userEvent.click(screen.getByRole("button", { name: "Push main to origin" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/branches/push")).toEqual({ branch: "main" }));
    expect(await screen.findByText(/Origin is up to date/)).toBeTruthy();
  });

  it("doesn't archive what it merges unless asked, like git branch -d is a choice", async () => {
    const fetch = mount([compare()], result({ commit: "def5678aaaa", merged: ["feat/a"] }));
    expect(await screen.findByText("Add login")).toBeTruthy();
    const box = screen.getByRole("checkbox", { name: /Archive feat\/a after merging/ }) as HTMLInputElement;
    expect(box.checked).toBe(false);
    await userEvent.click(box);
    await userEvent.click(screen.getByRole("button", { name: "Bring into main" }));
    expect(await screen.findByText("Brought into main")).toBeTruthy();
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toMatchObject({ heads: ["feat/a"], archive: true });
    expect(screen.getByText(/They are archived now/)).toBeTruthy();
  });

  it("shows several in the Hub's order and stops at the first conflict with a Reconcile step in an existing chat", async () => {
    const g = graph([lane({ branch: "main", blocks: [block({ id: "talk", title: "Talk about main", branch: "main", status: "completed" })] })]);
    appStore.set((s) => ({ ...s, graphs: { p1: g } }));
    const fetch = mount(
      [compare({ head: "feat/b", status: "fast_forward" }), compare({ head: "feat/a", status: "conflicts", conflicts: ["src/app.ts"] }), compare({ head: "feat/c" })],
      result({ outcome: "conflicts", merged: ["feat/b"], stopped_at: "feat/a", conflicts: ["src/app.ts"], remaining: ["feat/c"], chat: block({ id: "talk", branch: "main", reconciling: true }) }),
      ["feat/a", "feat/b", "feat/c"],
    );
    const list = await screen.findByRole("list", { name: "Branches to bring in" });
    await waitFor(() => expect(within(list).getAllByRole("listitem").map((li) => li.textContent)).toEqual([expect.stringContaining("feat/b"), expect.stringContaining("feat/a"), expect.stringContaining("feat/c")]));
    expect(screen.getByText(/both changed 1 file/)).toBeTruthy();
    expect(screen.getByText("src/app.ts")).toBeTruthy();
    await pick("Finish it in", /^Talk about main/);
    await userEvent.click(screen.getByRole("switch", { name: "Let me look before it's committed" }));
    await userEvent.click(screen.getByRole("button", { name: "Bring in, then reconcile" }));
    expect((await screen.findByRole("link", { name: "Open the chat" })).getAttribute("href")).toBe("#/blocks/talk");
    expect(screen.getByText(/Then feat\/c follows/)).toBeTruthy();
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toEqual({
      heads: ["feat/a", "feat/b", "feat/c"],
      base: "main",
      message: null,
      archive: false,
      reconcile: { chat: "talk", harness: null, approve: true },
    });
  });

  it("starts a new chat with the chosen agent", async () => {
    const fetch = mount(
      [compare({ status: "conflicts", conflicts: ["src/app.ts"] })],
      result({ outcome: "conflicts", stopped_at: "feat/a", conflicts: ["src/app.ts"], chat: block({ id: "fix-1", branch: "main", reconciling: true }) }),
    );
    expect(await screen.findByText("src/app.ts")).toBeTruthy();
    await pick("Agent", /^Codex/);
    await userEvent.click(screen.getByRole("button", { name: "Reconcile" }));
    expect((await screen.findByRole("link", { name: "Open the chat" })).getAttribute("href")).toBe("#/blocks/fix-1");
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toEqual({
      heads: ["feat/a"],
      base: "main",
      message: null,
      archive: false,
      reconcile: { chat: null, harness: "codex", approve: false },
    });
  });

  it("says why it can't happen right now", async () => {
    mount([compare({ blocked: "An agent is still working on feat/a." })], result({}));
    expect(await screen.findByText("An agent is still working on feat/a.")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Bring into main" }) as HTMLButtonElement).disabled).toBe(true);
  });
});

describe("BringTogetherDialog with many branches", () => {
  it("draws only the rows in view and finds branches to add", async () => {
    const many = Array.from({ length: 400 }, (_, i) => `feat/b${i}`);
    const fetch = mockFetch({
      "POST /projects/p1/branches/merge/preview": (b) => (b as { heads: string[] }).heads.map((head) => compare({ head })),
      "GET /projects/p1/graph": () => graph([]),
    });
    render(<BringTogetherDialog project={project()} heads={many.slice(0, 300)} base="main" branches={["main", ...many]} onClose={() => {}} />);
    const list = await screen.findByRole("list", { name: "Branches to bring in" });
    expect(within(list).getAllByRole("listitem").length).toBeLessThan(60);
    await userEvent.click(screen.getByRole("button", { name: "Add branches" }));
    await userEvent.type(screen.getByRole("searchbox", { name: "Find a branch" }), "b399");
    const choose = screen.getByRole("list", { name: "Branches you can bring in" });
    await userEvent.click(within(choose).getByRole("checkbox", { name: /feat\/b399/ }));
    const last = () => JSON.parse(String(fetch.mock.calls.filter(([u]) => String(u).includes("merge/preview")).at(-1)![1]?.body)).heads;
    await waitFor(() => expect(last()).toContain("feat/b399"));
  });
});
