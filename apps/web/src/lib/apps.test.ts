import { describe, expect, it } from "vitest";
import type { AppRun, BranchApps, Node } from "../bindings";
import {
  appGuiResolution,
  appScreenFacts,
  appScreenWindow,
  branchSummary,
  commandRows,
  defaultNode,
  errorLine,
  lastLines,
  mainPort,
  mergeOutput,
  OUTPUT_CAP,
  runFailed,
  runMark,
  runnableNodes,
  runWhen,
  runWords,
} from "./apps";

const run = (over: Partial<AppRun> = {}): AppRun => ({
  id: "r1",
  project_id: "p",
  branch: "main",
  node_id: "n1",
  command: "dev",
  kind: "service",
  line: "x",
  state: "running",
  started_at: 1,
  output_len: 0,
  ...over,
});

const node = (id: string, name: string, over: Partial<Node> = {}): Node =>
  ({ id, name, status: "online", isolation_tier: "host", capabilities: { runner: { os: "linux" }, built_in: [] }, ...over }) as unknown as Node;

describe("mergeOutput", () => {
  it("appends, skips what it has, and refuses a gap", () => {
    let o = { start: 0, text: "ab" };
    o = mergeOutput(o, 2, "cd")!;
    expect(o).toEqual({ start: 0, text: "abcd" });
    expect(mergeOutput(o, 1, "bc")).toBe(o);
    expect(mergeOutput(o, 3, "def")).toEqual({ start: 0, text: "abcdef" });
    expect(mergeOutput(o, 5, "x")).toBeNull();
  });

  it("cuts the start at a line when it is past the cap", () => {
    const line = "x".repeat(99) + "\n";
    let o = { start: 0, text: "" };
    const n = 1400;
    for (let i = 0; i < n; i++) o = mergeOutput(o, o.start + o.text.length, line)!;
    expect(o.text.length).toBeLessThanOrEqual(OUTPUT_CAP);
    expect(o.text.length % 100).toBe(0);
    expect(o.start).toBeGreaterThan(0);
    expect(o.start + o.text.length).toBe(n * 100);
  });

  it("counts UTF-16 units like the Hub", () => {
    const o = mergeOutput({ start: 0, text: "" }, 0, "a😀")!;
    expect(o.text.length).toBe(3);
    expect(mergeOutput(o, 3, "b")!.text).toBe("a😀b");
  });
});

it("lastLines", () => {
  expect(lastLines("a\nb\nc\n", 2)).toBe("b\nc");
  expect(lastLines("a\nb", 5)).toBe("a\nb");
});

it("says a run in words", () => {
  expect(runWords(run())).toBe("Running");
  expect(runWords(run({ state: "exited", exit_code: 0, kind: "task" }))).toBe("Done");
  expect(runWords(run({ state: "exited", exit_code: 3 }))).toBe("Failed, exit 3");
  expect(runFailed(run({ state: "exited", exit_code: 3 }))).toBe(true);
  expect(runFailed(run({ state: "stopped" }))).toBe(false);
  expect(runFailed(run({ state: "failed" }))).toBe(true);
});

it("shows a command's run, and one of a command that is gone", () => {
  const b = {
    commands: [{ name: "dev", run: "x" }, { name: "test", run: "y" }],
    runs: [run({ command: "dev" }), run({ id: "r2", command: "old" })],
  } as unknown as Pick<BranchApps, "commands" | "runs">;
  expect(commandRows(b).map((r) => [r.name, r.run?.id ?? null, !!r.command])).toEqual([
    ["dev", "r1", true],
    ["test", null, true],
    ["old", "r2", false],
  ]);
});

it("opens the command's own port first, else the lowest web one", () => {
  const open = (port: number, web: boolean) => ({ port, web, addr: "", pid: 1, process: "x", left_running: false });
  const r = { ports: { start: 20000, end: 20009, open: [open(20000, false), open(20001, true), open(20002, true)] } };
  expect(mainPort(r)?.port).toBe(20001);
  expect(mainPort(r, { port: 20002 })?.port).toBe(20002);
  expect(mainPort({ ports: { start: 1, end: 2, open: [open(20000, false)] } })?.port).toBe(20000);
  expect(mainPort({ ports: null })).toBeNull();
});

describe("which node", () => {
  const a = node("a", "alpha");
  const b = node("b", "beta");
  const sand = node("s", "sand", { isolation_tier: "sandboxed" });
  const off = node("o", "off", { status: "offline" });
  const route = node("r", "route", { capabilities: { runner: null, built_in: [] } } as Partial<Node>);

  it("lists computers that are up and run chats", () => {
    expect(runnableNodes([b, off, route, a]).map((n) => n.name)).toEqual(["alpha", "beta"]);
    const drain = node("d", "drain", { status: "draining" });
    expect(runnableNodes([drain, a]).map((n) => n.name)).toEqual(["alpha"]);
    expect(runnableNodes([drain, a], "d").map((n) => n.name)).toEqual(["alpha", "drain"]);
  });

  it("goes where the branch is, then where it went, then where the command says", () => {
    const nodes = [a, b, sand];
    expect(defaultNode({ node_id: "b", preferred_node_id: "a" }, nodes)?.node.id).toBe("b");
    expect(defaultNode({ node_id: null, preferred_node_id: "b" }, nodes)?.node.id).toBe("b");
    expect(defaultNode({ node_id: null, preferred_node_id: "o" }, [a, b, off], { node: "BETA" })?.node.id).toBe("b");
    expect(defaultNode({ node_id: null, preferred_node_id: null }, [sand, b, a])?.node.id).toBe("a");
    expect(defaultNode({ node_id: null, preferred_node_id: null }, [sand, off])).toBeNull();
  });
});

describe("how a command's state reads", () => {
  it("marks busy, failed, a passed task, and everything else quietly", () => {
    expect(runMark(null)).toBe("quiet");
    expect(runMark(run({ state: "starting" }))).toBe("busy");
    expect(runMark(run({ state: "running" }))).toBe("busy");
    expect(runMark(run({ state: "exited", exit_code: 1 }))).toBe("failed");
    expect(runMark(run({ state: "failed" }))).toBe("failed");
    expect(runMark(run({ state: "exited", exit_code: 0, kind: "task" }))).toBe("passed");
    expect(runMark(run({ state: "exited", exit_code: 0, kind: "service" }))).toBe("quiet");
    expect(runMark(run({ state: "stopped" }))).toBe("quiet");
  });

  it("says how long it has been up, or when it ended", () => {
    expect(runWhen(run({ state: "running", started_at: 0 }), 3_725_000)).toBe("for 1h 2m");
    expect(runWhen(run({ state: "starting", started_at: 0 }), 4_000)).toBe("for 4s");
    expect(runWhen(run({ state: "exited", started_at: 0, ended_at: 60_000 }), 600_000)).toBe("9m ago");
  });

  it("sums up a branch only when something runs or failed", () => {
    expect(branchSummary({ runs: [] })).toBeNull();
    expect(branchSummary({ runs: [run({ state: "stopped" })] })).toBeNull();
    expect(branchSummary({ runs: [run(), run({ state: "starting" }), run({ state: "exited", exit_code: 2 })] })).toEqual({ running: 2, failed: 1 });
  });

  it("finds lines that report a failure, not ones that report none", () => {
    expect(errorLine("error: Cannot find module './missing'")).toBe(true);
    expect(errorLine("thread 'main' panicked at src/main.rs:3")).toBe(true);
    expect(errorLine("Tests: 3 failed, 12 passed")).toBe(true);
    expect(errorLine("Found 0 errors.")).toBe(false);
    expect(errorLine("no failures")).toBe(false);
    expect(errorLine("12:04:11 [vite] hmr update /src/App.tsx")).toBe(false);
    expect(errorLine("src/errorsPage.tsx")).toBe(false);
  });
});

describe("GUI app screen helpers", () => {
  it("formats facts, active window, and resolution", () => {
    const empty = { width: 1280, height: 800, scale: 1, windows: [], taken_over: false };
    expect(appScreenFacts(empty)).toBe("1280×800, 0 windows");
    expect(appScreenWindow(empty)).toBeNull();

    const active = {
      width: 1600,
      height: 900,
      scale: 2,
      windows: [
        { id: 1, app: "term", title: "Shell", focused: false },
        { id: 2, app: "demo", title: "Demo App", focused: true },
      ],
      taken_over: true,
    };
    expect(appScreenFacts(active)).toBe("1600×900 at 2×, 2 windows, interactive");
    expect(appScreenWindow(active)).toBe("Demo App");

    expect(appGuiResolution({ gui: false }, null)).toBeNull();
    expect(appGuiResolution({ gui: true, width: null, height: null }, null)).toBe("1280×800");
    expect(appGuiResolution({ gui: true, width: 1024, height: 640 }, null)).toBe("1024×640");
    expect(appGuiResolution({ gui: true, width: 1024, height: 640 }, { gui: true, desktop: active })).toBe("1600×900");
  });
});
