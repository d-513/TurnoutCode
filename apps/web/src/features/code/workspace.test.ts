import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileEdit, SaveFilesResponse } from "../../bindings";
import { HubError } from "../../api/client";
import { ALIVE_EVERY, ASK_AGAIN, IDLE_AFTER, SAVE_AFTER, Workspace, type EditApi } from "./workspace";

/** A Hub with files whose hash is their text. */
function hub(files: Record<string, string> = { "a.ts": "one" }) {
  const h = {
    files,
    log: [] as string[],
    session: null as string | null,
    locked: null as string | null,
    fail: null as Error | null,
    n: 0,
    api: {} as EditApi,
  };
  const refuse = (status: number, message: string) => new HubError(status, { code: "x", message });
  h.api = {
    async open() {
      h.log.push("open");
      if (h.locked) throw refuse(409, h.locked);
      h.session = `s${++h.n}`;
      return { id: h.session, project_id: "p", branch: "b", node_id: null, node_name: null, opened_at: 0 };
    },
    async save(id: string, edits: FileEdit[]): Promise<SaveFilesResponse> {
      if (h.fail) throw h.fail;
      if (id !== h.session) throw refuse(404, "no session");
      h.log.push(edits.map((e) => (e.op === "rename" ? `${e.from}>${e.to}` : `${e.op} ${e.path}`)).join() || "alive");
      const stale = edits.flatMap((e) => (e.op === "write" && (files[e.path] ?? null) !== e.base ? [e.path] : []));
      if (stale.length) return { saved: [], stale };
      for (const e of edits) {
        if (e.op === "write") files[e.path] = e.text;
        else if (e.op === "delete") delete files[e.path];
        else {
          files[e.to] = files[e.from];
          delete files[e.from];
        }
      }
      return { saved: edits.flatMap((e) => (e.op === "write" ? [{ path: e.path, hash: e.text }] : [])), stale: [] };
    },
    async close() {
      h.log.push("close");
      h.session = null;
    },
    read: async (path) => (path in files ? { path, size: 1, text: files[path], binary: false, too_large: false, change: null, hash: files[path] } : null),
  };
  return h;
}

const KEY = "turnout.code.v1:p:b";
const settled = () => vi.advanceTimersByTimeAsync(0);
async function opened(h = hub()) {
  const ws = new Workspace(KEY, h.api);
  ws.enter();
  ws.open({ kind: "file", ref: "local", path: "a.ts" });
  await ws.load("a.ts");
  return { h, ws };
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

describe("editing a branch", () => {
  it("holds the branch from the first change until a while after the last", async () => {
    const { h, ws } = await opened();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(h.log).toEqual([]);
    ws.edit("a.ts", "two");
    await settled();
    expect(ws.state.phase).toBe("on");
    expect(h.log).toEqual(["open"]);
    await vi.advanceTimersByTimeAsync(SAVE_AFTER);
    expect(h.files["a.ts"]).toBe("two");
    await vi.advanceTimersByTimeAsync(ALIVE_EVERY);
    expect(h.log).toEqual(["open", "write a.ts", "alive"]);
    await vi.advanceTimersByTimeAsync(IDLE_AFTER);
    expect(h.log.at(-1)).toBe("close");
    expect(ws.state.phase).toBe("off");
  });

  it("keeps the tab that is edited", async () => {
    const { ws } = await opened();
    expect(ws.state.tabs[0].preview).toBe(true);
    ws.edit("a.ts", "two");
    expect(ws.state.tabs[0].preview).toBe(false);
  });

  it("keeps the text when a chat has the branch, over a reload too, and saves it later", async () => {
    const h = hub();
    h.locked = "Claude is working here";
    const { ws } = await opened(h);
    ws.edit("a.ts", "draft");
    await settled();
    expect(ws.state).toMatchObject({ phase: "refused", refusal: "Claude is working here" });
    expect(ws.losesWork(ws.state.active!)).toBe(true);
    ws.persist();
    ws.dispose();

    const again = new Workspace(KEY, h.api);
    again.enter();
    await again.load("a.ts");
    expect(again.state.buffers["a.ts"].text).toBe("draft");
    await settled();
    expect(again.state.phase).toBe("refused");
    h.locked = null;
    again.freed();
    await settled();
    expect(h.files["a.ts"]).toBe("draft");
  });

  it("asks again by itself when nobody says the branch is free", async () => {
    const h = hub();
    h.locked = "busy";
    const { ws } = await opened(h);
    ws.edit("a.ts", "draft");
    await settled();
    h.locked = null;
    await vi.advanceTimersByTimeAsync(ASK_AGAIN);
    expect(h.files["a.ts"]).toBe("draft");
  });

  it("opens a new session when the Hub ended this one", async () => {
    const { h, ws } = await opened();
    ws.edit("a.ts", "two");
    await ws.flush();
    h.session = null;
    ws.edit("a.ts", "three");
    expect(await ws.flush()).toBe(true);
    expect(h.files["a.ts"]).toBe("three");
    expect(h.log.filter((l) => l === "open")).toHaveLength(2);
  });

  it("leaves both versions to the user when somebody else changed the file", async () => {
    const { h, ws } = await opened();
    ws.edit("a.ts", "mine");
    h.files["a.ts"] = "theirs";
    expect(await ws.flush()).toBe(false);
    expect(h.files["a.ts"]).toBe("theirs");
    expect(ws.state.buffers["a.ts"]).toMatchObject({ text: "mine", theirs: { text: "theirs" } });
    await ws.settle("a.ts", "mine");
    expect(h.files["a.ts"]).toBe("mine");
  });

  it("says why saving failed, keeps the text and tries again", async () => {
    const { h, ws } = await opened();
    ws.edit("a.ts", "two");
    await settled();
    h.fail = new Error("node offline");
    await vi.advanceTimersByTimeAsync(SAVE_AFTER);
    expect(ws.state).toMatchObject({ saveError: "node offline", phase: "on" });
    h.fail = null;
    await vi.advanceTimersByTimeAsync(5000);
    expect(h.files["a.ts"]).toBe("two");
    expect(ws.state.saveError).toBeNull();
  });

  it("saves and lets go when the page is left", async () => {
    const { h, ws } = await opened();
    ws.edit("a.ts", "two");
    ws.leave();
    await vi.advanceTimersByTimeAsync(10);
    expect(h.files["a.ts"]).toBe("two");
    expect(h.log.at(-1)).toBe("close");
  });

  it("ignores an older version that arrives after a save", async () => {
    const { h, ws } = await opened();
    ws.edit("a.ts", "two");
    await ws.flush();
    h.files["a.ts"] = "one";
    await ws.load("a.ts");
    expect(ws.state.buffers["a.ts"].text).toBe("two");
  });

  it("renames and deletes files together with their tabs", async () => {
    const { h, ws } = await opened(hub({ "a.ts": "one", "d/b.ts": "b" }));
    await ws.run([{ op: "rename", from: "a.ts", to: "d/c.ts" }]);
    expect(ws.state.active).toBe("file:local:d/c.ts");
    expect(ws.state.buffers["d/c.ts"].text).toBe("one");
    await ws.run([{ op: "delete", path: "d" }]);
    expect(ws.state.tabs).toEqual([]);
    expect(h.log).toEqual(["open", "a.ts>d/c.ts", "delete d"]);
  });

  it("says who has the branch when a file can't be made", async () => {
    const h = hub();
    h.locked = "Claude is working here";
    const { ws } = await opened(h);
    await expect(ws.run([{ op: "write", path: "n.ts", text: "", base: null }])).rejects.toThrow("Claude is working here");
    expect(ws.state.phase).toBe("off");
  });
});
