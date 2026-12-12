import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ProjectsView } from "../projects/ProjectsView";
import { nameFromOrigin } from "../projects/CreateProjectModal";
import { availablePrActions } from "../projects/PrActions";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { block, callBody, graph, lane, mockFetch, pr, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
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
    expect(await screen.findByText("4 behind")).toBeTruthy();
    expect(screen.getByText("acme/api")).toBeTruthy();

    const rowA = screen.getByText("feat/a").closest("li")!;
    await userEvent.click(within(rowA).getByRole("button", { name: /PR/ }));
    expect(callBody(fetch, "POST /projects/p1/prs/action")).toEqual({ action: { push_and_open: { block_id: done.id, draft: false } } });

    const rowB = screen.getByText("feat/b").closest("li")!;
    expect(within(rowB).getByRole("button", { name: /Fix CI/ })).toBeTruthy();
    expect(within(rowB).getByRole("img", { name: "CI failure" })).toBeTruthy();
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
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("web");
    await userEvent.click(screen.getByRole("button", { name: "Create project" }));
    await waitFor(() => expect(location.hash).toBe("#/projects/p2"));
    expect(callBody(fetch, "POST /projects")).toEqual({ name: "web", origin_url: "https://github.com/acme/web.git", default_branch: null });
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
