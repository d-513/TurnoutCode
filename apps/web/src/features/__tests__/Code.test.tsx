import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CodeTree, CommitInfo, FileDiff } from "../../bindings";
import { setToken } from "../../api/client";
import { useRoute } from "../../lib/router";
import { appStore, resetAppStore } from "../../store/app";
import { callBody, graph, lane, mockFetch, pick, project } from "../../test/fixtures";
import { CodeView } from "../code/CodeView";
import { parsePatch } from "../code/parsePatch";
import { highlight } from "../code/highlight";
import { buildTree, flatten, searchFiles } from "../code/tree";

beforeEach(() => {
  setToken("t");
  resetAppStore();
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

function mount(query = "", local: CodeTree = tree(), extra: Parameters<typeof mockFetch>[0] = {}) {
  appStore.set((s) => ({ ...s, projects: [project()], graphs: { p1: { ...graph([lane()]), branches: ["main", "feat/x"] } } }));
  const origin = tree({ uncommitted: null, entries: [{ path: "README.md", size: 12, change: null }] });
  const fetch = mockFetch({
    "GET /projects/p1/code/files": (_, url) => (url.searchParams.get("version") === "origin" ? origin : local),
    "GET /projects/p1/code/file": (_, url) => ({ path: url.searchParams.get("path"), size: 12, text: "const a = 1;\nlet b = 2;\n", binary: false, too_large: false }),
    "GET /projects/p1/code/commits": () => [commit({ sha: "fff9999aaa", subject: "Tidy up", on_origin: false }), commit()],
    "GET /projects/p1/code/diff": (_, url) => ({
      commit: url.searchParams.get("commit") ? commit({ body: "Why it changed" }) : null,
      files: [fileDiff(), fileDiff({ path: "src/old.ts", status: "deleted", added: 0, patch: "@@ -1 +0,0 @@\n-gone\n" })],
      truncated: false,
    }),
    ...extra,
  });
  location.hash = `#/projects/p1/code${query}`;
  render(<Routed />);
  return fetch;
}

const requests = (fetch: ReturnType<typeof mockFetch>, route: string) =>
  fetch.mock.calls.map(([u]) => new URL(String(u), "http://hub.test")).filter((u) => u.pathname.endsWith(route)).map((u) => Object.fromEntries(u.searchParams));

const files = () => within(screen.getByRole("tree", { name: "Files" }));

describe("code browser: files", () => {
  it("marks uncommitted files and rolls them up to their folder", async () => {
    mount();
    expect((await screen.findByTestId("code-status")).textContent).toBe("2 uncommitted files, synced from laptop 2m ago · 1 commit not on origin");
    const src = files().getByRole("treeitem", { name: "src" });
    expect(within(src).getByLabelText("2 uncommitted files")).toBeTruthy();
    expect(files().queryByText("app.ts")).toBeNull();
    await userEvent.click(src);
    expect(files().getByRole("treeitem", { name: "app.ts, modified" })).toBeTruthy();
    expect(files().getByRole("treeitem", { name: "util.ts" })).toBeTruthy();
    expect(files().getByText("old.ts").className).toContain("line-through");
  });

  it("opens a file, and its diff when it has uncommitted changes", async () => {
    const fetch = mount("?path=src/app.ts");
    expect((await screen.findByTestId("code")).textContent).toContain("const a = 1;");
    expect(requests(fetch, "/code/file")).toEqual([{ branch: "main", version: "local", path: "src/app.ts" }]);
    await userEvent.click(screen.getByRole("tab", { name: "Diff" }));
    expect((await screen.findByTestId("patch")).textContent).toContain("let b = 2;");
  });

  it("shows only the diff of a deleted file", async () => {
    const fetch = mount("?path=src/old.ts");
    expect((await screen.findByTestId("patch")).textContent).toContain("gone");
    expect(requests(fetch, "/code/file")).toEqual([]);
  });

  it("withholds env files without asking for them", async () => {
    const fetch = mount();
    await userEvent.click(await screen.findByRole("treeitem", { name: ".env.local, not in git" }));
    expect(await screen.findByText("Contents not shown")).toBeTruthy();
    expect(requests(fetch, "/code/file")).toEqual([]);
  });

  it("says why a file has no text", async () => {
    mount("?path=README.md", tree(), {
      "GET /projects/p1/code/file": () => ({ path: "README.md", size: 2048, text: null, binary: true, too_large: false }),
    });
    expect(await screen.findByText("Binary file")).toBeTruthy();
  });

  it("finds a file with the t shortcut and the keyboard", async () => {
    mount("?view=commits");
    await screen.findByText("Tidy up");
    await userEvent.keyboard("t");
    const box = await screen.findByRole("combobox", { name: "Go to file" });
    await waitFor(() => expect(document.activeElement).toBe(box));
    await userEvent.type(box, "utl");
    expect(await screen.findByRole("option", { name: "src/util.ts" })).toBeTruthy();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(location.hash).toBe("#/projects/p1/code?branch=main&path=src%2Futil.ts"));
  });

  it("offers a retry when loading fails", async () => {
    let fail = true;
    mount("", tree(), {
      "GET /projects/p1/code/files": () =>
        fail ? new Response(JSON.stringify({ code: "internal", message: "git is busy" }), { status: 500 }) : tree(),
    });
    expect(await screen.findByText("git is busy")).toBeTruthy();
    fail = false;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("tree", { name: "Files" })).toBeTruthy();
  });
});

describe("code browser: versions", () => {
  it("asks for the other version, and drops the uncommitted view there", async () => {
    const fetch = mount("?view=changes");
    await screen.findByText("src/app.ts");
    await userEvent.click(screen.getByRole("tab", { name: "Origin" }));
    await waitFor(() => expect(requests(fetch, "/code/files")).toEqual([{ branch: "main", version: "local" }, { branch: "main", version: "origin" }]));
    expect(location.hash).toContain("version=origin");
    expect(screen.queryByRole("link", { name: /Changes/ })).toBeNull();
    expect((await screen.findByTestId("code-status")).textContent).toContain("missing 1 local commit");
  });

  it("disables Origin with a reason when the branch was never pushed", async () => {
    mount("", tree({ has_origin: false }));
    await screen.findByRole("tree", { name: "Files" });
    const origin = screen.getByRole("tab", { name: "Origin" }) as HTMLButtonElement;
    expect(origin.disabled).toBe(true);
    expect(origin.title).toBe("This branch hasn't been pushed to origin yet");
    expect(screen.getByTestId("code-status").textContent).toContain("not on origin yet");
  });

  it("switches branch and keeps the view", async () => {
    const fetch = mount("?view=commits");
    await screen.findByText("Tidy up");
    await pick("Branch", "feat/x");
    await waitFor(() => expect(requests(fetch, "/code/commits").at(-1)).toMatchObject({ branch: "feat/x", version: "local" }));
  });

  it("asks the node for its latest work", async () => {
    const fetch = mount("", tree(), { "POST /projects/p1/code/refresh": () => tree() });
    await screen.findByRole("tree", { name: "Files" });
    await userEvent.click(screen.getByRole("button", { name: "Sync now" }));
    await waitFor(() => expect(requests(fetch, "/code/files")).toHaveLength(2));
    expect(callBody(fetch, "POST /projects/p1/code/refresh")).toEqual({ branch: "main" });
  });
});

describe("code browser: commits and changes", () => {
  it("lists commits with the uncommitted row first, and marks the unpushed one", async () => {
    mount("?view=commits");
    const row = (await screen.findByText("Tidy up")).closest("li")!;
    expect(within(row).getByText("Not on origin")).toBeTruthy();
    expect(within(screen.getByText("Add login").closest("li")!).queryByText("Not on origin")).toBeNull();
    await userEvent.click(screen.getByRole("link", { name: /Uncommitted changes/ }));
    expect(await screen.findByText("2 files changed")).toBeTruthy();
    expect(location.hash).toContain("view=changes");
  });

  it("opens a commit's diff and its files", async () => {
    const fetch = mount("?view=commits");
    await userEvent.click(await screen.findByRole("link", { name: /Add login/ }));
    expect(await screen.findByText("Why it changed")).toBeTruthy();
    expect(requests(fetch, "/code/diff")).toEqual([{ branch: "main", version: "local", commit: "abc1234def" }]);
    expect(screen.getAllByTestId("patch")).toHaveLength(2);
    await userEvent.click(screen.getByRole("button", { name: "src/app.ts, collapse" }));
    expect(screen.getAllByTestId("patch")).toHaveLength(1);
    await userEvent.click(screen.getByRole("link", { name: "Browse files at this commit" }));
    await waitFor(() => expect(requests(fetch, "/code/files").at(-1)).toEqual({ branch: "main", version: "local", commit: "abc1234def" }));
    expect(await screen.findByRole("link", { name: "Back to latest" })).toBeTruthy();
  });

  it("loads older commits", async () => {
    const page = (skip: number, n: number) => Array.from({ length: n }, (_, i) => commit({ sha: `${skip + i}`.padStart(10, "0"), subject: `Commit ${skip + i}` }));
    const fetch = mount("?view=commits", tree(), {
      "GET /projects/p1/code/commits": (_, url) => (url.searchParams.get("skip") === "0" ? page(0, 50) : page(50, 3)),
    });
    await userEvent.click(await screen.findByRole("button", { name: "Load more" }));
    expect(await screen.findByText("Commit 52")).toBeTruthy();
    expect(requests(fetch, "/code/commits").map((r) => r.skip)).toEqual(["0", "50"]);
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
  });

  it("starts large files collapsed", async () => {
    const big = `@@ -0,0 +1,500 @@\n${"+x\n".repeat(500)}`;
    mount("?view=changes", tree(), {
      "GET /projects/p1/code/diff": () => ({ commit: null, files: [fileDiff({ added: 500, patch: big })], truncated: false }),
    });
    expect(await screen.findByText("Large change")).toBeTruthy();
    expect(screen.queryByTestId("patch")).toBeNull();
  });
});

describe("code browser helpers", () => {
  it("numbers both sides of a patch", () => {
    expect(parsePatch("@@ -3,2 +3,2 @@ fn x\n a\n-b\n+c\n\\ No newline at end of file\n")).toEqual([
      { kind: "hunk", text: "@@ -3,2 +3,2 @@ fn x" },
      { kind: "ctx", text: "a", old: 3, new: 3 },
      { kind: "del", text: "b", old: 4 },
      { kind: "add", text: "c", new: 4 },
      { kind: "note", text: "No newline at end of file" },
    ]);
  });

  it("joins folders that hold only one folder", () => {
    const root = buildTree([{ path: "src/main/java/App.java" }, { path: "pom.xml" }]);
    expect(flatten(root, new Set(["src/main/java"])).map((r) => r.name)).toEqual(["src/main/java", "App.java", "pom.xml"]);
  });

  it("ranks file names over folders over scattered letters", () => {
    const paths = ["login/a.ts", "src/login.ts", "src/lib/origin.ts", "nope.ts"];
    expect(searchFiles(paths.map((path) => ({ path })), "login").map((m) => m.entry.path)).toEqual(["src/login.ts", "login/a.ts", "src/lib/origin.ts"]);
  });

  it("colours without losing a character", () => {
    const src = `// don't "stop"\nconst s = 'it\\'s'; /* a\nb */ let n = 0x1f + "//no";\n`;
    const tokens = highlight("a.ts", src);
    expect(tokens.map((t) => t.text).join("")).toBe(src);
    expect(tokens.filter((t) => t.kind === "comment").map((t) => t.text)).toEqual([`// don't "stop"`, "/* a\nb */"]);
    expect(tokens.filter((t) => t.kind === "string").map((t) => t.text)).toEqual(["'it\\'s'", '"//no"']);
    expect(highlight("notes.txt", src)).toEqual([{ text: src }]);
  });
});
