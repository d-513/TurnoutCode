import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { EditorView } from "@codemirror/view";
import type { Artifact, ArtifactList } from "../../bindings";
import { setToken } from "../../api/client";
import { parseRoute, useRoute } from "../../lib/router";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, graph, lane, project } from "../../test/fixtures";
import { ArtifactsView } from "../artifacts/ArtifactsView";
import { buildHref } from "../artifacts/dialogs";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { resetArtifacts } from "../artifacts/data";
import { kindOf } from "../artifacts/files";

const NOW = Date.now();
const art = (path: string, o: Partial<Artifact> = {}): Artifact => ({
  path,
  hash: `blake3:${path}:1`,
  size: 1200,
  kind: kindOf(path),
  title: null,
  created_at: NOW - 3_600_000,
  updated_at: NOW - 3_600_000,
  block_id: null,
  branch: null,
  node_id: null,
  ...o,
});

const PLAN = "---\nkind: plan\n---\n# Login\n\n## Backend\n- [x] Route\n- [ ] Sessions\n\n## Web\n- [ ] Form\n";
const NOTE = "# Notes\n\nSee [the plan](../../plans/login.md) and ![chart](img/chart.png).\n\n[Site](https://example.com)\n";

type Files = Record<string, { a: Artifact; text: string }>;

/** A Hub with a folder in memory. Bodies are raw, so this is not `mockFetch`. */
function hub(entries: [Artifact, string][]) {
  const files: Files = Object.fromEntries(entries.map(([a, text]) => [a.path, { a, text }]));
  let version = 1;
  const list = (): ArtifactList => ({ version, files: Object.values(files).map((f) => f.a).sort((x, y) => (x.path < y.path ? -1 : 1)), bytes: 4096 });
  const json = (v: unknown, status = 200) => new Response(JSON.stringify(v), { status, headers: { "Content-Type": "application/json" } });
  const calls: { method: string; path: string; query: Record<string, string>; body?: string }[] = [];
  let refuse: number | null = null;
  const fn = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), "http://hub.test");
    const method = init?.method ?? "GET";
    const route = url.pathname.replace(/^\/api\/v1/, "");
    const query = Object.fromEntries(url.searchParams);
    const body = init?.body instanceof Blob ? await init.body.text() : (init?.body as string | undefined);
    calls.push({ method, path: route, query, body });
    const p = query.path;
    switch (`${method} ${route}`) {
      case "GET /projects/p1/artifacts":
        return json(list());
      case "GET /projects/p1/artifacts/file":
        return files[p] ? new Response(files[p].text) : json({ code: "not_found", message: "gone" }, 404);
      case "PUT /projects/p1/artifacts/file": {
        if (refuse) {
          const status = refuse;
          refuse = null;
          return json({ code: "stale", message: "changed meanwhile" }, status);
        }
        version++;
        const a = art(p, { ...files[p]?.a, path: p, kind: kindOf(p), hash: `blake3:${p}:${version}`, size: body?.length ?? 0, updated_at: Date.now() });
        files[p] = { a, text: body ?? "" };
        return json(a);
      }
      case "DELETE /projects/p1/artifacts/file":
        for (const k of Object.keys(files)) if (k === p || k.startsWith(`${p}/`)) delete files[k];
        version++;
        return new Response(null, { status: 204 });
      case "POST /projects/p1/artifacts/move": {
        const { from, to } = JSON.parse(String(init?.body));
        for (const k of Object.keys(files))
          if (k === from || k.startsWith(`${from}/`)) {
            const n = to + k.slice(from.length);
            files[n] = { ...files[k], a: { ...files[k].a, path: n } };
            delete files[k];
          }
        version++;
        return json(list());
      }
      case "POST /projects/p1/artifacts/view":
        return json({ url: "https://view.test/v/tok", expires_at: Date.now() + 3_600_000 });
    }
    return json({ code: "not_found", message: `no mock for ${method} ${route}` }, 404);
  });
  vi.stubGlobal("fetch", fn);
  return { files, calls, refuseNext: (status: number) => (refuse = status), puts: () => calls.filter((c) => c.method === "PUT") };
}

const FOLDER: [Artifact, string][] = [
  [art("plans/login.md", { title: "Login", block_id: "c1", branch: "feat/login", updated_at: NOW - 60_000 }), PLAN],
  [art("notes/research/notes.md", { title: "Notes", updated_at: NOW - 120_000 }), NOTE],
  [art("notes/research/img/chart.png"), ""],
  [art("reports/q3.html", { title: "Q3 report", block_id: "c1", branch: "feat/login" }), "<title>Q3 report</title>"],
  [art("uploads/data.csv", { updated_at: NOW - 7_200_000 }), "name,count\nalpha,3\n\"b, c\",10\n"],
  [art("diagrams/flow.mmd"), "graph TD; A-->B"],
];

function Routed() {
  const r = useRoute();
  return r.name === "artifacts" ? <ArtifactsView projectId={r.projectId} path={r.path} /> : null;
}

function mount(path = "", entries = FOLDER) {
  appStore.set((s) => ({ ...s, projects: [project()], graphs: { p1: graph([lane({ branch: "feat/login", blocks: [block({ id: "c1", title: "Fix login", branch: "feat/login" }), block({ id: "c2", title: "Write docs" })] })]) } }));
  const h = hub(entries);
  location.hash = `#/projects/p1/artifacts${path ? `?path=${path}` : ""}`;
  render(<Routed />);
  return h;
}

const tree = () => within(screen.getByRole("tree", { name: "Files" }));
const editor = async () => EditorView.findFromDOM((await screen.findByTestId("artifact-editor")).querySelector<HTMLElement>(".cm-editor")!)!;

beforeEach(() => {
  setToken("t");
  resetAppStore();
  resetArtifacts();
});
afterEach(() => vi.unstubAllGlobals());

describe("artifacts page", () => {
  it("has its own address", () => {
    expect(parseRoute("#/projects/p1/artifacts?path=plans/a b.md")).toEqual({ name: "artifacts", projectId: "p1", path: "plans/a b.md" });
    expect(parseRoute("#/projects/p1/artifacts")).toEqual({ name: "artifacts", projectId: "p1" });
  });

  it("lists the newest files first, with who wrote them, and filters by kind and name", async () => {
    mount();
    const recent = await screen.findByRole("region", { name: "Recent" });
    const rows = within(recent).getAllByRole("link").map((l) => l.textContent);
    expect(rows[0]).toContain("Login");
    expect(rows[0]).toContain("by Fix login on feat/login");
    expect(rows[1]).toContain("Notes");
    expect(rows.at(-1)).toContain("data.csv");
    await userEvent.click(within(recent).getByRole("button", { name: "Tables" }));
    expect(within(recent).getAllByRole("link")).toHaveLength(1);
    await userEvent.click(within(recent).getByRole("button", { name: "All" }));
    await userEvent.type(screen.getByRole("searchbox", { name: "Search files" }), "report");
    await waitFor(() => expect(within(screen.getByRole("region", { name: "Recent" })).getAllByRole("link")).toHaveLength(1));
    expect(tree().getByRole("treeitem", { name: "q3.html" })).toBeTruthy();
  });

  it("opens and closes folders and shows a folder's contents", async () => {
    mount();
    await waitFor(() => tree().getByRole("treeitem", { name: "plans" }));
    // Plans are open at first.
    expect(tree().getByRole("treeitem", { name: "login.md" })).toBeTruthy();
    expect(tree().queryByRole("treeitem", { name: "q3.html" })).toBeNull();
    await userEvent.click(tree().getByRole("treeitem", { name: "reports" }));
    expect(location.hash).toBe("#/projects/p1/artifacts?path=reports");
    expect(await screen.findByRole("heading", { name: "reports/" })).toBeTruthy();
    expect(tree().getByRole("treeitem", { name: "q3.html" })).toBeTruthy();
    await userEvent.click(tree().getByRole("treeitem", { name: "plans" }));
    expect(tree().queryByRole("treeitem", { name: "login.md" })).toBeNull();
  });

  it("reloads when the Hub announces a newer version", async () => {
    const h = mount();
    await screen.findByRole("region", { name: "Recent" });
    h.files["notes/new.md"] = { a: art("notes/new.md", { title: "Fresh", updated_at: Date.now() }), text: "# Fresh" };
    handleServerEvent({ type: "artifacts_changed", project_id: "p1", version: 5, paths: ["notes/new.md"] });
    await waitFor(() => expect(within(screen.getByRole("region", { name: "Recent" })).getAllByRole("link")[0].textContent).toContain("Fresh"));
  });
});

describe("plans", () => {
  it("show progress, tick steps with the version they started from, and lead to a chat", async () => {
    const h = mount("plans/login.md");
    expect(await screen.findByRole("heading", { name: "Login" })).toBeTruthy();
    expect(screen.getByRole("status").textContent).toBe("1 of 3 steps done");
    expect(screen.getByRole("link", { name: "Build this" }).getAttribute("href")).toBe("#/projects/p1/new?branch=feat%2Flogin&attach=plans%2Flogin.md&step=build");
    expect(buildHref("p1", { path: "plans/x.md", branch: null })).toBe("#/projects/p1/new?attach=plans%2Fx.md&step=build");
    expect(screen.getByText(/by/).textContent).toContain("Fix login");

    const box = screen.getByRole("checkbox", { name: "Step 2" });
    expect((box as HTMLInputElement).disabled).toBe(false);
    await userEvent.click(box);
    await waitFor(() => expect(h.puts()).toHaveLength(1));
    expect(h.puts()[0].query).toEqual({ path: "plans/login.md", base: "blake3:plans/login.md:1" });
    expect(h.puts()[0].body).toBe(PLAN.replace("- [ ] Sessions", "- [x] Sessions"));
    await waitFor(() => expect(screen.getByRole("status").textContent).toBe("2 of 3 steps done"));

    await userEvent.click(screen.getByRole("button", { name: "Send to a chat…" }));
    const dialog = screen.getByRole("dialog", { name: "Send to a chat" });
    expect(within(dialog).getByRole("link", { name: /Write docs/ }).getAttribute("href")).toBe("#/blocks/c2?attach=plans%2Flogin.md");
  });
});

describe("documents", () => {
  it("resolve images and links inside the folder", async () => {
    mount("notes/research/notes.md");
    const img = await screen.findByRole("img", { name: "chart" });
    expect(img.getAttribute("src")).toMatch(/^https:\/\/view\.test\/v\/tok\/notes\/research\/img\/chart\.png\?v=/);
    expect(screen.getByRole("link", { name: "the plan" }).getAttribute("href")).toBe("#/projects/p1/artifacts?path=plans/login.md");
    expect(screen.getByRole("link", { name: "Site" }).getAttribute("target")).toBe("_blank");
  });

  it("are edited and saved with the version they started from; a conflict asks before overwriting", async () => {
    const h = mount("notes/research/notes.md");
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const v = await editor();
    await waitFor(() => expect(v.state.doc.toString()).toBe(NOTE));
    v.dispatch({ changes: { from: 0, insert: "Hello " }, userEvent: "input.type" });
    h.refuseNext(409);
    await userEvent.click(screen.getByRole("button", { name: /^Save/ }));
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(h.puts()[0].query.base).toBe("blake3:notes/research/notes.md:1");
    await userEvent.click(screen.getByRole("button", { name: "Overwrite" }));
    await waitFor(() => expect(h.puts()).toHaveLength(2));
    expect(h.puts()[1].query).toEqual({ path: "notes/research/notes.md" });
    expect(h.puts()[1].body).toBe(`Hello ${NOTE}`);
    await waitFor(() => expect(screen.queryByTestId("artifact-editor")).toBeNull());
  });
});

describe("other kinds", () => {
  it("HTML runs only in a sandboxed frame from the view address", async () => {
    mount("reports/q3.html");
    await waitFor(() => expect(document.querySelector("iframe")).not.toBeNull());
    const frame = document.querySelector("iframe")!;
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts allow-popups allow-forms allow-modals allow-downloads");
    expect(frame.getAttribute("src")).toMatch(/^https:\/\/view\.test\/v\/tok\/reports\/q3\.html\?v=/);
    expect(screen.getByRole("link", { name: "Open in new tab" }).getAttribute("target")).toBe("_blank");
  });

  it("tables show their header and cells", async () => {
    mount("uploads/data.csv");
    const table = await screen.findByRole("table");
    expect(within(table).getAllByRole("columnheader").map((c) => c.textContent)).toEqual(["", "name", "count"]);
    expect(within(table).getByText("b, c")).toBeTruthy();
  });

  it("a missing file says so", async () => {
    mount("plans/gone.md");
    expect(await screen.findByText("This file is gone")).toBeTruthy();
  });
});

describe("changes", () => {
  it("deletes after asking", async () => {
    const h = mount("uploads/data.csv");
    await screen.findByRole("table");
    await userEvent.click(screen.getByRole("button", { name: "More for data.csv" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    await userEvent.click(within(screen.getByRole("dialog", { name: "Delete data.csv?" })).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(h.calls.some((c) => c.method === "DELETE" && c.query.path === "uploads/data.csv")).toBe(true));
    expect(location.hash).toBe("#/projects/p1/artifacts?path=uploads");
  });

  it("uploads under a free name", async () => {
    const h = mount();
    await screen.findByRole("region", { name: "Recent" });
    await userEvent.click(screen.getByRole("button", { name: "Upload" }));
    const dialog = screen.getByRole("dialog", { name: "Upload files" });
    const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
    fireEvent.change(input, { target: { files: [new File(["a,b"], "data.csv", { type: "text/csv" })] } });
    await waitFor(() => expect(h.puts()).toHaveLength(1));
    expect(h.puts()[0].query).toEqual({ path: "uploads/data (2).csv" });
  });

  it("moves a file dropped on a folder", async () => {
    const h = mount();
    await waitFor(() => tree().getByRole("treeitem", { name: "login.md" }));
    const data = new Map<string, string>();
    const dataTransfer = { setData: (k: string, v: string) => data.set(k, v), getData: (k: string) => data.get(k) ?? "", get types() { return [...data.keys()]; }, files: [], effectAllowed: "", dropEffect: "" };
    fireEvent.dragStart(tree().getByRole("treeitem", { name: "login.md" }), { dataTransfer });
    const notes = tree().getByRole("treeitem", { name: "notes" });
    fireEvent.dragOver(notes, { dataTransfer });
    fireEvent.drop(notes, { dataTransfer });
    await waitFor(() => expect(h.calls.find((c) => c.path.endsWith("/move"))?.body).toBe(JSON.stringify({ from: "plans/login.md", to: "notes/login.md" })));
  });

  it("names a new file and opens it in the editor", async () => {
    const h = mount("notes/research");
    await userEvent.click(await screen.findByRole("button", { name: "New file" }));
    const dialog = screen.getByRole("dialog", { name: "New file" });
    const field = within(dialog).getByRole("textbox");
    expect((field as HTMLInputElement).value).toBe("notes/research/untitled.md");
    await userEvent.clear(field);
    await userEvent.type(field, "notes/research/idea.md");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(h.puts()[0]?.query).toEqual({ path: "notes/research/idea.md" }));
    expect(h.puts()[0].body).toBe("# idea\n\n");
    expect(await screen.findByTestId("artifact-editor")).toBeTruthy();
  });
});

describe("artifact pane", () => {
  it("shows a file beside a chat, with a way to the page and out", async () => {
    hub(FOLDER);
    const onClose = vi.fn();
    render(<ArtifactPane projectId="p1" path="plans/login.md" onClose={onClose} />);
    expect(await screen.findByRole("heading", { name: "Login" })).toBeTruthy();
    expect(screen.getByRole("status").textContent).toBe("1 of 3 steps done");
    expect(screen.getByRole("link", { name: "Open in Artifacts" }).getAttribute("href")).toBe("#/projects/p1/artifacts?path=plans/login.md");
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalled();
  });

  it("says when the file is gone", async () => {
    hub(FOLDER);
    render(<ArtifactPane projectId="p1" path="plans/old.md" onClose={() => {}} />);
    expect(await screen.findByText(/This file is gone/)).toBeTruthy();
  });
});
