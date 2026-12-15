import { describe, expect, it } from "vitest";
import { activate, closeTabs, isDirty, keepTab, loaded, openDoc, readText, renameTabs, settle, tabHint, writes, wrote, type Buffer, type Doc, type Tabs } from "./buffers";

const file = (path: string): Doc => ({ kind: "file", ref: "local", path });
const none: Tabs = { tabs: [], active: null };
const names = (s: Tabs) => s.tabs.map((t) => (t.doc as { path: string }).path + (t.preview ? "?" : ""));

describe("tabs", () => {
  it("replaces the preview, and keeps what was kept", () => {
    let s = openDoc(openDoc(none, file("a")), file("b"));
    expect(names(s)).toEqual(["b?"]);
    s = keepTab(s, s.active!);
    s = openDoc(openDoc(s, file("c")), file("d"));
    expect(names(s)).toEqual(["b", "d?"]);
    expect(names(openDoc(s, file("d"), true))).toEqual(["b", "d"]);
  });

  it("goes back to the tab used before", () => {
    let s = ["a", "b", "c"].reduce((t, p) => openDoc(t, file(p), true), none);
    s = activate(s, s.tabs[0].id);
    s = closeTabs(s, (t) => t.id === s.active);
    expect(s.active).toBe("file:local:c");
    expect(closeTabs(s, () => true).active).toBeNull();
  });

  it("follows a renamed folder", () => {
    const s = renameTabs(openDoc(openDoc(none, file("src/a.ts"), true), file("srcs/b.ts"), true), "src", "lib/src");
    expect(names(s)).toEqual(["lib/src/a.ts", "srcs/b.ts"]);
    expect(s.active).toBe("file:local:srcs/b.ts");
  });

  it("tells files with the same name apart", () => {
    const s = ["web/src/index.ts", "hub/src/index.ts", "x.ts"].reduce((t, p) => openDoc(t, file(p), true), none);
    expect(s.tabs.map((t) => tabHint(s.tabs, t))).toEqual(["web/src", "hub/src", ""]);
  });
});

describe("text of files", () => {
  const clean: Buffer = { base: "h1", saved: "one\n", text: "one\n", eol: "\n" };
  const typed: Buffer = { ...clean, text: "mine\n" };

  it("follows the Hub while nothing is typed", () => {
    expect(loaded(clean, { text: "two\n", hash: "h2" })).toMatchObject({ base: "h2", text: "two\n" });
    expect(loaded(clean, null)).toBeUndefined();
    expect(loaded(clean, { text: "one\n", hash: "h1" })).toBe(clean);
  });

  it("never replaces typed text", () => {
    const b = loaded(typed, { text: "two\n", hash: "h2" })!;
    expect(b).toMatchObject({ text: "mine\n", base: "h1", theirs: { text: "two\n", hash: "h2" } });
    expect(writes({ a: b })).toEqual([]);
    expect(writes({ a: settle(b, "mine") })).toEqual([{ op: "write", path: "a", text: "mine\n", base: "h2" }]);
    expect(isDirty(settle(b, "theirs"))).toBe(false);
    expect(settle(b, "theirs").text).toBe("two\n");
  });

  it("writes a deleted file again when mine is kept", () => {
    expect(writes({ a: settle(loaded(typed, null)!, "mine") })).toEqual([{ op: "write", path: "a", text: "mine\n", base: null }]);
  });

  it("sees that both wrote the same", () => {
    expect(isDirty(loaded(typed, { text: "mine\n", hash: "h2" }))).toBe(false);
  });

  it("keeps what was typed while saving", () => {
    const { a } = wrote({ a: { ...typed, text: "mine and more\n" } }, [{ path: "a", text: "mine\n" }], [{ path: "a", hash: "h2" }]);
    expect(a).toMatchObject({ base: "h2", saved: "mine\n", text: "mine and more\n" });
    expect(isDirty(a)).toBe(true);
  });

  it("keeps Windows line ends", () => {
    expect(readText("a\r\nb\r\n")).toEqual({ text: "a\nb\n", eol: "\r\n" });
    const b = { ...loaded(undefined, { text: "a\r\nb\r\n", hash: "h" })!, text: "a\nc\n" };
    expect(writes({ x: b })[0].text).toBe("a\r\nc\r\n");
  });
});
