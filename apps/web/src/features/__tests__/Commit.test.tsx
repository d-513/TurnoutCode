import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import type { BranchLane, CommitSuggestion } from "../../bindings";
import { CommitButton, CommitWidget, forgetSuggestions } from "../commit/Commit";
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

describe("commit button", () => {
  it("opens with the files, fills in the suggestion, and commits and pushes", async () => {
    const s = later();
    const fetch = mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => s.res,
      "POST /projects/p1/code/commit": () => committed,
      "GET /projects/p1/graph": () => graph([]),
    });
    render(<CommitButton project={project({ origin_url: "git@x:y.git" })} lane={lane({ dirty })} />);
    await userEvent.click(screen.getByRole("button", { name: "Commit" }));
    expect(await screen.findByText("app.ts")).toBeTruthy();
    expect(screen.getByText("2 files")).toBeTruthy();
    expect(screen.getByText("Writing a suggestion")).toBeTruthy();
    s.give({ message: "Explain the app", agent: "claude_code", groups: [] });
    const box = screen.getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("Explain the app"));
    expect(screen.getByText("Suggested by Claude Code")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Commit and push" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "main", message: "Explain the app", push: true }));
  });

  it("never replaces what the user typed", async () => {
    const s = later();
    mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => s.res,
    });
    render(<CommitButton project={project({ origin_url: null })} lane={lane({ dirty })} />);
    await userEvent.click(screen.getByRole("button", { name: "Commit" }));
    const box = screen.getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await userEvent.type(box, "Mine");
    s.give({ message: "Update app.ts and README.md", agent: null, groups: [] });
    expect(await screen.findByText("Suggested from the changed files")).toBeTruthy();
    expect(box.value).toBe("Mine");
    expect(screen.queryByRole("button", { name: "Commit and push" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Use the suggestion" }));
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
    render(<CommitButton project={project()} lane={lane({ branch: "feat/c", dirty })} />);
    await userEvent.click(screen.getByRole("button", { name: "Commit" }));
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
    const { rerender } = render(<CommitButton project={project()} lane={working} />);
    await userEvent.click(screen.getByRole("button", { name: "Commit after this turn" }));
    expect(screen.getByText(/The commit is made when its turn ends/)).toBeTruthy();
    const box = screen.getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("Tidy"));
    await userEvent.click(screen.getAllByRole("button", { name: "Commit after this turn" }).at(-1)!);
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "main", message: "Tidy", push: false }));
    rerender(<CommitButton project={project()} lane={{ ...working, pending_commit: { message: "Tidy", push: false, queued_at: 0 } }} />);
    expect(screen.getByText("Commits after this turn")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(fetch.mock.calls.some(([u, i]) => String(u).includes("/code/commit?branch=main") && i?.method === "DELETE")).toBe(true));
  });

  it("is nothing without uncommitted work", () => {
    render(<CommitButton project={project()} lane={lane()} />);
    expect(screen.queryByRole("button")).toBeNull();
  });
});

describe("unified CommitWidget", () => {
  it("combines uncommitted count and quick-commit in one widget without redirecting to Code, while still linking to inspect diffs", async () => {
    const fetch = mockFetch({
      "GET /projects/p1/code/diff": () => diff,
      "POST /projects/p1/code/commit/suggest": () => ({ message: "Add quick commit", agent: "claude_code", groups: [] }),
      "POST /projects/p1/code/commit": () => committed,
      "GET /projects/p1/graph": () => graph([]),
    });
    location.hash = "#/blocks/b1";
    render(<CommitWidget project={project({ origin_url: "git@x:y.git" })} lane={lane({ branch: "feat/u", dirty })} dirty={dirty} projectId="p1" branch="feat/u" />);
    const trigger = screen.getByTestId("uncommitted");
    expect(trigger.textContent).toContain("2 uncommitted");
    expect(trigger.textContent).toContain("Commit");
    await userEvent.click(trigger);
    expect(location.hash).toBe("#/blocks/b1");

    const dialog = await screen.findByRole("dialog", { name: "Commit on feat/u" });
    expect(within(dialog).getByRole("link", { name: "Inspect diff" }).getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fu&view=changes");
    const box = within(dialog).getByRole("textbox", { name: "Commit message" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("Add quick commit"));
    expect(await within(dialog).findByText("app.ts")).toBeTruthy();

    await userEvent.click(within(dialog).getByRole("button", { name: "Commit" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "feat/u", message: "Add quick commit", push: false }));
    expect(location.hash).toBe("#/blocks/b1");
    expect(screen.queryByRole("dialog", { name: "Commit on feat/u" })).toBeNull();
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
