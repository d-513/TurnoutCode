import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { BranchCompare } from "../../bindings";
import { MergeDialog } from "../graph/MergeDialog";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { block, callBody, graph, mockFetch, pick, project } from "../../test/fixtures";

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

function mount(c: BranchCompare, result: unknown = {}) {
  const fetch = mockFetch({
    "GET /projects/p1/branches/compare": () => c,
    "POST /projects/p1/branches/merge": () => result,
    "POST /projects/p1/branches/push": () => ({ commit: "def5678" }),
    "GET /projects/p1/graph": () => graph([]),
  });
  render(<MergeDialog project={project()} head="feat/a" base="main" branches={["main", "feat/a"]} onClose={() => {}} />);
  return fetch;
}

describe("MergeDialog", () => {
  it("previews, merges, then offers to push", async () => {
    const fetch = mount(compare(), { outcome: "merged", commit: "def5678aaaa", conflicts: [] });
    expect(await screen.findByText("Add login")).toBeTruthy();
    expect(screen.getByText("src/login.ts")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Merge into main" }));
    expect(await screen.findByText("Merged into main")).toBeTruthy();
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toEqual({ head: "feat/a", base: "main", resolve_with_agent: false });
    await userEvent.click(screen.getByRole("button", { name: "Push main to origin" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/branches/push")).toEqual({ branch: "main" }));
    expect(await screen.findByText(/Origin is up to date/)).toBeTruthy();
  });

  it("hands conflicts to an agent and opens its chat", async () => {
    const fetch = mount(compare({ status: "conflicts", conflicts: ["src/app.ts"] }), {
      outcome: "conflicts",
      conflicts: ["src/app.ts"],
      chat: block({ id: "fix-1", kind: "merge" }),
    });
    expect(await screen.findByText("src/app.ts")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Merge into main" })).toBeNull();
    expect((screen.getByRole("switch", { name: "Finish the merge when it's resolved" }) as HTMLInputElement).checked).toBe(true);
    await pick("Agent", /^Codex/);
    await userEvent.click(screen.getByRole("button", { name: "Let an agent merge them" }));
    expect((await screen.findByRole("link", { name: "Open the chat" })).getAttribute("href")).toBe("#/blocks/fix-1");
    expect(callBody(fetch, "POST /projects/p1/branches/merge")).toEqual({ head: "feat/a", base: "main", resolve_with_agent: true, harness: "codex", auto_finish: true });
  });

  it("says why a merge can't happen right now", async () => {
    mount(compare({ blocked: "An agent is still working on feat/a." }));
    expect(await screen.findByText("An agent is still working on feat/a.")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Merge into main" }) as HTMLButtonElement).disabled).toBe(true);
  });
});
