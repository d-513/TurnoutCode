import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ProjectsView } from "../projects/ProjectsView";
import { ProjectSettingsView } from "../projects/ProjectSettingsView";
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

  it("opens project settings and deletes a project from its menu", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /projects/p1/graph": () => graph([]),
      "DELETE /projects/p1": () => project(),
    });
    render(<ProjectsView />);
    await userEvent.click(await screen.findByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Project settings" }));
    expect(location.hash).toBe("#/projects/p1/settings");

    await userEvent.click(screen.getByRole("button", { name: "Actions for api" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /^Delete/ }));
    expect(await screen.findByText("No projects yet")).toBeTruthy();
    expect(fetch.mock.calls.some(([u, i]) => String(u).endsWith("/projects/p1") && i?.method === "DELETE")).toBe(true);
  });

  it("creates a project, deriving the name from the origin, without capability switches", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [],
      "POST /projects": (b) => project({ id: "p2", name: (b as { name: string }).name }),
      "GET /projects/p2/graph": () => graph([]),
    });
    render(<ProjectsView />);
    await screen.findByText("No projects yet");
    await userEvent.click(screen.getAllByRole("button", { name: /New project/ })[0]);
    expect(screen.queryByRole("switch", { name: "Headless browser" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Virtual screen" })).toBeNull();
    await userEvent.type(screen.getByLabelText("Origin URL"), "https://github.com/acme/web.git");
    expect((screen.getByLabelText("Project name") as HTMLInputElement).value).toBe("web");
    await userEvent.click(screen.getByRole("button", { name: "Create project" }));
    await waitFor(() => expect(location.hash).toBe("#/projects/p2"));
    expect(callBody(fetch, "POST /projects")).toEqual({
      name: "web",
      origin_url: "https://github.com/acme/web.git",
      default_branch: null,
    });
  });
});

describe("ProjectSettingsView", () => {
  it("renames a project, changes/removes origin, and toggles default capabilities", async () => {
    let refuse = true;
    const fetch = mockFetch({
      "PATCH /projects/p1": (b) => {
        const patch = b as {
          name?: string;
          origin_url?: string | null;
          default_use_browser?: boolean;
          default_desktop_mode?: "off" | "isolated" | "host";
        };
        if (patch.origin_url && refuse) {
          refuse = false;
          return new Response(JSON.stringify({ code: "bad_request", message: "can't reach it: Permission denied (publickey)" }), { status: 400 });
        }
        const cur = appStore.get().projects?.[0] ?? project();
        return {
          ...cur,
          ...(patch.name !== undefined ? { name: patch.name } : {}),
          ...(patch.origin_url !== undefined ? { origin_url: patch.origin_url, repo: null, forge: null } : {}),
          ...(patch.default_use_browser !== undefined ? { default_use_browser: patch.default_use_browser } : {}),
          ...(patch.default_desktop_mode !== undefined ? { default_desktop_mode: patch.default_desktop_mode } : {}),
        };
      },
    });
    appStore.set((s) => ({ ...s, projects: [project()] }));
    render(<ProjectSettingsView projectId="p1" />);

    const name = screen.getByLabelText("Project name");
    await userEvent.clear(name);
    await userEvent.type(name, "gateway");
    await userEvent.click(within(name.closest("form")!).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(appStore.get().projects?.[0].name).toBe("gateway"));

    const origin = screen.getByLabelText("Origin");
    await userEvent.clear(origin);
    await userEvent.type(origin, "git@github.com:acme/gateway.git");
    await userEvent.click(within(origin.closest("form")!).getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/Permission denied/)).toBeTruthy();
    await userEvent.click(within(origin.closest("form")!).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(appStore.get().projects?.[0].origin_url).toBe("git@github.com:acme/gateway.git"));

    await userEvent.click(within(origin.closest("form")!).getByRole("button", { name: "Remove origin" }));
    await waitFor(() => expect(appStore.get().projects?.[0].origin_url).toBeNull());

    const deskGroup = screen.getByRole("radiogroup", { name: "Desktop screen" });
    await userEvent.click(within(deskGroup).getByRole("radio", { name: "Isolated" }));
    await waitFor(() => expect(appStore.get().projects?.[0].default_desktop_mode).toBe("isolated"));
    const patches = fetch.mock.calls.filter(([u, i]) => String(u).endsWith("/projects/p1") && i?.method === "PATCH");
    expect(JSON.parse(String(patches.at(-1)![1]!.body))).toEqual({
      default_use_browser: true,
      default_desktop_mode: "isolated",
    });
  });

  it("remembers and resets a per-project folder on this computer (desktop)", async () => {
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
    appStore.set((s) => ({ ...s, projects: [project()] }));
    render(<ProjectSettingsView projectId="p1" />);

    const folderForm = screen.getByLabelText("Folder on this computer").closest("form")!;
    await userEvent.click(within(folderForm).getByRole("button", { name: /Browse/ }));
    await userEvent.click(within(folderForm).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_project_folder", {
        projectId: "p1",
        path: "/Users/me/work/api",
        seedHub: false,
      }),
    );

    await userEvent.click(await within(folderForm).findByRole("button", { name: "Use default" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_project_folder", {
        projectId: "p1",
        path: null,
        seedHub: false,
      }),
    );
  });

  it("switches to the Code Graph tab inside project settings", async () => {
    appStore.set((s) => ({ ...s, projects: [project()] }));
    render(<ProjectSettingsView projectId="p1" />);
    await userEvent.click(screen.getByRole("tab", { name: "Code Graph" }));
    expect(location.hash).toBe("#/projects/p1/settings/codegraph");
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
    });
    expect(invoke).toHaveBeenCalledWith("set_project_folder", {
      projectId: "p3",
      path: repo,
      seedHub: true,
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
