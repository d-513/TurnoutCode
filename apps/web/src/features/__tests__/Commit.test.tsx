import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import type { BranchLane, CommitSuggestion } from "../../bindings";
import { CommitWidget, forgetSuggestions } from "../commit/Commit";
import { useBranchActions } from "../graph/branchActions";
import { block, callBody, graph, lane, mockFetch, project } from "../../test/fixtures";

const dirty = { files: 2, node_name: "laptop", node_online: true, synced_at: 5, unfinished: null };
const diff = {
  commit: null,
  truncated: false,
  files: [
    { path: "src/app.ts", old_path: null, status: "modified", added: 3, deleted: 1, binary: false, patch: null },
    { path: "README.md", old_path: null, status: "added", added: 2, deleted: 0, binary: false, patch: null },
  ],
};
const committed = { outcome: "committed", push_error: null, commit: { sha: "abcdef123", subject: "x", body: "", author: "a", committed_at: 0, parents: [], on_origin: false } };

/** The suggestion arrives when the test says so. */
function later() {
  let give: (s: CommitSuggestion) => void = () => {};
  const p = new Promise<CommitSuggestion>((r) => (give = r));
  const body = new ReadableStream({
    async start(c) {
      c.enqueue(new TextEncoder().encode(JSON.stringify(await p)));
      c.close();
    },
  });
  return { give, res: new Response(body, { headers: { "Content-Type": "application/json" } }) };
}

beforeEach(forgetSuggestions);

describe("unified CommitWidget", () => {
  it("opens inline with files, fills in the suggestion, commits and pushes without redirecting to Code, and links to inspect diffs", async () => {
    const s = later();
    const fetch = mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => s.res,
      "POST /projects/p1/code/commit": () => committed,
      "GET /projects/p1/graph": () => graph([]),
    });
    location.hash = "#/blocks/b1";
    render(<CommitWidget project={project({ origin_url: "git@x:y.git" })} lane={lane({ dirty })} dirty={dirty} projectId="p1" branch="main" />);
    const trigger = screen.getByTestId("uncommitted");
    expect(trigger.textContent).toContain("2 uncommitted");
    expect(trigger.textContent).not.toContain("Commit");
    await userEvent.click(trigger);
    expect(location.hash).toBe("#/blocks/b1");

    const dialog = await screen.findByRole("dialog", { name: "Commit on main" });
    expect(within(dialog).getByRole("link", { name: "Inspect diff" }).getAttribute("href")).toBe("#/projects/p1/code?branch=main&view=changes");
    expect(await within(dialog).findByText("app.ts")).toBeTruthy();
    expect(within(dialog).getByText("2 files")).toBeTruthy();
    expect(within(dialog).getByText("Writing a suggestion")).toBeTruthy();

    s.give({ message: "Explain the app", agent: "claude_code", groups: [] });
    const box = within(dialog).getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("Explain the app"));
    expect(within(dialog).getByText("Suggested by Claude Code")).toBeTruthy();

    await userEvent.click(within(dialog).getByRole("button", { name: "Commit and push" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "main", message: "Explain the app", push: true }));
    expect(location.hash).toBe("#/blocks/b1");
    expect(screen.queryByRole("dialog", { name: "Commit on main" })).toBeNull();
  });

  it("never replaces what the user typed and omits push without origin", async () => {
    const s = later();
    mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => s.res,
    });
    render(<CommitWidget project={project({ origin_url: null })} lane={lane({ dirty })} dirty={dirty} projectId="p1" branch="main" />);
    await userEvent.click(screen.getByTestId("uncommitted"));
    const dialog = await screen.findByRole("dialog", { name: "Commit on main" });
    const box = within(dialog).getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await userEvent.type(box, "Mine");
    s.give({ message: "Update app.ts and README.md", agent: null, groups: [] });
    expect(await within(dialog).findByText("Suggested from the changed files")).toBeTruthy();
    expect(box.value).toBe("Mine");
    expect(within(dialog).queryByRole("button", { name: "Commit and push" })).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "Use the suggestion" }));
    expect(box.value).toBe("Update app.ts and README.md");
  });

  it("offers to split work that is clearly several things into commits made by an agent", async () => {
    const groups = [
      { message: "Explain the app", files: ["README.md"] },
      { message: "Fix the counter", files: ["src/app.ts"] },
    ];
    const fetch = mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => ({ message: "Fix the counter and explain the app", agent: "codex", groups }),
      "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "split-1" }),
    });
    render(<CommitWidget project={project()} lane={lane({ branch: "feat/c", dirty })} dirty={dirty} projectId="p1" branch="feat/c" />);
    await userEvent.click(screen.getByTestId("uncommitted"));
    await userEvent.click(await screen.findByRole("button", { name: "Split into 2 commits" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/split-1"));
    const req = callBody(fetch, "POST /projects/p1/blocks") as { branch: string; harness: string; parent_branch: null; prompt: string; title: string };
    expect(req).toMatchObject({ branch: "feat/c", harness: "codex", parent_branch: null, title: "Split into 2 commits" });
    expect(req.prompt).toContain("1. Explain the app\n   Files: `README.md`");
    expect(req.prompt).toContain("Don't change any code");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("waits for the agent's turn, says so, and can be called off", async () => {
    const fetch = mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => ({ message: "Tidy", agent: null }),
      "POST /projects/p1/code/commit": () => ({ outcome: "queued", pending: { message: "Tidy", push: false, queued_at: 0 } }),
      "DELETE /projects/p1/code/commit": () => new Response(null, { status: 204 }),
      "GET /projects/p1/graph": () => graph([]),
    });
    const working = lane({ dirty, blocks: [block({ status: "running" })] });
    const { rerender } = render(<CommitWidget project={project()} lane={working} dirty={dirty} projectId="p1" branch="main" />);
    const trigger = screen.getByTestId("uncommitted");
    expect(trigger.textContent).toContain("2 uncommitted");
    expect(trigger.textContent).not.toContain("Commit");
    await userEvent.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Commit on main" });
    expect(within(dialog).getByText(/The commit is made when its turn ends/)).toBeTruthy();
    const box = within(dialog).getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("Tidy"));
    await userEvent.click(within(dialog).getByRole("button", { name: "Commit after this turn" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "main", message: "Tidy", push: false }));
    rerender(
      <CommitWidget
        project={project()}
        lane={{ ...working, pending_commit: { message: "Tidy", push: false, queued_at: 0 } }}
        dirty={dirty}
        projectId="p1"
        branch="main"
      />,
    );
    expect(screen.getByText("Commits after this turn")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(fetch.mock.calls.some(([u, i]) => String(u).includes("/code/commit?branch=main") && i?.method === "DELETE")).toBe(true));
  });

  it("shows an unfinished label in compact sizes when there are 0 changed files", () => {
    const unfinishedOnly = { files: 0, node_name: "laptop", node_online: true, synced_at: 5, unfinished: { kind: "merge" as const, theirs: "main", conflicts: [] } };
    const { rerender } = render(
      <CommitWidget project={project()} lane={lane({ dirty: unfinishedOnly })} dirty={unfinishedOnly} projectId="p1" branch="feat/m" size="label" />,
    );
    expect(screen.getByTestId("uncommitted").textContent).toBe("Unfinished merge");
    rerender(<CommitWidget project={project()} lane={lane({ dirty: unfinishedOnly })} dirty={unfinishedOnly} projectId="p1" branch="feat/m" size="count" />);
    expect(screen.getByTestId("uncommitted").textContent).toBe("merge");
  });

  it("is nothing without uncommitted work", () => {
    render(<CommitWidget project={project()} lane={lane()} dirty={null} projectId="p1" branch="main" />);
    expect(screen.queryByRole("button")).toBeNull();
  });
});

describe("branch actions", () => {
  function Items({ l }: { l: BranchLane }) {
    const { actions } = useBranchActions({ project: project(), graph: graph([l]), nodes: [], onNewChat: () => {}, onCreated: () => {} });
    return (
      <ul>
        {actions.items(l).map((i, n) => (
          <li key={n}>{i === "separator" ? "-" : i.label}</li>
        ))}
      </ul>
    );
  }

  it("offers committing where there is something to commit", () => {
    const { rerender } = render(<Items l={lane({ dirty })} />);
    expect(screen.getByText("Commit…")).toBeTruthy();
    rerender(<Items l={lane({ dirty, blocks: [block({ status: "running" })] })} />);
    expect(screen.getByText("Commit after this turn…")).toBeTruthy();
    rerender(<Items l={lane({ dirty, pending_commit: { message: "x", push: false, queued_at: 0 } })} />);
    expect(screen.getByText("Don't commit after this turn")).toBeTruthy();
    rerender(<Items l={lane()} />);
    expect(screen.queryByText("Commit…")).toBeNull();
  });
});
