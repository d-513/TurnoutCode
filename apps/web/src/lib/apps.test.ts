import { describe, expect, it } from "vitest";
import type { AppRun, BranchApps, Node } from "../bindings";
import { commandRows, defaultNode, lastLines, mainPort, mergeOutput, OUTPUT_CAP, runFailed, runnableNodes, runWords } from "./apps";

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
  ({ id, name, status: "online", isolation_tier: "host", capabilities: { runner: { os: "linux" }, executors: [] }, ...over }) as unknown as Node;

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
  const route = node("r", "route", { capabilities: { runner: null, executors: [] } } as Partial<Node>);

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
