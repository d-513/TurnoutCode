import { describe, expect, it } from "vitest";
import { isQuarantineBranch, relativeTime } from "./format";
import { href, parseRoute, type Route } from "./router";
import { buildTimeline, excerpt, inOrder, waitingForUser, splitMessage, toolOutput, withQuotes } from "./timeline";
import { event, handoff } from "../test/fixtures";

describe("format", () => {
  it("relativeTime / quarantine", () => {
    expect(relativeTime(0)).toBe("never");
    expect(relativeTime(1000, 1000 + 5_000)).toBe("just now");
    expect(relativeTime(0 + 1, 1 + 90_000)).toBe("1m ago");
    expect(relativeTime(1, 1 + 3 * 86_400_000)).toBe("3d ago");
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
      { name: "block", blockId: "b1", tab: "screen" },
      { name: "block", blockId: "b1", tab: "browser" },
      { name: "block", blockId: "b1", tab: "session", side: "screen" },
      { name: "terminal", projectId: "p1", branch: "feat/x", node: "n1" },
      { name: "terminal", projectId: "p1" },
      { name: "app", projectId: "p1", branch: "feat/x" },
      { name: "block", blockId: "b1", tab: "session", artifact: "plans/a b&c.md", attach: ["uploads/x (2).png", "plans/a.md"] },
      { name: "new-chat", projectId: "p1", attach: ["plans/login.md"] },
      { name: "artifacts", projectId: "p1", path: "plans/a b.md" },
      { name: "artifacts", projectId: "p1" },
      { name: "dashboards", projectId: "p1", dashboard: "fan-out" },
      { name: "dashboards", projectId: "p1" },
      { name: "nodes" },
    ] satisfies Route[]) {
      expect(parseRoute(href(r))).toEqual(r);
    }
  });
  it("keeps the code browser's position in the URL, without the defaults", () => {
    const at = { name: "code", projectId: "p 1", branch: "feat/x&y", view: "changes", version: "origin", path: "src/a b?.ts" } as const;
    expect(parseRoute(href(at))).toEqual(at);
    expect(href({ name: "code", projectId: "p1", view: "files", version: "local" })).toBe("#/projects/p1/code");
    expect(parseRoute("#/projects/p1/code?view=bogus&version=bogus")).toMatchObject({ name: "code", view: "files", version: "local" });
  });
  it("falls back to projects and the session tab", () => {
    expect(parseRoute("#/nope")).toEqual({ name: "projects" });
    expect(parseRoute("")).toEqual({ name: "projects" });
    expect(parseRoute("#/blocks/b1/bogus")).toEqual({ name: "block", blockId: "b1", tab: "session" });
    expect(parseRoute("#/blocks/b1/terminal")).toEqual({ name: "block", blockId: "b1", tab: "session" });
  });
});

describe("timeline", () => {
  it("coalesces agent chunks, merges tool updates and pairs approvals", () => {
    const evs = [
      event("b", 1, { type: "user_prompt", text: "do it", attachments: [] }),
      event("b", 2, { type: "agent_msg", text: "Hel", harness: "claude_code" }),
      event("b", 3, { type: "agent_msg", text: "lo", harness: "claude_code" }),
      event("b", 4, { type: "tool_call", tool_call_id: "t1", title: "Read file", status: "in_progress", raw: {} }),
      event("b", 5, { type: "tool_call", tool_call_id: "t1", title: "", status: "completed", raw: { ok: 1 } }),
      event("b", 6, { type: "approval_req", request_id: "r1", title: "Run rm?", options: [{ id: "allow", name: "Allow", kind: "allow_once" }] }),
      event("b", 7, { type: "approval_req", request_id: "r2", title: "Push?", options: [] }),
      event("b", 8, { type: "approval_res", request_id: "r1", choice: "allow" }),
    ];
    const items = buildTimeline(evs);
    expect(items.map((i) => i.kind)).toEqual(["user", "agent", "tool", "approval", "approval"]);
    expect(items[1]).toMatchObject({ id: "e-b-2", ids: ["e-b-2", "e-b-3"], payload: { text: "Hello" } });
    expect(items[2]).toMatchObject({ kind: "tool", rev: 5, payload: { title: "Read file", status: "completed" } });
    expect(waitingForUser(items).map((a) => a.payload.request_id)).toEqual(["r2"]);
  });

  it("does not coalesce across harness handoff", () => {
    const items = buildTimeline([
      event("b", 1, { type: "agent_msg", text: "a", harness: "claude_code" }),
      event("b", 2, handoff("claude_code", "codex")),
      event("b", 3, { type: "agent_msg", text: "b", harness: "codex" }),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["agent", "handoff", "agent"]);
  });

  it("shows a clear between what was said before and after, and ends the text there", () => {
    const items = buildTimeline([
      event("b", 1, { type: "agent_msg", text: "a", harness: "codex" }),
      event("b", 2, { type: "cleared" }),
      event("b", 3, { type: "agent_msg", text: "b", harness: "codex" }),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["agent", "cleared", "agent"]);
  });

  it("leaves out what a turn changed, but ends the text there", () => {
    const say = (seq: number) => event("b", seq, { type: "agent_msg", text: String(seq), harness: "codex" });
    const items = buildTimeline([say(1), event("b", 2, { type: "diff", files_changed: 1, lines_added: 1, lines_deleted: 0, stat: "", patch: null }), say(3)]);
    expect(items.map((i) => i.kind)).toEqual(["agent", "agent"]);
  });

  it("keeps items that did not change, so they are not drawn again", () => {
    const evs = [
      event("b", 1, { type: "user_prompt", text: "a", attachments: [] }),
      event("b", 2, { type: "tool_call", tool_call_id: "t", title: "ls", status: "pending", raw: {} }),
    ];
    const first = buildTimeline(evs);
    const next = buildTimeline([...evs, event("b", 3, { type: "tool_call", tool_call_id: "t", title: "ls", status: "completed", raw: {} })], first);
    expect(next[0]).toBe(first[0]);
    expect(next[1]).not.toBe(first[1]);
  });

  it("keeps a turn together when a message comes in the middle of it", () => {
    const say = (seq: number, text: string, harness: "claude_code" | "codex", turn: number) => event("b", seq, { type: "agent_msg", text, harness }, turn);
    const first = [event("b", 1, { type: "user_prompt", text: "FIVE", attachments: [] }), say(2, "Let me ", "claude_code", 1), event("b", 3, { type: "user_prompt", text: "SIX", attachments: [] })];
    const before = buildTimeline(first);
    const evs = [...first, say(4, "see.", "claude_code", 1), event("b", 5, handoff("claude_code", "codex"), 3), say(6, "Six.", "codex", 3)];
    const items = buildTimeline(evs, before);
    expect(items.map((i) => (i.kind === "user" || i.kind === "agent" ? i.payload.text : i.kind))).toEqual(["FIVE", "Let me see.", "SIX", "handoff", "Six."]);
    expect(items[2]).toBe(before[2]);
    // From before there was a message.
    expect(inOrder([...evs, { ...say(7, "", "codex", 0), turn: null }])[0].seq).toBe(7);
  });
});

describe("artifacts on the track", () => {
  const wrote = (seq: number, path: string, turn = 1, deleted = false) => event("b", seq, { type: "artifact", path, deleted }, turn);

  it("merges what one turn wrote one after the other into one stop, each file once", () => {
    const first = [event("b", 1, { type: "user_prompt", text: "plan it", attachments: ["uploads/x.png"] }), wrote(2, "plans/a.md"), wrote(3, "notes.md")];
    const before = buildTimeline(first);
    expect(before.map((i) => i.kind)).toEqual(["user", "artifact"]);
    const evs = [
      ...first,
      wrote(4, "plans/a.md", 1, true),
      event("b", 5, { type: "agent_msg", text: "Done.", harness: "claude_code" }),
      wrote(6, "report.html"),
      event("b", 7, { type: "user_prompt", text: "", attachments: ["report.html"] }),
      wrote(8, "report.html", 7),
    ];
    const items = buildTimeline(evs, before);
    const stops = items.filter((i) => i.kind === "artifact");
    expect(stops.map((i) => i.files)).toEqual([
      [
        { type: "artifact", path: "plans/a.md", deleted: true },
        { type: "artifact", path: "notes.md", deleted: false },
      ],
      [{ type: "artifact", path: "report.html", deleted: false }],
      [{ type: "artifact", path: "report.html", deleted: false }],
    ]);
    expect(stops[0]).toMatchObject({ id: "e-b-2", ids: ["e-b-2", "e-b-3", "e-b-4"], rev: 4 });
    expect(items[1]).not.toBe(before[1]);
    expect(items[0]).toBe(before[0]);
    expect(items[0]).toMatchObject({ kind: "user", payload: { attachments: ["uploads/x.png"] } });
  });

  it("keeps the stops of different turns apart", () => {
    const items = buildTimeline([wrote(1, "a.md", 1), wrote(2, "b.md", 2)]);
    expect(items.map((i) => i.kind === "artifact" && i.files.length)).toEqual([1, 1]);
  });

  it("sends only quotes, or only text", () => {
    expect(withQuotes(["a"], "")).toBe("> a");
    expect(withQuotes([], "b")).toBe("b");
    expect(withQuotes(["a"], "b")).toBe("> a\n\nb");
    // A command has to stay first.
    expect(withQuotes(["a"], "/compact b")).toBe("/compact b\n\n> a");
  });
});

describe("tool output", () => {
  it("prefers what the tool printed and drops the fence agents add", () => {
    const content = [{ type: "content", content: { type: "text", text: "```console\ntotal 8\n```" } }];
    expect(toolOutput({ rawOutput: "total 8\n", content })).toBe("total 8");
    expect(toolOutput({ content })).toBe("total 8");
  });
  it("leaves edits to the diff view and drops longer fences too", () => {
    expect(toolOutput({ content: [{ type: "diff", path: "a.ts", oldText: "x", newText: "y\nz\n" }] })).toBeNull();
    expect(toolOutput({ content: [{ type: "content", content: { type: "text", text: "````\n```js\nx\n```\n````" } }] })).toBe("```js\nx\n```");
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

describe("prompts", () => {
  it("tell quotes, code and text apart", () => {
    expect(splitMessage("> a\n> **b**\n\nWhy?\n```sh\n> not a quote\n```")).toEqual([
      { kind: "quote", text: "a\n**b**" },
      { kind: "text", text: "\nWhy?\n" },
      { kind: "code", text: "> not a quote", lang: "sh" },
    ]);
    expect(splitMessage("a > b\n```\nopen")).toEqual([
      { kind: "text", text: "a > b\n" },
      { kind: "code", text: "open", lang: "" },
    ]);
  });

  it("start with what they answer to", () => {
    const sent = withQuotes(["one\n\ntwo", "three"], "And?");
    expect(sent).toBe("> one\n>\n> two\n\n> three\n\nAnd?");
    expect(splitMessage(sent).map((s) => s.text.trim())).toEqual(["one\n\ntwo", "three", "And?"]);
    expect(withQuotes([], "And?")).toBe("And?");
  });

  it("are recognised by how they begin", () => {
    expect(excerpt("> old\n\n## The **plan** is [here](x.md), and it is `long` enough now\n\nMore")).toBe("The plan is here, and it is long enough now");
    expect(excerpt("Two findings:\n\n- [x] `a` is wrong")).toBe("Two findings: a is wrong");
    expect(excerpt("```sh\ncargo test\n```")).toBe("cargo test");
    expect(excerpt("> only a quote")).toBe("only a quote");
    expect(excerpt("x".repeat(500)).length).toBe(161);
  });
});
