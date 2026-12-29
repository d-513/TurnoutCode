import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CommitCi, GraphCommit, LaneCommits } from "../../bindings";
import { BranchGraph } from "../graph/BranchGraph";
import { setToken } from "../../api/client";
import { handleServerEvent, resetAppStore } from "../../store/app";
import { block, graph, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

afterEach(() => {
  cleanup();
});

const NOW = Date.now();

const failedCi: CommitCi = {
  state: "failed",
  updated_at: NOW - 10_000,
  checks: [
    {
      name: "build",
      state: "failed",
      result: "failure",
      url: "https://github.com/o/r/actions/runs/101",
      title: "Compilation error",
      started_at: "2026-12-01T10:00:00Z",
      finished_at: "2026-12-01T10:01:12Z",
    },
    {
      name: "test",
      state: "passed",
      result: "success",
      url: "https://github.com/o/r/actions/runs/102",
      title: null,
      started_at: "2026-12-01T10:00:00Z",
      finished_at: "2026-12-01T10:00:45Z",
    },
    {
      name: "lint",
      state: "passed",
      result: "success",
      url: null,
      title: null,
      started_at: null,
      finished_at: null,
    },
  ],
};

const runningCi: CommitCi = {
  state: "running",
  updated_at: NOW - 5_000,
  checks: [
    {
      name: "ci / test",
      state: "running",
      result: "running",
      url: "https://gitlab.example/o/r/-/jobs/5",
      title: null,
      started_at: "2026-12-01T10:02:00Z",
      finished_at: null,
    },
  ],
};

function mountTimeline(commits: GraphCommit[]) {
  const tip = {
    sha: commits[0].sha,
    subject: commits[0].subject,
    body: "",
    author: commits[0].author,
    committed_at: commits[0].at,
    parents: commits[0].parents,
    on_origin: true,
  };
  const chat = block({
    branch: "main",
    created_at: NOW - 3 * 3_600_000,
    updated_at: NOW - 60_000,
    status: "completed",
  });
  const g = graph([lane({ branch: "main", tip, blocks: [chat], last_activity_at: NOW - 60_000 })]);
  mockFetch({
    "POST /projects/p1/graph/commits": (): LaneCommits[] => [{ branch: "main", commits, more: false }],
  });
  return render(<BranchGraph project={project()} graph={g} nodes={[]} />);
}

describe("Timeline commit CI/CD intelligence", () => {
  it("shows CI indicator, hover summary in Peek, and opens check details Popover with external links", async () => {
    const c1: GraphCommit = {
      sha: "aaaa111222333",
      parents: ["bbbb111222333"],
      author: "Anna",
      subject: "Fix build pipeline",
      at: NOW - 20 * 60_000,
      ci: failedCi,
    };
    const c2: GraphCommit = {
      sha: "bbbb111222333",
      parents: [],
      author: "Anna",
      subject: "Initial commit",
      at: NOW - 2 * 3_600_000,
      ci: {
        state: "passed",
        updated_at: NOW - 60_000,
        checks: [{ name: "test", state: "passed", result: "success", url: "https://gitea.example/o/r/actions/1" }],
      },
    };
    mountTimeline([c1, c2]);

    const marks = await screen.findAllByTestId("commit");
    expect(marks).toHaveLength(2);
    const failedMark = marks.find((m) => m.getAttribute("data-ci") === "failed")!;
    const passedMark = marks.find((m) => m.getAttribute("data-ci") === "passed")!;
    expect(failedMark).toBeTruthy();
    expect(passedMark).toBeTruthy();
    expect(failedMark.getAttribute("aria-label")).toContain("2/3 checks passed, build failed");

    // Hovering displays the commit's CI summary in Peek.
    fireEvent.pointerMove(failedMark, { pointerType: "mouse", clientX: 100, clientY: 100 });
    const peek = await screen.findByTestId("peek");
    expect(peek.textContent).toContain("Fix build pipeline");
    expect(peek.textContent).toContain("2/3 checks passed, build failed");

    // Clicking opens the checks Popover with links to logs and a link to Code.
    await userEvent.click(failedMark);
    const menu = screen.getByRole("menu", { name: /Checks for commit aaaa111/ });
    const buildLink = within(menu).getByRole("link", { name: /build/ });
    expect(buildLink.getAttribute("href")).toBe("https://github.com/o/r/actions/runs/101");
    expect(buildLink.getAttribute("target")).toBe("_blank");
    expect(buildLink.textContent).toContain("Compilation error");
    expect(buildLink.textContent).toContain("1m 12s");
    expect(within(menu).getByRole("link", { name: /test/ }).getAttribute("href")).toBe(
      "https://github.com/o/r/actions/runs/102",
    );
    expect(within(menu).getByText("lint")).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: "View commit in Code" })).toBeTruthy();
  });

  it("updates a commit's CI status live when commit_ci_updated arrives over WebSocket", async () => {
    const c1: GraphCommit = {
      sha: "cccc999888777",
      parents: [],
      author: "Anna",
      subject: "Live CI update",
      at: NOW - 10 * 60_000,
      ci: runningCi,
    };
    mountTimeline([c1]);

    const mark = await screen.findByTestId("commit");
    expect(mark.getAttribute("data-ci")).toBe("running");

    act(() => {
      handleServerEvent({
        type: "commit_ci_updated",
        project_id: "p1",
        updates: [
          {
            sha: c1.sha,
            ci: {
              state: "passed",
              updated_at: NOW,
              checks: [{ name: "ci / test", state: "passed", result: "success", url: "https://gitlab.example/o/r/-/jobs/5" }],
            },
          },
        ],
      });
    });

    await waitFor(() => expect(screen.getByTestId("commit").getAttribute("data-ci")).toBe("passed"));
    expect(screen.getByTestId("commit").getAttribute("aria-label")).toContain("1 check passed");
  });
});
