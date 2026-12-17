// The desktop app without its Hub: files, chats and conversations come from this computer's daemon.
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./client";
import { markOffline, pretendBundled } from "./hub";
import { save } from "./snapshot";


const invoke = vi.fn();
afterEach(() => {
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  invoke.mockReset();
});

const overview = {
  node_id: "n1",
  projects: [
    {
      project: { id: "p1", name: "api", bare_repo_path: "", default_branch: "main", created_at: 0 },
      branches: [{ branch: "main", path: "/c/api-turnout/main", exists: true, tip: null, uncommitted: 1 }],
      blocks: [{ id: "b1", project_id: "p1", branch: "main", title: "Fix it", status: "completed", created_at: 1, updated_at: 1 }],
    },
  ],
};

describe("desktop app, Hub unreachable", () => {
  it("reads folders, chats and conversations through the daemon", async () => {
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = { invoke };
    pretendBundled(true);
    invoke.mockImplementation(async (cmd: string, args: { query: { what: string } }) => {
      if (cmd === "hub_address") return "http://hub.lan:7878";
      if (cmd !== "local_view") throw new Error(cmd);
      switch (args.query.what) {
        case "overview":
          return overview;
        case "tree":
          return { commit: null, entries: [{ path: "a.rs", size: 3, change: "modified" }], truncated: false, uncommitted: null, has_origin: false, ahead: 0, behind: 0, editing: null, locked: "read only" };
        case "events":
          return [{ id: "e2", block_id: "b1", seq: 1, event_type: "agent_msg", payload: { type: "agent_msg", text: "done", harness: "claude_code" }, turn: "e1", created_at: 2 }];
        case "artifact_file":
          return { base64: btoa("# Plan\n"), mime: "text/markdown" };
      }
      throw new Error("not here");
    });
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("Failed to fetch"))));
    await save("/blocks/b1/events", [{ id: "e1", block_id: "b1", seq: 4, event_type: "user_prompt", payload: { type: "user_prompt", text: "fix", attachments: [], step: null }, turn: "e1", created_at: 1 }]);
    markOffline();

    expect((await api.listProjects()).map((p) => p.name)).toEqual(["api"]);
    const graph = await api.getGraph("p1");
    expect(graph.lanes[0].blocks[0].title).toBe("Fix it");
    expect(graph.lanes[0].dirty?.files).toBe(1);
    const tree = await api.codeTree("p1", { branch: "main", version: "local" });
    expect(tree.entries[0].path).toBe("a.rs");
    expect(invoke).toHaveBeenCalledWith("local_view", { query: { what: "tree", project_id: "p1", branch: "main", commit: null } });
    expect((await api.getBlock("b1")).block.title).toBe("Fix it");
    expect((await api.listEvents("b1")).map((e) => [e.id, e.seq])).toEqual([
      ["e1", 4],
      ["e2", 5],
    ]);
    expect(await (await api.artifactFile("p1", "plans/p.md")).text()).toBe("# Plan\n");
    // Nothing of the Hub's own (origin) is on this computer.
    await expect(api.codeTree("p1", { branch: "main", version: "origin" })).rejects.toThrow(/no copy/);
  });
});
