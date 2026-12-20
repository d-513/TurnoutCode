import { describe, expect, it, vi } from "vitest";
import type { Block, BranchGraph, SessionEvent } from "../bindings";
import { api, isOffline } from "./client";
import { hubLink, onHubBack, ping } from "./hub";
import { mergeEvents, mergeGraph, mergeProjects, type LocalProject } from "./offline";
import { keepCall, keyOf, save, saved, type KeptCall } from "./snapshot";
import { offlineWords } from "../components/Offline";
import { mockFetch } from "../test/fixtures";

const block = (id: string, branch: string, updated_at = 1): Block =>
  ({ id, project_id: "p1", branch, title: id, status: "completed", updated_at, created_at: 1 }) as Block;
const ev = (id: string, seq: number): SessionEvent =>
  ({ id, block_id: "b1", seq, event_type: "agent_msg", payload: { type: "agent_msg", text: id, harness: "claude_code" }, turn: null, created_at: seq }) as unknown as SessionEvent;
const project = (id: string, name = id) => ({ id, name, bare_repo_path: "", default_branch: "main", created_at: 0 });

describe("the Hub can't be reached", () => {
  it("answers reads from the last copy, refuses changes, and goes back once the Hub answers", async () => {
    const fetch = mockFetch({ "GET /projects": () => [project("p1", "api")], "GET /health": () => ({ ok: true }) });
    expect((await api.listProjects()).map((p) => p.name)).toEqual(["api"]);
    expect(hubLink.get().state).toBe("online");
    await vi.waitFor(async () => expect(await saved("/projects")).toBeTruthy());

    fetch.mockRejectedValue(new TypeError("Failed to fetch"));
    expect((await api.listProjects()).map((p) => p.name)).toEqual(["api"]);
    expect(hubLink.get().state).toBe("offline");
    const err = await api.createProject({ name: "x", origin_url: null, default_branch: null }).catch((e) => e);
    expect(isOffline(err)).toBe(true);
    // Nothing kept of this one.
    expect(isOffline(await api.listNodes().catch((e) => e))).toBe(true);
    // Known offline: reads don't wait for the network.
    const calls = fetch.mock.calls.length;
    await api.listProjects();
    expect(fetch.mock.calls.length).toBe(calls);

    const back = vi.fn();
    const off = onHubBack(back);
    fetch.mockImplementation(async () => new Response("{}", { status: 200 }));
    expect(await ping()).toBe(true);
    expect(hubLink.get().state).toBe("online");
    expect(back).toHaveBeenCalledTimes(1);
    off();
  });

  it("keeps a chat's events as one list across pages", async () => {
    await save("/blocks/b1/events", [ev("a", 1), ev("b", 2)]);
    await save("/blocks/b1/events?after_seq=2", [ev("c", 3)]);
    expect(keyOf("/blocks/b1/events?after_seq=2")).toBe("/blocks/b1/events");
    expect(((await saved("/blocks/b1/events"))!.value as SessionEvent[]).map((e) => e.id)).toEqual(["a", "b", "c"]);
    expect(((await saved("/blocks/b1/events?after_seq=1"))!.value as SessionEvent[]).map((e) => e.id)).toEqual(["b", "c"]);
    // A whole load replaces the list (the chat may have gone back).
    await save("/blocks/b1/events", [ev("a", 1)]);
    expect(((await saved("/blocks/b1/events"))!.value as SessionEvent[]).map((e) => e.id)).toEqual(["a"]);
  });
});

describe("what this computer has, laid over the last copy", () => {
  const local: LocalProject = {
    project: project("p1", "api"),
    branches: [
      { branch: "main", path: "/c/api-turnout/main", exists: true, tip: { sha: "new", subject: "s", body: "", author: "a", committed_at: 5, parents: [], on_origin: false }, uncommitted: 2 },
      { branch: "feat", path: "/c/api-turnout/feat", exists: true, tip: null, uncommitted: 0 },
      { branch: "gone", path: "/c/api-turnout/gone", exists: false, tip: null, uncommitted: 0 },
    ],
    blocks: [block("b1", "main", 9), block("b2", "feat")],
  };

  it("projects: the Hub's list plus those only this computer knows", () => {
    expect(mergeProjects([project("p0")], [local]).map((p) => p.id)).toEqual(["p0", "p1"]);
    expect(mergeProjects(undefined, [local]).map((p) => p.name)).toEqual(["api"]);
  });

  it("timeline: folders and chats of this computer over the copy, or a timeline made from them", () => {
    const kept = { project_id: "p1", lanes: [{ branch: "main", blocks: [block("b1", "main", 1)], behind_origin: 0, ahead_origin: 0, tip: null, dirty: null }], dependencies: [] } as unknown as BranchGraph;
    const g = mergeGraph(kept, local, "p1")!;
    expect(g.lanes.map((l) => l.branch)).toEqual(["main", "feat"]);
    expect(g.lanes[0].tip?.sha).toBe("new");
    expect(g.lanes[0].dirty?.files).toBe(2);
    expect(g.lanes[0].blocks[0].updated_at).toBe(9);
    expect(g.lanes[1].blocks.map((b) => b.id)).toEqual(["b2"]);
    // The copy itself is untouched.
    expect(kept.lanes[0].blocks[0].updated_at).toBe(1);
    expect(mergeGraph(undefined, local, "p1")!.lanes.map((l) => [l.branch, l.blocks.length])).toEqual([
      ["main", 1],
      ["feat", 1],
    ]);
    expect(mergeGraph(undefined, undefined, "p1")).toBeUndefined();
  });

  it("conversation: what this computer has that the copy lacks goes after it", () => {
    const merged = mergeEvents([ev("a", 1), ev("b", 7)], [ev("a", 1), ev("c", 2)]);
    expect(merged.map((e) => [e.id, e.seq])).toEqual([
      ["a", 1],
      ["b", 7],
      ["c", 8],
    ]);
  });
});

describe("the offline note", () => {
  it("says what is shown and when the Hub was last seen", () => {
    expect(offlineWords({ state: "online", seen: 1 }, true)).toBeNull();
    expect(offlineWords({ state: "offline", seen: 0 + 1_000 }, true, 1_000 + 12 * 60_000)!.long).toBe(
      "Offline, showing what's on this computer. Hub last seen 12m ago.",
    );
    expect(offlineWords({ state: "offline", seen: null }, false)!.long).toBe("Offline, showing what this device saved. Hub not reached yet.");
  });
});

describe("a dashboard's calls", () => {
  const call = (fn: string, ...args: unknown[]) => api.callDashboard("p1", "fan-out", { function: fn, args });

  it("gives the last answer to the same call, and says from when", async () => {
    let n = 0;
    const fetch = mockFetch({
      "POST /projects/p1/dashboards/fan-out/call": (body) => ({ value: [(body as { function: string }).function, ++n], changed: false }),
      "DELETE /projects/p1/dashboards/fan-out/data": () => new Response(null, { status: 204 }),
    });
    await call("list", { ok: true });
    expect(await call("list", { ok: true })).toEqual({ value: ["list", 2], changed: false });
    await call("list", { ok: false });

    const online = fetch.getMockImplementation()!;
    fetch.mockRejectedValue(new TypeError("Failed to fetch"));
    const kept = await call("list", { ok: true });
    expect(kept.value).toEqual(["list", 2]);
    expect(Date.now() - kept.kept_at!).toBeLessThan(10_000);
    expect(isOffline(await call("list").catch((e) => e))).toBe(true);
    expect(isOffline(await api.updateDashboard("p1", "fan-out", { tell: true }).catch((e) => e))).toBe(true);

    // Its data deleted: so are the copies.
    fetch.mockImplementation(online);
    await ping();
    await api.deleteDashboardData("p1", "fan-out");
    fetch.mockRejectedValue(new TypeError("Failed to fetch"));
    expect(isOffline(await call("list", { ok: true }).catch((e) => e))).toBe(true);
  });

  it("never lets a change seem to work without the Hub", async () => {
    let changed = false;
    const fetch = mockFetch({ "POST /projects/p1/dashboards/fan-out/call": () => ({ value: "done", changed }) });
    await call("toggle", 1);
    changed = true;
    await call("toggle", 1);
    fetch.mockRejectedValue(new TypeError("Failed to fetch"));
    expect(isOffline(await call("toggle", 1).catch((e) => e))).toBe(true);
  });

  it("keeps only so much: the oldest of the dashboard go first, then the oldest of all", () => {
    const limits = { count: 2, bytes: 100, total: 150, key: 99 };
    const kept = (key: string, at: number, bytes = 10, of = "a"): KeptCall => ({ key, of, bytes, at });
    const full = [kept("1", 1), kept("2", 2), kept("x", 0, 10, "b")];
    expect(keepCall(full, kept("3", 3), limits)).toMatchObject({ drop: ["1"], index: [{ key: "3" }, { key: "2" }, { key: "x" }] });
    // The same call again takes its own place.
    expect(keepCall(full, kept("1", 3), limits).drop).toEqual([]);
    expect(keepCall(full, kept("3", 3, 95), limits).drop).toEqual(["2", "1"]);
    expect(keepCall(full, kept("3", 3, 101), limits).drop).toEqual(["3"]);
    expect(keepCall([kept("x", 1, 90, "b")], kept("3", 3, 90), limits).drop).toEqual(["x"]);
  });
});
