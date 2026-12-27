import { describe, expect, it } from "vitest";
import type { ItemOf } from "./timeline";
import { ansi, commandOutput, describeTool, diffLines, editRows, foldable, groupStats, readContent, shortPath, summarize, toolEdits } from "./tools";

let n = 0;
function tool(title: string, raw: Record<string, unknown>, status = "completed"): ItemOf<"tool"> {
  n++;
  return {
    kind: "tool",
    id: `e${n}`,
    ids: [`e${n}`],
    seq: n,
    rev: n,
    at: 0,
    payload: { type: "tool_call", tool_call_id: `t${n}`, title, status, raw },
    toolKind: typeof raw.kind === "string" ? raw.kind : undefined,
  };
}

describe("one line per tool call", () => {
  it("reads: path and range, in the past or while it runs", () => {
    const read = tool("Read src/a.rs (1 - 40)", { kind: "read" });
    expect(describeTool(read)).toMatchObject({ sort: "read", verb: "Read", target: "src/a.rs", detail: "lines 1–40" });
    expect(describeTool(read, true).verb).toBe("Reading");
    expect(describeTool(tool("Read b.ts (from line 12)", { kind: "read" })).detail).toBe("from line 12");
  });

  it("commands: the command, its first line, and the exit code", () => {
    const ran = describeTool(tool("cargo test\n  --all", { kind: "execute", exitCode: 101 }));
    expect(ran).toMatchObject({ sort: "execute", verb: "Ran", target: "cargo test …", exit: 101 });
    expect(describeTool(tool("", { kind: "execute", rawInput: { command: "ls" } })).target).toBe("ls");
  });

  it("edits: counts real changed lines and shortens the path as the title has it", () => {
    const edit = tool("Edit src/a.ts", {
      kind: "edit",
      content: [{ type: "diff", path: "/home/me/p/src/a.ts", oldText: "a\nb\nc", newText: "a\nB\nc\nd" }],
      locations: [{ path: "/home/me/p/src/a.ts", line: 10 }],
    });
    expect(describeTool(edit)).toMatchObject({ verb: "Edited", target: "src/a.ts", added: 2, deleted: 1 });
  });

  it("a new file is created, not written", () => {
    const write = tool("Write src/new.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/new.ts", oldText: null, newText: "x\ny\n" }] });
    expect(describeTool(write)).toMatchObject({ verb: "Created", target: "src/new.ts", added: 2, deleted: 0 });
  });

  it("several files: counted, and the paths without what they share", () => {
    const edit = tool("apply_patch", {
      kind: "edit",
      content: [
        { type: "diff", path: "/p/src/a.ts", oldText: "1", newText: "2" },
        { type: "diff", path: "/p/lib/b.ts", oldText: "1", newText: "2" },
      ],
    });
    expect(describeTool(edit)).toMatchObject({ verb: "Edited", target: "2 files" });
    expect(shortPath("/p/src/a.ts", "", ["/p/src/a.ts", "/p/lib/b.ts"])).toBe("src/a.ts");
  });

  it("files of the artifacts go by the artifacts' name", () => {
    expect(describeTool(tool("Write /home/me/code/p-turnout/.artifacts/plans/a.md", { kind: "edit" })).target).toBe("artifacts/plans/a.md");
  });

  it("other tools keep their title", () => {
    expect(describeTool(tool("turnout: switch branch", { kind: "other" }))).toMatchObject({ verb: "", target: "turnout: switch branch" });
  });
});

describe("runs of tool calls", () => {
  it("are summed up in the order they came", () => {
    const items = [
      tool("Read a", { kind: "read" }),
      tool("ls", { kind: "execute" }),
      tool("Read b", { kind: "read" }),
      tool("grep -n x", { kind: "search" }),
      tool("mcp: thing", {}),
    ];
    expect(summarize(items)).toBe("Read 2 files, ran 1 command, searched once, used 1 tool");
  });

  it("distinguishes writes, edits, deletes and moves, and deduplicates file paths", () => {
    expect(
      summarize([
        tool("Write src/a.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/a.ts", oldText: null, newText: "a\n" }] }),
        tool("Write src/b.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/b.ts", oldText: null, newText: "b\n" }] }),
        tool("Write src/c.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/c.ts", oldText: null, newText: "c\n" }] }),
      ]),
    ).toBe("Wrote 3 files");

    expect(
      summarize([
        tool("apply_patch", {
          kind: "edit",
          content: [
            { type: "diff", path: "/p/src/a.ts", oldText: "1", newText: "2" },
            { type: "diff", path: "/p/src/b.ts", oldText: "1", newText: "2" },
          ],
        }),
        tool("Edit src/b.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/b.ts", oldText: "2", newText: "3" }] }),
        tool("Edit src/c.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/c.ts", oldText: "1", newText: "2" }] }),
      ]),
    ).toBe("Edited 3 files");

    expect(
      summarize([
        tool("Read a.ts", { kind: "read" }),
        tool("Read b.ts", { kind: "read" }),
        tool("Edit a.ts", { kind: "edit", content: [{ type: "diff", path: "/p/a.ts", oldText: "1", newText: "2" }] }),
        tool("Delete old.ts", { kind: "delete" }),
        tool("Move x.ts", { kind: "move" }),
      ]),
    ).toBe("Read 2 files, edited 1 file, deleted 1 file, moved 1 file");
  });

  it("totals added and deleted lines across a group", () => {
    const items = [
      tool("Edit a.ts", { kind: "edit", content: [{ type: "diff", path: "/p/a.ts", oldText: "a\nb\n", newText: "a\nB\nc\n" }] }),
      tool("Write b.ts", { kind: "edit", content: [{ type: "diff", path: "/p/b.ts", oldText: null, newText: "x\ny\n" }] }),
      tool("Read c.ts", { kind: "read" }),
    ];
    expect(groupStats(items)).toEqual({ added: 4, deleted: 1 });
  });

  it("folds finished successful calls including edits, but never failures, active calls, or notes", () => {
    expect(foldable(tool("Read a", { kind: "read" }))).toBe(true);
    expect(foldable(tool("Edit a", { kind: "edit" }))).toBe(true);
    expect(foldable(tool("Edit a", { kind: "edit", content: [{ type: "diff", path: "/p/a", oldText: "1", newText: "2" }] }))).toBe(true);
    expect(foldable(tool("Delete a", { kind: "delete" }))).toBe(true);
    expect(foldable(tool("Move a", { kind: "move" }))).toBe(true);
    expect(foldable(tool("Read a", { kind: "read" }, "in_progress"))).toBe(false);
    expect(foldable(tool("Edit a", { kind: "edit" }, "pending"))).toBe(false);
    expect(foldable(tool("sleep 10", { kind: "execute" }, "background"))).toBe(false);
    expect(foldable(tool("Read a", { kind: "read" }, "failed"))).toBe(false);
    expect(foldable(tool("make", { kind: "execute", exitCode: 2 }))).toBe(false);
    expect(foldable(tool("Setup", { turnout: "setup" }))).toBe(false);
  });
});

describe("diffs", () => {
  it("compares line by line, removed lines first", () => {
    expect(diffLines("a\nb\nc\n", "a\nx\nc\n")).toEqual([
      { kind: "ctx", text: "a" },
      { kind: "del", text: "b" },
      { kind: "add", text: "x" },
      { kind: "ctx", text: "c" },
    ]);
    expect(diffLines("", "new\n").map((l) => l.kind)).toEqual(["add"]);
  });

  it("numbers from where the agent said, and folds long unchanged stretches", () => {
    const old = Array.from({ length: 20 }, (_, i) => `l${i}`).join("\n");
    const rows = editRows({ path: "a.ts", old, new: old.replace("l10", "L10"), line: 100 });
    expect(rows[0]).toEqual({ kind: "hunk", text: "7 unchanged lines" });
    const del = rows.find((r) => r.kind === "del")!;
    expect(del).toMatchObject({ text: "l10", old: 110 });
    expect(rows.find((r) => r.kind === "add")).toMatchObject({ text: "L10", new: 110 });
    expect(rows.at(-1)).toEqual({ kind: "hunk", text: "6 unchanged lines" });
    // Without a line, no numbers.
    expect(editRows({ path: "a.ts", old: "a", new: "b" }).every((r) => r.new === undefined && r.old === undefined)).toBe(true);
  });

  it("takes the pieces and their lines from ACP content", () => {
    const raw = {
      content: [
        { type: "diff", path: "/a", oldText: "x", newText: "y" },
        { type: "diff", path: "/a", oldText: null, newText: "z" },
      ],
      locations: [
        { path: "/a", line: 3 },
        { path: "/a", line: 9 },
      ],
    };
    expect(toolEdits(raw)).toEqual([
      { path: "/a", old: "x", new: "y", line: 3 },
      { path: "/a", old: null, new: "z", line: 9 },
    ]);
  });
});

describe("reads", () => {
  it("drop the fence and turn the numbers agents put in front into the gutter", () => {
    const raw = { content: [{ type: "content", content: { type: "text", text: "```\n12\tfn a() {}\n13\t}\n[File truncated: showing 2 of 9 lines]\n```" } }] };
    expect(readContent(raw)).toEqual({
      rows: [
        { kind: "ctx", text: "fn a() {}", new: 12 },
        { kind: "ctx", text: "}", new: 13 },
      ],
      more: "File truncated: showing 2 of 9 lines",
    });
    expect(readContent({ content: [{ type: "content", content: { type: "text", text: "plain" } }] })).toEqual({ rows: [{ kind: "ctx", text: "plain" }] });
    expect(readContent({})).toBeNull();
  });
});

describe("command output", () => {
  it("keeps red, green, yellow, bold and dim; drops other escapes; a carriage return starts the line again", () => {
    expect(ansi("\x1b[1m\x1b[31merror\x1b[0m: x\n\x1b[2Kdl 10%\rdl 100%\n\x1b]0;title\x07\x1b[32mok\x1b[39m")).toEqual([
      { text: "error", tone: "err", bold: true },
      { text: ": x\ndl 100%\n" },
      { text: "ok", tone: "ok" },
    ]);
    expect(ansi("\x1b[38;5;196mred?\x1b[0m")).toEqual([{ text: "red?" }]);
  });

  it("comes from the terminal, else from what the agent reported", () => {
    expect(commandOutput({ rawOutput: "a\n\n" })).toBe("a");
    expect(commandOutput({ rawOutput: { stdout: "out", stderr: "err" } })).toBe("out\nerr");
    expect(commandOutput({ content: [{ type: "content", content: { type: "text", text: "```console\nhi\n```" } }] })).toBe("hi");
    expect(commandOutput({})).toBeNull();
  });
});
