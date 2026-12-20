import { describe, expect, it } from "vitest";
import { close, closeAll, closeOthers, closeToTheRight, EMPTY_STRIP, keep, move, nth, open, parseStrip, placeOf, prune, shift, spansBranches, step, tabKey, type Strip } from "./tabs";
import type { Route } from "./router";

const at = (r: Route) => placeOf(r, { defaultBranch: "main" });
const chat = (id: string, tab: "session" | "screen" | "browser" = "session") => at({ name: "block", blockId: id, tab });
const code = (branch?: string) => at({ name: "code", projectId: "p", branch });
const keys = (s: Strip) => s.tabs.map((t) => (t.preview ? `(${t.key})` : t.key));

/** Tabs a, b, c kept, b active. */
function abc(): Strip {
  let s = EMPTY_STRIP;
  for (const id of ["a", "b", "c"]) s = open(s, chat(id), { keep: true });
  return open(s, chat("b"));
}

describe("which place a page is", () => {
  it("names one tab per place, and the Timeline is none", () => {
    expect(chat("x")).toMatchObject({ key: "chat:x", kind: "chat", chat: "x", href: "#/blocks/x" });
    expect(chat("x", "screen")).toMatchObject({ key: "screen:x", kind: "screen", href: "#/blocks/x/screen" });
    expect(code()).toMatchObject({ key: "code:main", branch: "main" });
    expect(at({ name: "code", projectId: "p", branch: "feat/x", path: "src/a.rs" })?.href).toBe("#/projects/p/code?branch=feat%2Fx&path=src%2Fa.rs");
    expect(at({ name: "app", projectId: "p", branch: "feat/x" })?.key).toBe("app");
    expect(at({ name: "block", blockId: "x", tab: "session", attach: ["plans/a.md"] })?.href).toBe("#/blocks/x");
    expect(at({ name: "project", projectId: "p" })).toBeNull();
    expect(at({ name: "settings" })).toBeNull();
  });
});

describe("opening", () => {
  it("opens a preview, which the next place replaces where it stands", () => {
    let s = open(EMPTY_STRIP, chat("a"));
    expect(keys(s)).toEqual(["(chat:a)"]);
    s = open(s, chat("b"));
    expect(keys(s)).toEqual(["(chat:b)"]);
    s = keep(s);
    s = open(s, code());
    expect(keys(s)).toEqual(["chat:b", "(code:main)"]);
    expect(s.active).toBe("code:main");
  });

  it("puts a new tab right after the active one", () => {
    let s = abc();
    s = open(s, code(), { keep: true });
    expect(keys(s)).toEqual(["chat:a", "chat:b", "code:main", "chat:c"]);
  });

  it("goes to a tab that is open and remembers where in it you were", () => {
    let s = abc();
    s = open(s, at({ name: "block", blockId: "a", tab: "session", side: "screen" }));
    expect(s.active).toBe("chat:a");
    expect(s.tabs[0].href).toBe("#/blocks/a?side=screen");
    expect(keys(s)).toEqual(["chat:a", "chat:b", "chat:c"]);
    // A page that is no place: nothing active, nothing closed.
    s = open(s, null);
    expect(s.active).toBeNull();
    expect(s.tabs).toHaveLength(3);
  });

  it("hands the active tab over: a sent new chat, a screen put beside its chat", () => {
    let s = open(abc(), at({ name: "new-chat", projectId: "p", branch: "feat/x" }));
    expect(keys(s)).toEqual(["chat:a", "chat:b", "(new:feat/x)", "chat:c"]);
    s = open(s, chat("d"), { handOver: true });
    expect(keys(s)).toEqual(["chat:a", "chat:b", "chat:d", "chat:c"]);
    s = open(s, chat("d", "screen"), { keep: true });
    s = open(s, at({ name: "block", blockId: "d", tab: "session", side: "screen" }), { handOver: true });
    expect(keys(s)).toEqual(["chat:a", "chat:b", "chat:d", "chat:c"]);
    expect(s.active).toBe("chat:d");
    expect(s.tabs[2].href).toBe("#/blocks/d?side=screen");
  });

  it("keeps a preview once asked, and only a preview", () => {
    const s = open(abc(), code());
    expect(keys(keep(s))).toEqual(["chat:a", "chat:b", "code:main", "chat:c"]);
    const k = keep(s, "chat:a");
    expect(k).toBe(s);
  });
});

describe("closing", () => {
  it("goes to the right neighbour, else the left, else home", () => {
    let c = close(abc(), "chat:b");
    expect(keys(c.strip)).toEqual(["chat:a", "chat:c"]);
    expect(c.go).toBe("#/blocks/c");
    c = close(c.strip, "chat:c");
    expect(c.go).toBe("#/blocks/a");
    c = close(c.strip, "chat:a");
    expect(c).toMatchObject({ go: null, home: true, strip: { tabs: [], active: null } });
  });

  it("stays put when another tab closes", () => {
    const c = close(abc(), "chat:a");
    expect(c.go).toBeNull();
    expect(c.home).toBe(false);
    expect(c.strip.active).toBe("chat:b");
  });

  it("closes the others, those to the right, or all", () => {
    expect(keys(closeOthers(abc(), "chat:b").strip)).toEqual(["chat:b"]);
    const o = closeOthers(abc(), "chat:c");
    expect(o).toMatchObject({ go: "#/blocks/c", strip: { active: "chat:c" } });
    const r = closeToTheRight(abc(), "chat:a");
    expect(keys(r.strip)).toEqual(["chat:a"]);
    expect(r.go).toBe("#/blocks/a");
    expect(closeToTheRight(abc(), "chat:c").strip.tabs).toHaveLength(3);
    expect(closeAll(abc()).home).toBe(true);
  });
});

describe("order", () => {
  it("moves a tab by drag (to an index before it is taken out) and keeps it", () => {
    expect(keys(move(abc(), "chat:a", 3))).toEqual(["chat:b", "chat:c", "chat:a"]);
    expect(keys(move(abc(), "chat:c", 0))).toEqual(["chat:c", "chat:a", "chat:b"]);
    expect(keys(move(abc(), "chat:b", 1))).toEqual(["chat:a", "chat:b", "chat:c"]);
    const p = open(abc(), code());
    expect(keys(move(p, "code:main", 0))).toEqual(["code:main", "chat:a", "chat:b", "chat:c"]);
  });

  it("shifts the active tab left and right, stopping at the ends", () => {
    expect(keys(shift(abc(), -1))).toEqual(["chat:b", "chat:a", "chat:c"]);
    expect(keys(shift(abc(), 1))).toEqual(["chat:a", "chat:c", "chat:b"]);
    expect(keys(shift(shift(abc(), 1), 1))).toEqual(["chat:a", "chat:c", "chat:b"]);
  });

  it("steps round, and counts 1…8 with 9 the last", () => {
    expect(step(abc(), 1)?.key).toBe("chat:c");
    expect(step(abc(), 2)?.key).toBe("chat:a");
    expect(step(abc(), -2)?.key).toBe("chat:c");
    expect(step({ ...abc(), active: null }, -1)?.key).toBe("chat:c");
    expect(nth(abc(), 1)?.key).toBe("chat:a");
    expect(nth(abc(), 9)?.key).toBe("chat:c");
    expect(nth(abc(), 5)).toBeUndefined();
  });
});

describe("keeping", () => {
  it("drops tabs of deleted chats and branches, never the active one", () => {
    let s = open(abc(), code("feat/x"), { keep: true });
    s = open(s, chat("a"));
    const p = prune(s, { chats: new Set(["a", "c"]), branches: new Set(["main"]) });
    expect(keys(p)).toEqual(["chat:a", "chat:c"]);
    expect(prune(p, { chats: new Set(["a", "c"]), branches: new Set() })).toBe(p);
    const gone = prune(p, { chats: new Set(), branches: new Set() });
    expect(keys(gone)).toEqual(["chat:a"]);
  });

  it("reads back what it stored, and nothing broken", () => {
    const s = open(abc(), code());
    expect(parseStrip(JSON.stringify(s))).toEqual(s);
    expect(parseStrip("{")).toEqual(EMPTY_STRIP);
    expect(parseStrip(JSON.stringify({ tabs: [{ key: "x", kind: "nope", href: "#" }, s.tabs[0], s.tabs[0]], active: "gone" }))).toEqual({ tabs: [s.tabs[0]], active: null });
  });

  it("says the branch only when the tabs span more than one", () => {
    expect(spansBranches(["main", "main", undefined])).toBe(false);
    expect(spansBranches(["main", "feat/x"])).toBe(true);
  });
});

describe("keys", () => {
  const k = (key: string, mods: Partial<KeyboardEvent> = {}) => ({ key, code: key.length === 1 ? (/\d/.test(key) ? `Digit${key}` : `Key${key.toUpperCase()}`) : key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods });
  const app = { app: true, mac: false };
  const web = { app: false, mac: false };

  it("uses an editor's keys in the desktop app", () => {
    expect(tabKey(k("w", { ctrlKey: true }), app)).toEqual({ close: true });
    expect(tabKey(k("w", { metaKey: true }), { app: true, mac: true })).toEqual({ close: true });
    expect(tabKey(k("w", { ctrlKey: true }), { app: true, mac: true })).toBeNull();
    expect(tabKey(k("Tab", { ctrlKey: true }), app)).toEqual({ step: 1 });
    expect(tabKey(k("Tab", { ctrlKey: true, shiftKey: true }), app)).toEqual({ step: -1 });
    expect(tabKey(k("PageDown", { ctrlKey: true }), app)).toEqual({ step: 1 });
    expect(tabKey(k("PageUp", { ctrlKey: true, shiftKey: true }), app)).toEqual({ shift: -1 });
    expect(tabKey(k("3", { ctrlKey: true }), app)).toEqual({ nth: 3 });
    expect(tabKey(k("w"), app)).toBeNull();
  });

  it("leaves Ctrl+W to a terminal's shell; Ctrl+Shift+W closes there", () => {
    expect(tabKey(k("w", { ctrlKey: true }), { ...app, terminal: true })).toBeNull();
    expect(tabKey(k("W", { ctrlKey: true, shiftKey: true, code: "KeyW" }), { ...app, terminal: true })).toEqual({ close: true });
  });

  it("uses Alt in a browser, whose Ctrl keys are its own", () => {
    expect(tabKey(k("w", { ctrlKey: true }), web)).toBeNull();
    expect(tabKey(k("Tab", { ctrlKey: true }), web)).toBeNull();
    expect(tabKey(k("3", { ctrlKey: true }), web)).toBeNull();
    // A Mac's Option+W types "∑": the key's place is what counts.
    expect(tabKey(k("∑", { altKey: true, code: "KeyW" }), web)).toEqual({ close: true });
    expect(tabKey(k("PageDown", { altKey: true }), web)).toEqual({ step: 1 });
    expect(tabKey(k("PageUp", { altKey: true, shiftKey: true }), web)).toEqual({ shift: -1 });
  });
});
