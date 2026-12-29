import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { SessionPayload } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { ToolCall } from "../blocks/ToolCall";
import { Markdown } from "../blocks/Markdown";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { block, event, mockFetch, project } from "../../test/fixtures";
import type { ItemOf } from "../../lib/timeline";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

const call = (id: string, title: string, raw: Record<string, unknown>, status = "completed"): SessionPayload => ({ type: "tool_call", tool_call_id: id, title, status, raw });

function item(title: string, raw: Record<string, unknown>, status = "completed"): ItemOf<"tool"> {
  return { kind: "tool", id: "e1", ids: ["e1"], seq: 1, rev: 1, at: 0, payload: { type: "tool_call", tool_call_id: "t", title, status, raw }, toolKind: raw.kind as string | undefined };
}

function chat(events: SessionPayload[]) {
  const b = block({ id: "b1", status: "completed", title: "Tools", work: null });
  mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [event("b1", 1, { type: "user_prompt", text: "Look around", attachments: [] }), ...events.map((p, i) => event("b1", i + 2, p))],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
  });
  render(<BlockView blockId="b1" tab="session" />);
}

describe("tool calls in a chat", () => {
  it("fold a run of finished calls into one line that opens", async () => {
    chat([
      call("t1", "Read src/a.rs", { kind: "read" }),
      call("t2", "Read src/b.rs (1 - 20)", { kind: "read" }),
      call("t3", "cargo check", { kind: "execute", exitCode: 0 }),
      { type: "agent_msg", text: "Looks fine.", harness: "claude_code" },
    ]);
    const run = await screen.findByRole("button", { name: /Read 2 files, ran 1 command/ });
    expect(run.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("src/b.rs")).toBeNull();
    await userEvent.click(run);
    expect(screen.getByText("src/b.rs")).toBeTruthy();
    expect(screen.getByText("lines 1–20")).toBeTruthy();
    expect(screen.getByText("cargo check")).toBeTruthy();
  });

  it("folds mixed read/edit/write bursts into one summary while keeping failures visible and open", async () => {
    chat([
      call("t1", "Read src/a.rs", { kind: "read" }),
      call("t2", "Edit src/a.rs", { kind: "edit", content: [{ type: "diff", path: "/p/src/a.rs", oldText: "a", newText: "b\nc" }] }),
      call("t3", "Read src/c.rs", { kind: "read" }),
      call("t4", "make", { kind: "execute", exitCode: 2, rawOutput: "\x1b[31merror\x1b[0m: no rule" }, "failed"),
    ]);
    const group = await screen.findByRole("button", { name: /Read 2 files, edited 1 file/ });
    expect(group.getAttribute("aria-expanded")).toBe("false");
    expect(within(group).getByText("+2")).toBeTruthy();
    expect(within(group).getByText("−1")).toBeTruthy();
    // Expanding the group reveals the individual edit call and its diff.
    await userEvent.click(group);
    expect(screen.getByRole("button", { name: /Edited src\/a.rs/ })).toBeTruthy();
    // A failure is never folded into the group and stays open, its output coloured as the terminal had it.
    const failed = screen.getByRole("button", { name: /Ran make/ });
    expect(failed.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("error").className).toContain("text-err");
    expect(screen.getByText("Exit code 2")).toBeTruthy();
  });

  it("collapses consecutive file writes and keeps active calls separate", async () => {
    chat([
      call("t1", "Write src/a.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/a.ts", oldText: null, newText: "a\n" }] }),
      call("t2", "Write src/b.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/b.ts", oldText: null, newText: "b\n" }] }),
      call("t3", "Write src/c.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/c.ts", oldText: null, newText: "c\n" }] }),
      call("t4", "Edit src/d.ts", { kind: "edit" }, "in_progress"),
    ]);
    const group = await screen.findByRole("button", { name: /Wrote 3 files/ });
    expect(group.getAttribute("aria-expanded")).toBe("false");
    expect(screen.getByRole("button", { name: /Edited src\/d.ts/ })).toBeTruthy();
  });
});

describe("what the agent says on its way", () => {
  it("is quieter than the answer, and a failure it went on from is closed", async () => {
    chat([
      { type: "agent_msg", text: "Trying the build first.", harness: "claude_code" },
      call("t1", "make", { kind: "execute", exitCode: 2, rawOutput: "no rule" }, "failed"),
      call("t2", "Edit src/a.rs", { kind: "edit", content: [{ type: "diff", path: "/p/src/a.rs", oldText: "a", newText: "b" }] }),
      { type: "agent_msg", text: "Fixed it.", harness: "claude_code" },
    ]);
    const failed = await screen.findByRole("button", { name: /Ran make/ });
    expect(failed.getAttribute("aria-expanded")).toBe("false");
    expect(screen.getByText("Trying the build first.").closest(".prose-chat")!.className).toContain("text-muted");
    expect(screen.getByText("Fixed it.").closest(".prose-chat")!.className).not.toContain("text-muted");
  });

  it("is not muted when only a note about it comes after", async () => {
    chat([{ type: "agent_msg", text: "All done.", harness: "claude_code" }, call("t1", "Set up", { turnout: "setup", output: "ok" })]);
    expect((await screen.findByText("All done.")).closest(".prose-chat")!.className).not.toContain("text-muted");
  });
});

describe("one tool call", () => {
  it("is closed, and opens into a real diff with highlighting", async () => {
    const { container } = render(
      <ToolCall
        it={item("Edit src/a.ts", {
          kind: "edit",
          content: [{ type: "diff", path: "/p/src/a.ts", oldText: "const a = 1;\nkeep();", newText: "const a = 2;\nkeep();" }],
          locations: [{ path: "/p/src/a.ts", line: 7 }],
        })}
        running={false}
      />,
    );
    const line = screen.getByRole("button", { name: /Edited src\/a.ts/ });
    expect(within(line).getByText("+1")).toBeTruthy();
    expect(screen.queryByTestId("code-rows")).toBeNull();
    await userEvent.click(line);
    const rows = [...container.querySelectorAll("[data-kind]")].map((r) => [r.getAttribute("data-kind"), r.textContent]);
    expect(rows).toEqual([
      ["del", "7−const a = 1;"],
      ["add", "7+const a = 2;"],
      ["ctx", "8keep();"],
    ]);
    expect(container.querySelector(".text-\\[var\\(--syntax-keyword\\)\\]")?.textContent).toBe("const");
  });

  it("shows a new file as added lines, long ones cut short until asked", async () => {
    const text = Array.from({ length: 200 }, (_, i) => `line ${i}`).join("\n");
    const { container } = render(<ToolCall it={item("Write src/new.ts", { kind: "edit", content: [{ type: "diff", path: "/p/src/new.ts", oldText: null, newText: text }] })} running={false} />);
    await userEvent.click(screen.getByRole("button", { name: /Created src\/new.ts/ }));
    expect(container.querySelectorAll("[data-kind=add]").length).toBe(80);
    await userEvent.click(screen.getByRole("button", { name: "Show all 200 lines" }));
    expect(container.querySelectorAll("[data-kind=add]").length).toBe(200);
  });

  it("shows what a file read held, with its line numbers", async () => {
    render(<ToolCall it={item("Read src/a.rs (4 - 5)", { kind: "read", content: [{ type: "content", content: { type: "text", text: "```\n4\tfn a() {}\n5\t}\n```" } }] })} running={false} />);
    await userEvent.click(screen.getByRole("button", { name: /Read src\/a.rs/ }));
    const rows = screen.getAllByText((_, el) => el?.getAttribute("data-kind") === "ctx");
    expect(rows.map((r) => r.textContent)).toEqual(["4fn a() {}", "5}"]);
  });

  it("that ends the chat while it runs holds the open end of the track and says how long it has taken", () => {
    const { container } = render(<ToolCall it={item("sleep 100", { kind: "execute" }, "in_progress")} running ending since={Date.now() - 84_000} />);
    expect(container.querySelector(".track-end")).toBeTruthy();
    expect(screen.getByText("1m 24s")).toBeTruthy();
  });

  it("runs with ink passing along its line, closed until pressed, then with what it prints so far", async () => {
    const it0 = { ...item("cargo test", { kind: "execute" }, "in_progress"), live: { output: "running 3 tests" } };
    const { container } = render(<ToolCall it={it0} running />);
    const line = screen.getByRole("button", { name: /Running cargo test/ });
    expect(container.querySelector(".shimmer")).toBeTruthy();
    expect(container.querySelector(".animate-shunt")).toBeTruthy();
    expect(line.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("running 3 tests")).toBeNull();
    await userEvent.click(line);
    expect(screen.getByText("running 3 tests")).toBeTruthy();
  });

  it("that failed stays closed while the agent still works", () => {
    render(<ToolCall it={item("make", { kind: "execute", exitCode: 2, rawOutput: "no rule" }, "failed")} running wentOn={false} />);
    expect(screen.getByRole("button", { name: /Ran make/ }).getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("no rule")).toBeNull();
  });

  it("renders Turnout prose notes in proportional sans instead of monospace, while keeping setup output monospace", async () => {
    const { container } = render(
      <>
        <ToolCall
          it={item("The agent stopped", { turnout: "stopped", output: "The node restarted while the agent was working. Retry sends the message again." }, "failed")}
          running={false}
          wentOn={false}
        />
        <ToolCall it={item("Setup", { turnout: "setup", output: "npm ci\nadded 12 packages" }, "failed")} running={false} wentOn={false} />
      </>,
    );
    const prose = screen.getByText(/The node restarted while the agent was working/);
    expect(prose.tagName).not.toBe("PRE");
    expect(prose.className).not.toContain("font-mono");
    expect(prose.className).not.toContain("font-code");
    const setupPre = container.querySelector("pre");
    expect(setupPre?.textContent).toContain("npm ci");
    expect(setupPre?.className).toContain("font-code");
  });

  it("uses proportional text for prose tool outputs and file counts, reserving mono for code and paths", async () => {
    render(
      <>
        <ToolCall
          it={item("Web search", { kind: "other", rawOutput: "Found three relevant design notes about spacing and typography." }, "completed")}
          running={false}
        />
        <ToolCall
          it={item("Edit", {
            kind: "edit",
            content: [
              { type: "diff", path: "/p/src/a.ts", oldText: "a", newText: "b" },
              { type: "diff", path: "/p/src/b.ts", oldText: "c", newText: "d" },
            ],
          })}
          running={false}
        />
      </>,
    );
    await userEvent.click(screen.getByRole("button", { name: /Web search/ }));
    const prose = screen.getByText(/Found three relevant design notes/);
    expect(prose.tagName).not.toBe("PRE");
    expect(prose.className).not.toContain("font-mono");
    const count = screen.getByText("2 files");
    expect(count.className).not.toContain("font-mono");
  });
});

describe("code in replies", () => {
  it("is highlighted and can be copied", () => {
    const { container } = render(<Markdown text={"```rust\nfn main() { let x = \"hi\"; }\n```"} />);
    expect(container.querySelector(".text-\\[var\\(--syntax-keyword\\)\\]")?.textContent).toBe("fn");
    expect(container.querySelector(".text-\\[var\\(--syntax-string\\)\\]")?.textContent).toBe('"hi"');
    expect(screen.getByRole("button", { name: "Copy code" })).toBeTruthy();
  });
});
