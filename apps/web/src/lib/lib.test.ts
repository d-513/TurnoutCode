import { describe, expect, it } from "vitest";
import { previewUrl } from "./preview";
import { baseWeight, isQuarantineBranch, relativeTime, slug, visualWeight } from "./format";
import { href, parseRoute } from "./router";
import { buildTimeline, diffLineClass, pendingApprovals, toolOutput } from "./timeline";
import { block, event } from "../test/fixtures";

describe("format", () => {
  it("visual weight mirrors Block::visual_weight", () => {
    expect(baseWeight({ kind: "chat", files_changed: 0, lines_added: 0, lines_deleted: 0 })).toBe("micro_dot");
    expect(baseWeight({ kind: "plan", files_changed: 0, lines_added: 0, lines_deleted: 0 })).toBe("pill");
    expect(baseWeight({ kind: "task", files_changed: 2, lines_added: 20, lines_deleted: 0 })).toBe("pill");
    expect(baseWeight({ kind: "task", files_changed: 5, lines_added: 1, lines_deleted: 0 })).toBe("card");
    expect(baseWeight({ kind: "task", files_changed: 1, lines_added: 150, lines_deleted: 50 })).toBe("card");
  });

  it("promotes dependency parents and approval gates to cards", () => {
    const a = block({ files_changed: 0, kind: "chat" });
    const c = block({ files_changed: 0, kind: "chat" });
    const deps = [{ parent_block_id: a.id, child_block_id: c.id, require_approval: true }];
    expect(visualWeight(a, deps)).toBe("card");
    expect(visualWeight(c, deps)).toBe("card");
    expect(visualWeight(c, [{ ...deps[0], require_approval: false }])).toBe("micro_dot");
    expect(visualWeight(block({ files_changed: 0, kind: "chat", status: "needs_approval" }), [])).toBe("card");
  });

  it("relativeTime / slug / quarantine", () => {
    expect(relativeTime(0)).toBe("never");
    expect(relativeTime(1000, 1000 + 5_000)).toBe("just now");
    expect(relativeTime(0 + 1, 1 + 90_000)).toBe("1m ago");
    expect(relativeTime(1, 1 + 3 * 86_400_000)).toBe("3d ago");
    expect(slug("feat/Auth_API")).toBe("feat-auth-api");
    expect(isQuarantineBranch("feat/x-offline-laptop")).toBe(true);
    expect(isQuarantineBranch("feat/offline-mode")).toBe(false);
  });
});

describe("router", () => {
  it("round-trips routes", () => {
    for (const r of [
      { name: "projects" },
      { name: "project", projectId: "p 1" },
      { name: "project", projectId: "p 1", branch: "feat/x&y" },
      { name: "new-chat", projectId: "p1", branch: "feat/x" },
      { name: "block", blockId: "b1", tab: "session" },
      { name: "block", blockId: "b1", tab: "terminal" },
      { name: "nodes" },
    ] as const) {
      expect(parseRoute(href(r))).toEqual(r);
    }
  });
  it("keeps the code browser's position in the URL, without the defaults", () => {
    const at = { name: "code", projectId: "p 1", branch: "feat/x&y", view: "commits", version: "origin", commit: "abc123", path: "src/a b?.ts" } as const;
    expect(parseRoute(href(at))).toEqual(at);
    expect(href({ name: "code", projectId: "p1", view: "files", version: "local" })).toBe("#/projects/p1/code");
    expect(parseRoute("#/projects/p1/code?view=bogus&version=bogus")).toMatchObject({ name: "code", view: "files", version: "local" });
  });
  it("falls back to projects and the session tab", () => {
    expect(parseRoute("#/nope")).toEqual({ name: "projects" });
    expect(parseRoute("")).toEqual({ name: "projects" });
    expect(parseRoute("#/blocks/b1/bogus")).toEqual({ name: "block", blockId: "b1", tab: "session" });
  });
});

describe("timeline", () => {
  it("coalesces agent chunks, merges tool updates and pairs approvals", () => {
    const evs = [
      event("b", 1, { type: "user_prompt", text: "do it" }),
      event("b", 2, { type: "agent_msg", text: "Hel", harness: "claude_code" }),
      event("b", 3, { type: "agent_msg", text: "lo", harness: "claude_code" }),
      event("b", 4, { type: "tool_call", tool_call_id: "t1", title: "Read file", status: "in_progress", raw: {} }),
      event("b", 5, { type: "tool_call", tool_call_id: "t1", title: "", status: "completed", raw: { ok: 1 } }),
      event("b", 6, { type: "approval_req", request_id: "r1", title: "Run rm?", options: ["allow"] }),
      event("b", 7, { type: "approval_req", request_id: "r2", title: "Push?", options: [] }),
      event("b", 8, { type: "approval_res", request_id: "r1", choice: "allow" }),
    ];
    const items = buildTimeline(evs);
    expect(items.map((i) => i.kind)).toEqual(["user", "agent", "tool", "approval", "approval"]);
    expect(items[1].kind === "agent" && items[1].payload.text).toBe("Hello");
    expect(items[2]).toMatchObject({ kind: "tool", updates: 1, payload: { title: "Read file", status: "completed" } });
    expect(pendingApprovals(items).map((a) => a.payload.request_id)).toEqual(["r2"]);
  });

  it("does not coalesce across harness handoff", () => {
    const items = buildTimeline([
      event("b", 1, { type: "agent_msg", text: "a", harness: "claude_code" }),
      event("b", 2, { type: "handoff", from: "claude_code", to: "codex", context: "ctx" }),
      event("b", 3, { type: "agent_msg", text: "b", harness: "codex" }),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["agent", "handoff", "agent"]);
  });

  it("classifies diff lines", () => {
    expect(["+++ b/x", "@@ -1 +1 @@", "+a", "-b", " c"].map(diffLineClass)).toEqual(["meta", "hunk", "add", "del", "ctx"]);
  });
});

describe("preview address", () => {
  const b = { branch: "feat/Auth" };
  const p = { name: "My API" };
  it("needs no setup when the Hub is on this computer", () => {
    expect(previewUrl(b, p, null, { protocol: "http:", hostname: "127.0.0.1", port: "7878" })).toBe("http://feat-auth.my-api.localhost:7878/");
  });
  it("uses the Hub's preview domain otherwise", () => {
    const remote = { protocol: "https:", hostname: "hub.example.com", port: "" };
    expect(previewUrl(b, p, "preview.example.com", remote)).toBe("https://feat-auth.my-api.preview.example.com/");
    expect(previewUrl(b, p, null, remote)).toBeNull();
  });
});

describe("tool output", () => {
  it("prefers what the tool printed and drops the fence agents add", () => {
    const content = [{ type: "content", content: { type: "text", text: "```console\ntotal 8\n```" } }];
    expect(toolOutput({ rawOutput: "total 8\n", content })).toBe("total 8");
    expect(toolOutput({ content })).toBe("total 8");
  });
  it("shows edits as added and removed lines", () => {
    expect(toolOutput({ content: [{ type: "diff", path: "a.ts", oldText: "x", newText: "y\nz\n" }] })).toBe("a.ts\n-x\n+y\n+z");
  });
  it("is null when there is nothing to read", () => {
    for (const raw of [null, "x", {}, { rawOutput: " " }, { rawOutput: { code: 1 } }]) expect(toolOutput(raw)).toBeNull();
  });
  it("remembers the kind of a call, which only its first event carries", () => {
    const [it0] = buildTimeline([
      event("b", 1, { type: "tool_call", tool_call_id: "t", title: "Terminal", status: "pending", raw: { kind: "execute" } }),
      event("b", 2, { type: "tool_call", tool_call_id: "t", title: "ls", status: "completed", raw: {} }),
    ]);
    expect(it0).toMatchObject({ toolKind: "execute", payload: { title: "ls" } });
  });
});
