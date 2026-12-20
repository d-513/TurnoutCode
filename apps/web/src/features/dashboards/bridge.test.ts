import { describe, expect, it, vi } from "vitest";
import { createBridge, readMessage, type Host } from "./bridge";

const msg = (o: object) => ({ turnout: 1, ...o });

describe("what a page says, read as if it meant harm", () => {
  it("takes the three messages of the contract and drops what else is in them", () => {
    expect(readMessage(msg({ type: "ready", extra: 1 }))).toEqual({ type: "ready" });
    expect(readMessage(msg({ type: "call", id: 1, fn: "list", args: [{ a: 1 }], token: "x" }))).toEqual({ type: "call", id: 1, fn: "list", args: [{ a: 1 }] });
    expect(readMessage(msg({ type: "call", id: "a", fn: "größe" }))).toEqual({ type: "call", id: "a", fn: "größe", args: [] });
    expect(readMessage(msg({ type: "open_chat", chat: "0193b2c8-aaaa-7bbb-8ccc-123456789abc" }))).toMatchObject({ type: "open_chat" });
  });

  it("is deaf to everything else", () => {
    for (const bad of [
      null,
      undefined,
      1,
      "ready",
      [],
      {},
      { type: "ready" },
      { turnout: "1", type: "ready" },
      msg({}),
      msg({ type: "init", theme: "dark" }),
      msg({ type: ["ready"] }),
      msg({ type: "call", fn: "list" }),
      msg({ type: "call", id: {}, fn: "list" }),
      msg({ type: "call", id: NaN, fn: "list" }),
      msg({ type: "call", id: "x".repeat(65), fn: "list" }),
      msg({ type: "open_chat" }),
      msg({ type: "open_chat", chat: 5 }),
      msg({ type: "open_chat", chat: "../settings" }),
      msg({ type: "open_chat", chat: "javascript:alert(1)" }),
      msg({ type: "open_chat", chat: "a".repeat(65) }),
    ])
      expect(readMessage(bad), JSON.stringify(bad)).toBeNull();
  });

  it("refuses calls that can't be made, in words the page gets", () => {
    for (const fn of ["", "a b", "a/b", "../x", "1a", "a".repeat(200), null, {}]) expect(readMessage(msg({ type: "call", id: 1, fn }))).toMatchObject({ type: "refused", id: 1 });
    const loop: unknown[] = [];
    loop.push(loop);
    for (const args of ["no list", { length: 1 }, loop, [1n], ["x".repeat(256 * 1024)]]) expect(readMessage(msg({ type: "call", id: 2, fn: "f", args }))).toMatchObject({ type: "refused", id: 2 });
    // What isn't JSON arrives as what JSON makes of it, never as an object of its own.
    expect(readMessage(msg({ type: "call", id: 3, fn: "f", args: [new Date(0), undefined, new Map([[1, 2]])] }))).toMatchObject({ args: ["1970-01-01T00:00:00.000Z", null, {}] });
  });
});

function setup(call: Host["call"] = async () => "ok") {
  const sent: Record<string, unknown>[] = [];
  const frame = { postMessage: (m: Record<string, unknown>) => void sent.push(m) } as unknown as Window;
  const host = { call: vi.fn(call), openChat: vi.fn(), offline: false };
  const bridge = createBridge({ window: () => frame, call: host.call, openChat: host.openChat, theme: () => ({ theme: "dark", vars: { "--bg": "#000" } }), offline: () => host.offline });
  const say = (o: object, source: unknown = frame) => bridge.receive({ source: source as Window, data: msg(o) });
  const settle = () => new Promise((r) => setTimeout(r));
  return { bridge, host, sent, say, settle };
}

describe("the bridge", () => {
  it("listens to the frame's own window only", async () => {
    const { host, say, sent, settle } = setup();
    for (const other of [window, null, {}, { postMessage() {} }]) {
      say({ type: "ready" }, other);
      say({ type: "call", id: 1, fn: "list" }, other);
      say({ type: "open_chat", chat: "c1" }, other);
    }
    await settle();
    expect(sent).toEqual([]);
    expect(host.call).not.toHaveBeenCalled();
    expect(host.openChat).not.toHaveBeenCalled();
  });

  it("greets a page that is ready, and tells it nothing before", () => {
    const { bridge, host, say, sent } = setup();
    bridge.changed();
    bridge.theme();
    bridge.link();
    expect(sent).toEqual([]);
    say({ type: "ready" });
    expect(sent).toEqual([{ turnout: 1, type: "init", theme: "dark", vars: { "--bg": "#000" }, offline: false }]);
    host.offline = true;
    bridge.link();
    bridge.theme();
    bridge.changed();
    expect(sent.slice(1)).toEqual([
      { turnout: 1, type: "init", theme: "dark", vars: { "--bg": "#000" }, offline: true },
      { turnout: 1, type: "theme", theme: "dark", vars: { "--bg": "#000" } },
      { turnout: 1, type: "changed" },
    ]);
  });

  it("answers calls with a value or a plain message", async () => {
    const { say, sent, settle } = setup(async (fn) => {
      if (fn === "bad") throw new Error("no such test");
      return fn === "nothing" ? undefined : { fn };
    });
    say({ type: "call", id: 1, fn: "list", args: [] });
    say({ type: "call", id: 2, fn: "bad", args: [] });
    say({ type: "call", id: 3, fn: "nothing", args: [] });
    say({ type: "call", id: 4, fn: "no good", args: [] });
    await settle();
    expect(sent).toContainEqual({ turnout: 1, type: "result", id: 1, value: { fn: "list" } });
    expect(sent).toContainEqual({ turnout: 1, type: "result", id: 2, error: "no such test" });
    expect(sent).toContainEqual({ turnout: 1, type: "result", id: 3, value: null });
    expect(sent).toContainEqual({ turnout: 1, type: "result", id: 4, error: "That is not the name of a function." });
  });

  it("makes a few calls at once, the rest wait, and a flood is refused", async () => {
    const open: (() => void)[] = [];
    const { host, say, sent, settle } = setup(() => new Promise((r) => open.push(() => r(1))));
    for (let i = 0; i < 120; i++) say({ type: "call", id: i, fn: "f", args: [] });
    expect(host.call).toHaveBeenCalledTimes(4);
    expect(sent).toHaveLength(16);
    expect(sent[0]).toMatchObject({ id: 104, error: "Too many calls at once." });
    open.shift()!();
    await settle();
    expect(host.call).toHaveBeenCalledTimes(5);
  });

  it("never gives one page the answers of the page before it", async () => {
    const open: ((v: string) => void)[] = [];
    const { bridge, host, say, sent, settle } = setup(() => new Promise((r) => open.push(r)));
    for (let i = 0; i < 6; i++) say({ type: "call", id: i, fn: "old", args: [] });
    bridge.reset();
    say({ type: "ready" });
    say({ type: "call", id: 0, fn: "new", args: [] });
    // Still at most four; what the old page had waiting is dropped.
    expect(host.call).toHaveBeenCalledTimes(4);
    open.splice(0).forEach((r) => r("old"));
    await settle();
    expect(host.call).toHaveBeenCalledTimes(5);
    expect(sent.filter((m) => m.type === "result")).toEqual([]);
    open[0]("new");
    await settle();
    expect(sent.filter((m) => m.type === "result")).toEqual([{ turnout: 1, type: "result", id: 0, value: "new" }]);
  });
});
