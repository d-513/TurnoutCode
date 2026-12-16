import { describe, expect, it } from "vitest";
import { block } from "../test/fixtures";
import { buildFamily, descendants, familySummary, foldedInto, needsYouInFamily, nest, parentOf, rootOf, stateWords, subagentWords, summarise } from "./family";

const sub = (parent: string, o = {}) => block({ started_by: { chat: parent, detached: false }, ...o });

describe("family", () => {
  const top = block({ id: "top", title: "Top", created_at: 1 });
  const a = sub("top", { id: "a", created_at: 3, status: "running" });
  const b = sub("top", { id: "b", created_at: 2, status: "completed" });
  const deep = sub("a", { id: "deep", created_at: 4, status: "needs_approval", branch: "feat/x" });
  const detached = block({ id: "det", started_by: { chat: "top", detached: true }, created_at: 5 });
  const all = [deep, detached, a, top, b];

  it("only subagents hang under their parent; a detached chat is a chat of its own", () => {
    expect(parentOf(detached)).toBeNull();
    expect(parentOf(a)).toBe("top");
    const f = buildFamily(all);
    expect(f.children.get("top")?.map((c) => c.id)).toEqual(["b", "a"]);
    expect(f.parent.has("det")).toBe(false);
  });

  it("lists everything below a chat, parents first, with how far below", () => {
    const f = buildFamily(all);
    expect(descendants(f, "top").map((d) => [d.block.id, d.depth])).toEqual([["b", 1], ["a", 1], ["deep", 2]]);
    expect(rootOf(f, deep).id).toBe("top");
  });

  it("a subagent whose parent is not among the chats is an ordinary chat", () => {
    const f = buildFamily([sub("gone", { id: "orphan" })]);
    expect(f.parent.size).toBe(0);
  });

  it("survives data that loops", () => {
    const x = sub("y", { id: "x" });
    const y = sub("x", { id: "y" });
    const f = buildFamily([x, y]);
    // Neither is below the other: both stay chats of their own.
    expect(f.parent.size).toBe(0);
  });

  it("counts what runs and what needs the user, however deep", () => {
    const f = buildFamily(all);
    expect(familySummary(f, "top")).toEqual({ total: 3, running: 1, needsYou: 1, failed: 0 });
    expect(subagentWords(summarise([a, a, b]))).toBe("3 subagents, 2 running");
    expect(subagentWords(summarise([a, a]))).toBe("2 subagents running");
    expect(stateWords(summarise([deep, a]))).toBe("1 needs you");
    expect(subagentWords(summarise([b]))).toBe("1 subagent");
    expect(subagentWords(summarise([]))).toBe("");
  });

  it("a subagent's question is the parent's, and so is a paused family", () => {
    const f = buildFamily(all);
    expect(needsYouInFamily(f, top)).toBe(true);
    expect(needsYouInFamily(f, b)).toBe(false);
    const paused = block({ id: "p", family_paused: true });
    expect(needsYouInFamily(buildFamily([paused]), paused)).toBe(true);
  });

  it("folds subagents on the branch of their parent into the chat that carries them", () => {
    const f = buildFamily(all);
    const folded = foldedInto(f);
    expect([...folded.keys()].sort()).toEqual(["a", "b"]);
    expect(folded.get("a")?.id).toBe("top");
    // `deep` is on another branch: it keeps a place of its own.
    expect(folded.has("deep")).toBe(false);
    const chain = buildFamily([top, a, sub("a", { id: "a2" })]);
    expect(foldedInto(chain).get("a2")?.id).toBe("top");
  });

  it("nests a list: top-level chats as given, each followed by what it started", () => {
    expect(nest([detached, top, deep, b, a]).map((r) => [r.block.id, r.depth])).toEqual([["det", 0], ["top", 0], ["b", 1], ["a", 1], ["deep", 2]]);
  });
});
