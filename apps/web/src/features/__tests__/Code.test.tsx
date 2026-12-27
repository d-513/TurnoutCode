import { beforeEach, describe, expect, it } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { EditorView } from "@codemirror/view";
import type { CodeTree, CommitInfo, FileDiff } from "../../bindings";
import { setToken } from "../../api/client";
import { useRoute } from "../../lib/router";
import { appStore, resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, pick, project } from "../../test/fixtures";
import { CodeView } from "../code/CodeView";
import { setLayout } from "../code/layout";
import { parsePatch } from "../code/parsePatch";
import { resetWorkspaces } from "../code/workspace";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  resetWorkspaces();
  localStorage.removeItem("turnout.code.layout.v1");
  setLayout({ side: true, width: 264, diff: "split", wrap: undefined });
});

const commit = (o: Partial<CommitInfo> = {}): CommitInfo => ({
  sha: "abc1234def",
  subject: "Add login",
  body: "",
  author: "Ada",
  committed_at: Date.now() - 60_000,
  parents: [],
  on_origin: true,
  ...o,
});

const tree = (o: Partial<CodeTree> = {}): CodeTree => ({
  commit: commit(),
  entries: [
    { path: ".env.local", size: 20, change: "env" },
    { path: "README.md", size: 12, change: null },
    { path: "src/app.ts", size: 30, change: "modified" },
    { path: "src/old.ts", size: 10, change: "deleted" },
    { path: "src/util.ts", size: 10, change: null },
  ],
  truncated: false,
  uncommitted: { files: 2, node_name: "laptop", node_online: true, synced_at: Date.now() - 120_000 },
  has_origin: true,
  ahead: 1,
  behind: 0,
  ...o,
});

const fileDiff = (o: Partial<FileDiff> = {}): FileDiff => ({
  path: "src/app.ts",
  status: "modified",
  added: 1,
  deleted: 1,
  binary: false,
  patch: "@@ -1,2 +1,2 @@\n const a = 1;\n-let b;\n+let b = 2;\n",
  ...o,
});

function Routed() {
  const r = useRoute();
  return r.name === "code" ? <CodeView projectId={r.projectId} loc={r} /> : null;
}

const APP = "const a = 1;\nlet b = 2;\n";
const session = { id: "s1", project_id: "p1", branch: "main", node_id: "n1", node_name: "laptop", opened_at: 0 };

function mount(query = "", local: CodeTree = tree(), extra: Parameters<typeof mockFetch>[0] = {}) {
  appStore.set((s) => ({ ...s, projects: [project()], graphs: { p1: { ...graph([lane({ blocks: [block({ id: "c1", status: "running" })] })]), branches: ["main", "feat/x"] } } }));
  const origin = tree({ uncommitted: null, entries: [{ path: "README.md", size: 12, change: null }] });
  const fetch = mockFetch({
    "GET /projects/p1/code/files": (_, url) => (url.searchParams.get("version") === "origin" ? origin : local),
    "GET /projects/p1/code/file": (_, url) => ({ path: url.searchParams.get("path"), size: 12, text: APP, hash: "h1", binary: false, too_large: false }),
    "GET /projects/p1/code/commits": () => [commit({ sha: "fff9999aaa", subject: "Tidy up", on_origin: false }), commit()],
    "GET /projects/p1/code/diff": (_, url) => ({
      commit: url.searchParams.get("commit") ? commit({ body: "Why it changed" }) : null,
      files: [fileDiff(), fileDiff({ path: "src/old.ts", status: "deleted", added: 0, patch: "@@ -1 +0,0 @@\n-gone\n" })],
      truncated: false,
    }),
    "POST /projects/p1/code/edit": () => session,
    "POST /projects/p1/code/edit/s1": (b) => ({ saved: (b as { edits: { path: string }[] }).edits.map((e) => ({ path: e.path, hash: "h2" })), stale: [] }),
    "DELETE /projects/p1/code/edit/s1": () => new Response(null, { status: 204 }),
    ...extra,
  });
  location.hash = `#/projects/p1/code${query}`;
  render(<Routed />);
  return fetch;
}

const requests = (fetch: ReturnType<typeof mockFetch>, route: string) =>
  fetch.mock.calls.map(([u]) => new URL(String(u), "http://hub.test")).filter((u) => u.pathname.endsWith(route)).map((u) => Object.fromEntries(u.searchParams));

const files = () => within(screen.getByRole("tree", { name: "Files" }));
const tabs = () => within(screen.getByRole("tablist", { name: "Open files" })).queryAllByRole("tab").map((t) => t.textContent);
const editor = async () => EditorView.findFromDOM((await screen.findByTestId("editor")).querySelector<HTMLElement>(".cm-editor")!)!;
// The editor is loaded lazily; the first time, on a busy machine, that takes longer than waitFor's usual second.
const shown = async (text: string) => waitFor(async () => expect((await editor()).state.doc.toString()).toContain(text), { timeout: 5000 });
const type = (v: EditorView, text: string) => v.dispatch({ changes: { from: 0, insert: text }, userEvent: "input.type" });

describe("code page: files", () => {
  it("marks uncommitted files and rolls them up to their folder", async () => {
    mount();
    expect((await screen.findByTestId("code-status")).textContent).toContain("Synced from laptop 2m ago");
    const src = await waitFor(() => files().getByRole("treeitem", { name: "src" }));
    expect(within(src).getByLabelText("2 uncommitted files")).toBeTruthy();
    await userEvent.click(src);
    expect(files().getByRole("treeitem", { name: "app.ts, modified" })).toBeTruthy();
    expect(files().getByText("old.ts").className).toContain("line-through");
  });

  it("opens a commit from a link: its message and all it changed, in a tab of its own", async () => {
    const fetch = mount("?branch=main&commit=abc1234");
    expect((await screen.findByTestId("commit-pane")).textContent).toContain("Why it changed");
    expect(requests(fetch, "/code/diff")[0]).toEqual({ commit: "abc1234" });
    expect(tabs()).toContain("abc1234commit");
    expect(location.hash).toBe("#/projects/p1/code?branch=main&commit=abc1234");
  });

  it("opens a linked file, with its folders", async () => {
    const fetch = mount("?path=src/app.ts");
    await shown("const a = 1;");
    expect(requests(fetch, "/code/file")[0]).toEqual({ branch: "main", version: "local", path: "src/app.ts" });
    expect(files().getByRole("treeitem", { name: "app.ts, modified" }).getAttribute("aria-selected")).toBe("true");
  });

  it("previews on one click, keeps on two, and puts the file in the address", async () => {
    mount();
    await userEvent.click(await waitFor(() => files().getByRole("treeitem", { name: "README.md" })));
    expect(location.hash).toContain("path=README.md");
    await userEvent.click(files().getByRole("treeitem", { name: "src" }));
    await userEvent.dblClick(files().getByRole("treeitem", { name: "util.ts" }));
    expect(tabs()).toEqual(["util.ts"]);
    await userEvent.click(files().getByRole("treeitem", { name: "README.md" }));
    expect(tabs()).toEqual(["util.ts", "README.md"]);
    await userEvent.keyboard("{Alt>}w{/Alt}");
    expect(tabs()).toEqual(["util.ts"]);
  });

  it("walks the tree from the keyboard", async () => {
    mount();
    const list = await screen.findByRole("tree", { name: "Files" });
    await waitFor(() => files().getByRole("treeitem", { name: "src" }));
    list.focus();
    await userEvent.keyboard("{Home}{ArrowRight}u{Enter}");
    expect(tabs()).toEqual(["util.ts"]);
  });

  it("withholds env files without asking for them", async () => {
    const fetch = mount();
    await userEvent.click(await waitFor(() => files().getByRole("treeitem", { name: /\.env\.local/ })));
    expect(await screen.findByText("Contents not shown")).toBeTruthy();
    expect(requests(fetch, "/code/file")).toEqual([]);
  });

  it("says why a file has no text", async () => {
    mount("?path=README.md", tree(), { "GET /projects/p1/code/file": () => ({ path: "README.md", size: 3 * 1024 * 1024, text: null, binary: true, too_large: false }) });
    expect(await screen.findByText("Binary file")).toBeTruthy();
    expect(screen.getByText(/3\.0 MB/)).toBeTruthy();
  });

  it("goes to a file by a few letters", async () => {
    mount();
    await waitFor(() => files().getByRole("treeitem", { name: "src" }));
    await userEvent.keyboard("{Control>}p{/Control}");
    await userEvent.type(screen.getByRole("combobox", { name: "Go to file" }), "utl{Enter}");
    expect(tabs()).toEqual(["util.ts"]);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("offers a retry when loading fails", async () => {
    let fail = true;
    mount("", tree(), {
      "GET /projects/p1/code/files": () => (fail ? new Response(JSON.stringify({ code: "internal", message: "boom" }), { status: 500 }) : tree()),
    });
    expect(await screen.findByText("boom")).toBeTruthy();
    fail = false;
    await userEvent.click(screen.getByRole("button", { name: /try again/i }));
    expect(await waitFor(() => files().getByText("README.md"))).toBeTruthy();
  });
});

describe("code page: editing", () => {
  it("holds the branch from the first change, saves, and lets go with Done", async () => {
    const fetch = mount("?path=src/app.ts");
    await shown("const a");
    expect(fetch.mock.calls.some(([, i]) => i?.method === "POST")).toBe(false);
    type(await editor(), "// hi\n");
    expect(await screen.findByText("Editing on laptop")).toBeTruthy();
    expect(screen.queryByText(/Chats on this branch wait/)).toBeNull();
    expect(callBody(fetch, "POST /projects/p1/code/edit")).toEqual({ branch: "main" });
    await userEvent.keyboard("{Control>}s{/Control}");
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/edit/s1")).toEqual({ edits: [{ op: "write", path: "src/app.ts", text: `// hi\n${APP}`, base: "h1" }] }));
    await userEvent.click(screen.getByRole("button", { name: "Done" }));
    await waitFor(() => expect(screen.queryByText(/Editing on laptop/)).toBeNull());
    expect(fetch.mock.calls.at(-1)?.[1]?.method).not.toBe("POST");
  });

  it("says chats wait only during Hub-only editing", async () => {
    mount("?path=src/app.ts", tree(), {
      "POST /projects/p1/code/edit": () => ({ ...session, node_id: null, node_name: null }),
    });
    await shown("const a");
    type(await editor(), "// hub\n");
    expect(await screen.findByText("Editing. Chats on this branch wait")).toBeTruthy();
  });

  it("persists word wrap toggle from the status bar across tabs", async () => {
    mount("?path=src/app.ts");
    await shown("const a");
    const wrapBtn = await screen.findByTestId("word-wrap");
    expect(wrapBtn.textContent).toBe("No wrap");
    await userEvent.click(wrapBtn);
    expect(wrapBtn.textContent).toBe("Wrap");
    expect(JSON.parse(localStorage.getItem("turnout.code.layout.v1") ?? "{}").wrap).toBe(true);

    // Switching tabs preserves the user's choice.
    await userEvent.click(files().getByRole("treeitem", { name: "util.ts" }));
    await shown("const a");
    expect(screen.getByTestId("word-wrap").textContent).toBe("Wrap");
  });

  it("opens a custom context menu on right-click in the editor", async () => {
    mount("?path=src/app.ts");
    await shown("const a");
    const ed = await screen.findByTestId("editor");
    fireEvent.contextMenu(ed.querySelector(".cm-content")!, { clientX: 40, clientY: 40 });
    const menu = await screen.findByRole("menu", { name: "Editor actions" });
    expect(within(menu).getByRole("menuitem", { name: /Cut/ })).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: /Copy/ })).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: /Paste/ })).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: /Select All/ })).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: /Find…/ })).toBeTruthy();
    expect(within(menu).getByRole("menuitem", { name: /Toggle Word Wrap/ })).toBeTruthy();

    await userEvent.click(within(menu).getByRole("menuitem", { name: /Select All/ }));
    const v = await editor();
    expect(v.state.selection.main.from).toBe(0);
    expect(v.state.selection.main.to).toBe(v.state.doc.length);
  });

  it("disables mutating context menu actions when read-only", async () => {
    mount("?path=src/app.ts", tree({ locked: "Claude is working on “Login”." }));
    await shown("const a");
    const ed = await screen.findByTestId("editor");
    fireEvent.contextMenu(ed.querySelector(".cm-content")!, { clientX: 40, clientY: 40 });
    const menu = await screen.findByRole("menu", { name: "Editor actions" });
    expect((within(menu).getByRole("menuitem", { name: /Cut/ }) as HTMLButtonElement).disabled).toBe(true);
    expect((within(menu).getByRole("menuitem", { name: /Paste/ }) as HTMLButtonElement).disabled).toBe(true);
    expect((within(menu).getByRole("menuitem", { name: /Copy/ }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("only reads while a chat works there, and links to it", async () => {
    mount("?path=src/app.ts", tree({ locked: "Claude is working on “Login”." }));
    await shown("const a");
    expect((await editor()).state.readOnly).toBe(true);
    expect(screen.getByText(/Read only: Claude is working on “Login”/)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open the chat" }).getAttribute("href")).toContain("c1");
    expect(screen.queryByRole("button", { name: "New file" })).toBeNull();
  });

  it("keeps what was typed when the Hub refuses", async () => {
    mount("?path=src/app.ts", tree(), { "POST /projects/p1/code/edit": () => new Response(JSON.stringify({ code: "conflict", message: "Codex is working here." }), { status: 409 }) });
    await shown("const a");
    type(await editor(), "draft ");
    expect(await screen.findByText(/Codex is working here\. What you typed is kept here/)).toBeTruthy();
    expect((await editor()).state.doc.toString()).toContain("draft const a");
    await userEvent.keyboard("{Alt>}w{/Alt}");
    expect(await screen.findByRole("dialog", { name: /without saving/ })).toBeTruthy();
  });

  it("offers both versions when somebody else changed the file", async () => {
    let text = APP;
    const fetch = mount("?path=src/app.ts", tree(), {
      "GET /projects/p1/code/file": () => ({ path: "src/app.ts", size: 1, text, hash: text === APP ? "h1" : "h9", binary: false, too_large: false }),
      "POST /projects/p1/code/edit/s1": () => ({ saved: [], stale: ["src/app.ts"] }),
    });
    await shown("const a");
    text = "theirs\n";
    type(await editor(), "mine ");
    await userEvent.keyboard("{Control>}s{/Control}");
    await userEvent.click(await screen.findByRole("button", { name: "Take theirs" }));
    await shown("theirs");
    expect(requests(fetch, "/code/edit/s1")).toHaveLength(1);
  });

  it("makes, renames and deletes files", async () => {
    const fetch = mount();
    const save = "/code/edit/s1";
    const sent = () => fetch.mock.calls.filter(([u, i]) => String(u).endsWith(save) && i?.method === "POST").map(([, i]) => (JSON.parse(String(i!.body)) as { edits: unknown[] }).edits[0]);
    const item = await waitFor(() => files().getByRole("treeitem", { name: "README.md" }));
    fireEvent.contextMenu(item);
    await userEvent.click(screen.getByRole("menuitem", { name: /New file/ }));
    const name = screen.getByRole("textbox", { name: "File name" });
    await userEvent.type(name, "README.md");
    expect(screen.getByRole("alert").textContent).toContain("already");
    await userEvent.clear(name);
    await userEvent.type(name, "docs/new.md{Enter}");
    await waitFor(() => expect(tabs()).toEqual(["new.md"]));
    expect(sent()).toEqual([{ op: "write", path: "docs/new.md", text: "", base: null }]);

    fireEvent.contextMenu(files().getByRole("treeitem", { name: "README.md" }));
    await userEvent.click(screen.getByRole("menuitem", { name: /Rename/ }));
    const rename = screen.getByRole("textbox", { name: "New name" });
    await userEvent.clear(rename);
    await userEvent.type(rename, "LIESMICH.md{Enter}");
    await waitFor(() => expect(sent()).toHaveLength(2));
    expect(sent()[1]).toEqual({ op: "rename", from: "README.md", to: "LIESMICH.md" });
    expect(await waitFor(() => files().getByRole("treeitem", { name: /LIESMICH/ }))).toBeTruthy();

    fireEvent.contextMenu(files().getByRole("treeitem", { name: "src" }));
    await userEvent.click(screen.getByRole("menuitem", { name: /Delete/ }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(sent()[2]).toEqual({ op: "delete", path: "src" }));
  });
});

describe("code page: versions", () => {
  it("shows origin's files to read", async () => {
    const fetch = mount();
    await waitFor(() => files().getByText("src"));
    await pick("Version", /Origin/);
    await waitFor(() => expect(files().queryByText("src")).toBeNull());
    expect(requests(fetch, "/code/files").at(-1)).toEqual({ branch: "main", version: "origin" });
    expect(location.hash).toContain("version=origin");
    await userEvent.click(files().getByRole("treeitem", { name: "README.md" }));
    expect(await screen.findByText(/Read only: the version on origin/)).toBeTruthy();
    // A Markdown file that can't be edited opens as a document.
    expect(await screen.findByTestId("md-preview")).toBeTruthy();
    await userEvent.click(screen.getByRole("tab", { name: "Source" }));
    expect((await editor()).state.readOnly).toBe(true);
  });

  it("disables Origin with a reason when the branch was never pushed", async () => {
    mount("", tree({ has_origin: false }));
    await waitFor(() => files().getByText("src"));
    await userEvent.click(screen.getByRole("button", { name: /^Version: / }));
    const origin = screen.getByRole("option", { name: /Origin/ });
    expect(origin.getAttribute("aria-disabled")).toBe("true");
    expect(origin.textContent).toContain("hasn't been pushed");
  });

  it("asks the node for its latest work", async () => {
    const fetch = mount("", tree(), { "POST /projects/p1/code/refresh": () => tree() });
    await userEvent.click(await screen.findByTestId("code-status"));
    expect(callBody(fetch, "POST /projects/p1/code/refresh")).toEqual({ branch: "main" });
  });
});

describe("code page: changes", () => {
  it("shows what isn't committed in a tab and commits it", async () => {
    const fetch = mount("", tree(), { "POST /projects/p1/code/commit": () => ({ outcome: "queued", pending: { message: "Tidy", push: false, queued_at: 0 } }) });
    await userEvent.click(await screen.findByRole("button", { name: "2 changes" }));
    expect(tabs()).toEqual(["Changes"]);
    expect(location.hash).toContain("view=changes");
    expect(await screen.findAllByTestId("patch")).toHaveLength(2);
    // A chat works on main: the commit waits for its turn. No suggestion unless asked for.
    expect((screen.getByRole("button", { name: "Commit after this turn" }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByRole("button", { name: "Suggest a message" })).toBeTruthy();
    await userEvent.type(screen.getByRole("textbox", { name: "Commit message" }), "Tidy{Control>}{Enter}{/Control}");
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/commit")).toEqual({ branch: "main", message: "Tidy", push: false }));
    expect(fetch.mock.calls.some(([u]) => String(u).endsWith("/code/commit/suggest"))).toBe(false);
  });

  it("puts conflicts first and doesn't commit while markers are left", async () => {
    const conflicted = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feat/x\n";
    const uncommitted = { files: 2, node_name: "laptop", node_online: true, synced_at: 0, unfinished: { kind: "merge" as const, theirs: "feat/x", conflicts: ["src/app.ts"] } };
    const fetch = mount("?view=changes", tree({ uncommitted }), {
      "GET /projects/p1/code/file": () => ({ path: "src/app.ts", size: 1, text: conflicted, hash: "h1", binary: false, too_large: false }),
    });
    expect(await screen.findByText("Conflicts")).toBeTruthy();
    expect(screen.getByText(/is unfinished/).textContent).toContain("Resolve 1 file, then commit to finish the merge.");
    await userEvent.click(screen.getByRole("button", { name: "Commit and finish the merge after this turn" }));
    expect(await screen.findByText(/1 conflict left in this file/)).toBeTruthy();
    expect(fetch.mock.calls.some(([u]) => String(u).endsWith("/code/commit"))).toBe(false);
    await userEvent.click(screen.getByRole("button", { name: "Take theirs" }));
    expect((await editor()).state.doc.toString()).toBe("theirs\n");
  });

  it("compares a changed file with the last commit", async () => {
    mount("?view=changes&path=src/app.ts", tree(), {
      "GET /projects/p1/code/file": (_, url) => ({ path: "src/app.ts", size: 1, text: url.searchParams.get("commit") ? "let b;\n" : "let b = 2;\n", hash: "h", binary: false, too_large: false }),
    });
    const diff = await screen.findByTestId("diff");
    await waitFor(() => expect(diff.textContent).toContain("let b = 2;"));
    expect(diff.textContent).toContain("let b;");
  });

  it("shows and discards a file's changes from the explorer", async () => {
    const fetch = mount("", tree(), {
      "GET /projects/p1/code/file": (_, url) => ({ path: "src/app.ts", size: 1, text: url.searchParams.get("commit") ? "let b;\n" : APP, hash: "h1", binary: false, too_large: false }),
    });
    await userEvent.click(await waitFor(() => files().getByRole("treeitem", { name: "src" })));
    fireEvent.contextMenu(files().getByRole("treeitem", { name: "app.ts, modified" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Show changes" }));
    expect(await screen.findByTestId("diff")).toBeTruthy();
    expect(location.hash).toContain("view=changes&path=src%2Fapp.ts");

    fireEvent.contextMenu(files().getByRole("treeitem", { name: "app.ts, modified" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Discard changes" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(callBody(fetch, "POST /projects/p1/code/edit/s1")).toEqual({ edits: [{ op: "write", path: "src/app.ts", text: "let b;\n", base: "h1" }] }));
    expect(requests(fetch, "/code/file")).toContainEqual({ branch: "main", commit: "abc1234def", path: "src/app.ts" });
  });

  it("starts large files collapsed", async () => {
    const big = `@@ -0,0 +1,500 @@\n${"+x\n".repeat(500)}`;
    mount("?view=changes", tree(), { "GET /projects/p1/code/diff": () => ({ commit: null, files: [fileDiff({ added: 500, patch: big })], truncated: false }) });
    expect(await screen.findByText("Large change")).toBeTruthy();
    expect(screen.queryByTestId("patch")).toBeNull();
  });
});

describe("patches", () => {
  it("numbers both sides of a patch", () => {
    expect(parsePatch("@@ -3,2 +3,2 @@ fn x\n a\n-b\n+c\n\\ No newline at end of file\n")).toEqual([
      { kind: "hunk", text: "@@ -3,2 +3,2 @@ fn x" },
      { kind: "ctx", text: "a", old: 3, new: 3 },
      { kind: "del", text: "b", old: 4 },
      { kind: "add", text: "c", new: 4 },
      { kind: "note", text: "No newline at end of file" },
    ]);
  });
});
