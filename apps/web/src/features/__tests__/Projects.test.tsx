import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ProjectsView } from "../projects/ProjectsView";
import { nameFromOrigin } from "../projects/CreateProjectModal";
import { availablePrActions } from "../projects/PrActions";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, pr, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});
afterEach(() => {
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

describe("ProjectsView", () => {
  it("lists projects with sync status, behind badges and PR quick actions", async () => {
    const done = block({ branch: "feat/a", status: "completed", files_changed: 3 });
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () =>
        graph([
          lane({ branch: "main", behind_origin: 4 }),
          lane({ branch: "feat/a", parent_branch: "main", blocks: [done] }),
          lane({ branch: "feat/b", parent_branch: "main", blocks: [block({ branch: "feat/b" })], pr: pr({ branch: "feat/b", unresolved_cnt: 2, ci_status: "failure" }) }),
        ]),
      "POST /projects/p1/prs/action": () => block({ title: "Fix CI for #42" }),
    });
    render(<ProjectsView />);
    expect(await screen.findByText("api")).toBeTruthy();
    expect(await screen.findByText("main is 4 behind origin")).toBeTruthy();
    expect(screen.getByText("acme/api")).toBeTruthy();

    const rowA = screen.getByText("feat/a").closest("li")!;
    await userEvent.click(within(rowA).getByRole("button", { name: /PR/ }));
    expect(callBody(fetch, "POST /projects/p1/prs/action")).toEqual({ action: { push_and_open: { block_id: done.id, draft: false } } });

    const rowB = screen.getByText("feat/b").closest("li")!;
    expect(within(rowB).getByRole("button", { name: /Fix CI/ })).toBeTruthy();
    expect(within(rowB).getByRole("img", { name: "checks failed" })).toBeTruthy();
  });

  it("renames and deletes a project from its menu", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([]),
      "PATCH /projects/p1": (b) => project({ name: (b as { name: string }).name }),
      "DELETE /projects/p1": () => project(),
    });
    render(<ProjectsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename…" }));
    const name = screen.getByLabelText("Project name");
    await userEvent.clear(name);
    await userEvent.type(name, "gateway{Enter}");
    expect(await screen.findByText("gateway")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Actions for gateway" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /^Delete/ }));
    expect(await screen.findByText("No projects yet")).toBeTruthy();
    expect(fetch.mock.calls.some(([u, i]) => String(u).endsWith("/projects/p1") && i?.method === "DELETE")).toBe(true);
  });

  it("changes the origin, says why the Hub refused one, and removes it", async () => {
    let refuse = true;
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([]),
      "PATCH /projects/p1": (b) => {
        const url = (b as { origin_url: string | null }).origin_url;
        if (url && refuse) {
          refuse = false;
          return new Response(JSON.stringify({ code: "bad_request", message: "can't reach it: Permission denied (publickey)" }), { status: 400 });
        }
        return project({ origin_url: url, repo: null, forge: null });
      },
    });
    render(<ProjectsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Change origin…" }));
    const field = screen.getByLabelText("Origin");
    await userEvent.clear(field);
    await userEvent.type(field, "git@github.com:acme/gateway.git{Enter}");
    expect(await screen.findByText(/Permission denied/)).toBeTruthy();
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Change" }));
    expect(await screen.findByText("git@github.com:acme/gateway.git")).toBeTruthy();
    expect(callBody(fetch, "PATCH /projects/p1")).toEqual({ origin_url: "git@github.com:acme/gateway.git" });

    await userEvent.click(screen.getByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Change origin…" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove origin" }));
    expect(await screen.findByText("Only on the Hub, no origin")).toBeTruthy();
    const patches = fetch.mock.calls.filter(([u, i]) => String(u).endsWith("/projects/p1") && i?.method === "PATCH");
    expect(JSON.parse(String(patches.at(-1)![1]!.body))).toEqual({ origin_url: null });
  });

  it("creates a project, deriving the name from the origin", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [],
      "POST /projects": (b) => project({ id: "p2", name: (b as { name: string }).name }),
      "GET /projects/p2/graph": () => graph([]),
    });
    render(<ProjectsView />);
    await screen.findByText("No projects yet");
    await userEvent.click(screen.getAllByRole("button", { name: /New project/ })[0]);
    await userEvent.type(screen.getByLabelText("Origin URL"), "https://github.com/acme/web.git");
    expect((screen.getByLabelText("Project name") as HTMLInputElement).value).toBe("web");
    await userEvent.click(screen.getByRole("button", { name: "Create project" }));
    await waitFor(() => expect(location.hash).toBe("#/projects/p2"));
    expect(callBody(fetch, "POST /projects")).toEqual({
      name: "web",
      origin_url: "https://github.com/acme/web.git",
      default_branch: null,
      default_use_browser: true,
      default_use_desktop: false,
    });
  });

  it("edits default project capabilities from the project menu", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([]),
      "PATCH /projects/p1": (b) => {
        const patch = b as { default_use_browser?: boolean; default_use_desktop?: boolean };
        return project({
          default_use_browser: patch.default_use_browser ?? true,
          default_use_desktop: patch.default_use_desktop ?? false,
        });
      },
    });
    render(<ProjectsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Default capabilities…" }));
    const dialog = screen.getByRole("dialog", { name: "Default capabilities" });
    await userEvent.click(within(dialog).getByRole("switch", { name: "Virtual screen" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Save defaults" }));
    expect(await screen.findByText(/virtual screen on by default/)).toBeTruthy();
    expect(callBody(fetch, "PATCH /projects/p1")).toEqual({
      default_use_browser: true,
      default_use_desktop: true,
    });
  });
});

describe("CreateProjectModal local folder (desktop)", () => {
  it("picks an existing repo with the native picker, inspects it and imports it", async () => {
    const repo = "/Users/me/code/shop";
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_project_folders") return {};
      if (cmd === "pick_folder") return repo;
      if (cmd === "inspect_local_dir")
        return {
          path: args?.path,
          exists: true,
          is_dir: true,
          is_git_repo: true,
          is_repo_root: true,
          repo_root: repo,
          name: "shop",
          current_branch: "dev",
          default_branch: "trunk",
          origin_url: "git@github.com:acme/shop.git",
        };
      if (cmd === "set_project_folder") return args?.path ?? null;
      throw new Error(`unexpected ${cmd}`);
    });
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = { invoke };
    const fetch = mockFetch({
      "GET /projects": () => [],
      "POST /projects": (b) => project({ id: "p3", name: (b as { name: string }).name }),
      "GET /projects/p3/graph": () => graph([]),
    });
    render(<ProjectsView />);
    await screen.findByText("No projects yet");
    await userEvent.click(screen.getAllByRole("button", { name: /New project/ })[0]);
    await userEvent.click(screen.getByRole("tab", { name: /Local folder/ }));
    const submit = screen.getByRole("button", { name: "Import project" });
    expect((submit as HTMLButtonElement).disabled).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: /Browse/ }));
    expect(invoke).toHaveBeenCalledWith("pick_folder", { title: "Select Git repository" });
    expect((screen.getByLabelText("Local repository path") as HTMLInputElement).value).toBe(repo);
    const status = await screen.findByText("Git repository", {}, { timeout: 2000 });
    expect(status.closest("[data-testid=local-status]")?.getAttribute("data-tone")).toBe("ok");
    expect(invoke).toHaveBeenCalledWith("inspect_local_dir", { path: repo });
    expect((screen.getByLabelText("Project name") as HTMLInputElement).value).toBe("shop");
    expect((screen.getByLabelText("Default branch") as HTMLInputElement).value).toBe("trunk");
    await waitFor(() => expect((submit as HTMLButtonElement).disabled).toBe(false));
    await userEvent.click(submit);
    await waitFor(() => expect(location.hash).toBe("#/projects/p3"));
    expect(callBody(fetch, "POST /projects")).toEqual({
      name: "shop",
      origin_url: "git@github.com:acme/shop.git",
      default_branch: "trunk",
      default_use_browser: true,
      default_use_desktop: false,
    });
    expect(invoke).toHaveBeenCalledWith("set_project_folder", {
      projectId: "p3",
      path: repo,
      seedHub: true,
    });
  });

  it("remembers and resets a per-project folder on this computer", async () => {
    let saved: string | null = null;
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_project_folders") return saved ? { p1: saved } : {};
      if (cmd === "pick_folder") return "/Users/me/work/api";
      if (cmd === "set_project_folder") {
        saved = (args?.path as string | null) ?? null;
        return saved;
      }
      throw new Error(`unexpected ${cmd}`);
    });
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = { invoke };
    mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([]),
    });
    render(<ProjectsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Folder on this computer…" }));
    await userEvent.click(screen.getByRole("button", { name: /Browse/ }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/\/Users\/me\/work\/api/)).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith("set_project_folder", {
      projectId: "p1",
      path: "/Users/me/work/api",
      seedHub: false,
    });

    await userEvent.click(screen.getByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Folder on this computer…" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Use default" }));
    await waitFor(() => expect(screen.queryByText(/\/Users\/me\/work\/api/)).toBeNull());
    expect(invoke).toHaveBeenCalledWith("set_project_folder", {
      projectId: "p1",
      path: null,
      seedHub: false,
    });
  });
});

describe("ProjectCard sync", () => {
  it("Sync with origin fetches, reloads the graph and reports moved branches", async () => {
    let graphLoads = 0;
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => {
        graphLoads += 1;
        return graph([lane({ branch: "main" })]);
      },
      "POST /projects/p1/sync": () => ({ prs_synced: false, updated_prs: [], updated_branches: ["main", "feat/a"] }),
    });
    render(<ProjectsView />);
    await screen.findByText("api");
    await waitFor(() => expect(graphLoads).toBe(1));
    await userEvent.click(screen.getByRole("button", { name: "Sync with origin" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("api: 2 branches updated from origin"));
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/projects/p1/sync") && init?.method === "POST")).toBe(true);
    expect(graphLoads).toBe(2);
  });
});

describe("PR helpers", () => {
  it("nameFromOrigin handles ssh/https/local", () => {
    expect(nameFromOrigin("git@github.com:acme/api.git")).toBe("api");
    expect(nameFromOrigin("https://github.com/acme/web/")).toBe("web");
    expect(nameFromOrigin("")).toBe("");
  });
  it("availablePrActions", () => {
    expect(availablePrActions(lane({ blocks: [block({ status: "running" })] }))).toEqual([]);
    expect(availablePrActions(lane({ blocks: [block()] }))).toEqual(["push"]);
    expect(availablePrActions(lane({ pr: pr({ unresolved_cnt: 1, ci_status: "failure" }) }))).toEqual(["reviews", "ci"]);
    expect(availablePrActions(lane({ pr: pr({ state: "merged", ci_status: "failure" }) }))).toEqual([]);
  });
});
