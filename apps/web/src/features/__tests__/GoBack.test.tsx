import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { UndoPoint } from "../../bindings";
import { GoBackDialog, effect } from "../graph/GoBackDialog";
import { undoes } from "../blocks/Revise";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { callBody, graph, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const point = (o: Partial<UndoPoint> = {}): UndoPoint => ({
  id: "u1",
  branch: "main",
  at: Date.now() - 120_000,
  commit: { sha: "abc1234ffff", subject: "Fix login", body: "", author: "A", committed_at: 0, parents: [], on_origin: false },
  reason: "rewritten",
  by: "laptop",
  brings_back: 2,
  drops: 0,
  files: 1,
  ...o,
});

describe("Go back to…", () => {
  it("lists where the branch was and goes back there", async () => {
    const fetch = mockFetch({
      "GET /projects/p1/branches/undo": () => [point()],
      "POST /projects/p1/branches/undo": () => [point({ id: "u2", reason: "went_back", brings_back: 0, drops: 2, files: 0 }), point()],
      "GET /projects/p1/graph": () => graph([]),
    });
    render(<GoBackDialog project={project()} branch="main" onClose={() => {}} />);
    expect(await screen.findByText("Rewritten")).toBeTruthy();
    expect(screen.getByText("Brings back 2 commits, puts back 1 uncommitted file")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Go back" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/branches/undo")).toEqual({ branch: "main", point: "u1" }));
    expect(await screen.findByText("Before going back")).toBeTruthy();
    expect(screen.getByText("Takes off 2 commits")).toBeTruthy();
  });

  it("says when there is nothing to go back to", async () => {
    mockFetch({ "GET /projects/p1/branches/undo": () => [] });
    render(<GoBackDialog project={project()} branch="main" onClose={() => {}} />);
    expect(await screen.findByText(/has only moved forward/)).toBeTruthy();
  });

  it("words effects and what a rewind with files undoes", () => {
    expect(effect(point({ brings_back: 0, drops: 0, files: 0 }))).toBe("Changes nothing");
    expect(undoes({ unavailable: null, commits: 1, uncommitted: true, others: [{ block_id: "b2", title: "Fix login", changes: 2 }] })).toBe(
      "Takes off 1 commit, drops uncommitted changes, also undoes 2 changes by Fix login. Go back to… on the branch brings it all back.",
    );
    expect(undoes({ unavailable: "Not known for this message.", commits: 0, uncommitted: false, others: [] })).toBe("Not known for this message.");
  });
});
