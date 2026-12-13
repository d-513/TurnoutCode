import { describe, expect, it } from "vitest";
import type { BranchLane } from "../bindings";
import { block, graph, lane } from "../test/fixtures";
import {
  dayLabel,
  focusZone,
  laneLevels,
  laneState,
  layoutGraph,
  MAX_CHATLESS,
  PAD_L,
  PAD_R,
  packTracks,
  railOffset,
  ROW_CARDS,
  ROW_LABEL,
  ROW_QUIET,
  SETTLED_W,
  topoBlocks,
  trackHeights,
  type GraphLayout,
} from "./graphLayout";

const DAY = 86_400_000;
const NOW = new Date(2026, 5, 17, 16, 0).getTime();
const ago = (days: number) => NOW - days * DAY;
const chat = (branch: string, days: number, o = {}) => block({ branch, created_at: ago(days), updated_at: ago(days), ...o });
const tip = (days: number) => ({ sha: "a1b2c3d", subject: "x", body: "", author: "a", committed_at: ago(days), parents: [], on_origin: true });
const of = (l: GraphLayout, branch: string) => l.lanes[l.byBranch.get(branch)!];
const lay = (lanes: BranchLane[], o = {}) => layoutGraph(graph(lanes), { defaultBranch: "main", now: NOW, ...o });

const merged = (branch: string, from: number, to: number) =>
  lane({ branch, parent_branch: "main", blocks: [chat(branch, from), chat(branch, (from + to) / 2)], merged_into: { head: branch, base: "main", commit: "c", merged_at: ago(to) } });
const history = [
  lane({ branch: "main", blocks: [chat("main", 30), chat("main", 0.1)] }),
  merged("feat/old", 28, 25),
  merged("feat/mid", 20, 18),
  lane({ branch: "feat/left", parent_branch: "main", blocks: [chat("feat/left", 12)] }),
  lane({ branch: "feat/now", parent_branch: "main", blocks: [chat("feat/now", 1)] }),
];

describe("topoBlocks", () => {
  it("sorts parents first and survives cycles", () => {
    const a = block({ created_at: 5 });
    const b = block({ created_at: 1 });
    const dep = (p: typeof a, c: typeof a) => ({ parent_block_id: p.id, child_block_id: c.id, require_approval: false });
    expect(topoBlocks([a, b], [dep(a, b)]).map((x) => x.id)).toEqual([a.id, b.id]);
    expect(topoBlocks([a, b], [dep(a, b), dep(b, a)])).toHaveLength(2);
  });
});

describe("packTracks", () => {
  it("reuses a track once its branch is over", () => {
    const t = packTracks([
      { key: "a", left: 0, right: 10 },
      { key: "b", left: 5, right: 20 },
      { key: "c", left: 10, right: 30 },
      { key: "d", left: 20, right: 40 },
    ]);
    expect(Object.fromEntries(t)).toEqual({ a: 1, b: 2, c: 1, d: 2 });
  });

  it("keeps branches where they were when others come and go", () => {
    const items = [
      { key: "a", left: 0, right: 10 },
      { key: "b", left: 5, right: Infinity },
      { key: "c", left: 12, right: Infinity },
    ];
    const before = packTracks(items);
    const after = packTracks([{ key: "early", left: -5, right: 14 }, ...items.slice(1)], before);
    expect(after.get("b")).toBe(before.get("b"));
    expect(after.get("c")).toBe(before.get("c"));
    expect(after.get("early")).toBe(3);
  });

  it("moves a branch only when its track is taken", () => {
    const previous = new Map([
      ["a", 1],
      ["b", 1],
    ]);
    expect(Object.fromEntries(packTracks([{ key: "a", left: 0, right: Infinity }, { key: "b", left: 50, right: 60 }], previous))).toEqual({ a: 1, b: 2 });
  });
});

describe("layoutGraph", () => {
  it("gives a branch a track from its fork to its merge or last activity", () => {
    const l = lay(history);
    expect(l.lanes.map((x) => [x.lane.branch, x.state])).toEqual([
      ["main", "spine"],
      ["feat/old", "merged"],
      ["feat/mid", "merged"],
      ["feat/left", "idle"],
      ["feat/now", "current"],
    ]);
    expect(of(l, "main")).toMatchObject({ track: 0, spanStart: PAD_L, spanEnd: l.nowX });
    expect(of(l, "feat/now").spanEnd).toBe(l.nowX);
    expect(of(l, "feat/old").spanEnd).toBeLessThan(of(l, "feat/mid").spanStart);
    expect(of(l, "feat/left").spanEnd).toBeLessThan(l.nowX);
    // One after the other, so they share tracks.
    expect(of(l, "feat/mid").track).toBe(of(l, "feat/old").track);
    expect(l.tracks).toBeLessThan(4);
    expect(l.width).toBe(l.nowX + PAD_R);
    expect(of(l, "feat/old").mergeTo).toBe(0);
  });

  it("keeps time in order and chats on one branch apart", () => {
    const l = lay([lane({ branch: "main", blocks: [chat("main", 3), chat("main", 2.9999), chat("main", 1)] }), lane({ branch: "b", parent_branch: "main", blocks: [chat("b", 2)] })]);
    const x = (t: number) => l.scale.at(t);
    expect(x(ago(3))).toBeLessThan(x(ago(2)));
    expect(x(ago(2))).toBeLessThan(x(ago(1)));
    expect(x(NOW)).toBe(l.nowX);
    expect(l.scale.timeAt(x(ago(2.5)))).toBeCloseTo(ago(2.5), -2);
    const main = l.nodes.filter((n) => n.lane === 0);
    expect(main[1].x).toBeGreaterThan(main[0].x + main[0].w);
  });

  it("stays still on the left when new work arrives", () => {
    const before = lay(history);
    const previous = new Map(before.lanes.map((l) => [l.lane.branch, l.track]));
    const after = lay([...history, lane({ branch: "feat/new", parent_branch: "main", created_at: NOW, last_activity_at: NOW })], { previous });
    for (const l of before.lanes) {
      expect(of(after, l.lane.branch).track).toBe(l.track);
      expect(of(after, l.lane.branch).spanStart).toBeCloseTo(l.spanStart);
    }
    expect(of(after, "feat/new")).toMatchObject({ state: "current" });
    expect(of(after, "feat/new").track).not.toBe(of(after, "feat/now").track);
    expect(after.nowX - of(after, "feat/new").spanStart).toBeGreaterThan(100);
  });

  it("forks from the parent while it exists, otherwise from what it was merged into", () => {
    const l = lay([
      lane({ branch: "main", blocks: [chat("main", 30)] }),
      merged("feat/base", 20, 15),
      lane({ branch: "feat/child", parent_branch: "feat/base", blocks: [chat("feat/child", 17)] }),
      lane({ branch: "feat/late", parent_branch: "feat/base", blocks: [chat("feat/late", 2)] }),
    ]);
    expect(of(l, "feat/child").parent).toBe(l.byBranch.get("feat/base"));
    expect(of(l, "feat/late").parent).toBe(0);
    const loop = lay([lane({ branch: "a", parent_branch: "b", blocks: [chat("a", 1)] }), lane({ branch: "b", parent_branch: "a", blocks: [chat("b", 1)] })]);
    expect(loop.lanes).toHaveLength(3);
  });

  it("forks from a quiet parent that had stopped long before", () => {
    const l = lay([
      lane({ branch: "main", blocks: [chat("main", 30)] }),
      lane({ branch: "feat/base", parent_branch: "main", blocks: [chat("feat/base", 12)] }),
      lane({ branch: "feat/on-top", parent_branch: "feat/base", blocks: [chat("feat/on-top", 1)] }),
    ]);
    expect(of(l, "feat/on-top").parent).toBe(of(l, "feat/base").index);
    expect(of(l, "feat/on-top").track).not.toBe(of(l, "feat/base").track);
  });

  it("separates uncommitted work from what is done", () => {
    const dirty = { files: 2, node_name: "pc", node_online: true, synced_at: ago(0.01) };
    const l = lay([lane({ branch: "main" }), lane({ branch: "d", parent_branch: "main", blocks: [chat("d", 1)], tip: tip(1), dirty })]);
    const d = of(l, "d");
    const n = l.nodes[0];
    expect(d.workEnd).toBeGreaterThanOrEqual(n.x + n.w);
    expect(d.spanEnd - d.workEnd).toBeGreaterThanOrEqual(36);
  });

  it("decides what still counts as current", () => {
    const s = (o: Partial<BranchLane>, settled = new Set<string>()) => laneState(lane({ branch: "x", ...o }), { defaultBranch: "main", now: NOW, settled });
    const old = chat("x", 10);
    expect(s({ blocks: [chat("x", 1)] })).toBe("current");
    expect(s({ blocks: [old] })).toBe("idle");
    expect(s({ blocks: [{ ...old, status: "needs_approval" }] })).toBe("current");
    expect(s({ blocks: [old], dirty: { files: 1, node_name: "pc", node_online: true, synced_at: ago(9) } })).toBe("current");
    expect(s({ created_at: ago(0) })).toBe("current");
    expect(s({ tip: tip(0.5) })).toBe("idle"); // somebody else's
    const c = chat("x", 1);
    expect(s({ blocks: [c] }, new Set([c.id]))).toBe("idle");
  });

  it("collapses or hides settled chats, and synthesises a missing default branch", () => {
    const c = chat("main", 2);
    expect(lay([lane({ blocks: [c] })], { settled: new Set([c.id]) }).nodes[0]).toMatchObject({ settled: true, w: SETTLED_W });
    expect(lay([lane({ blocks: [c] })], { settled: new Set([c.id]), hideSettled: true }).nodes).toHaveLength(0);
    expect(lay([]).lanes).toHaveLength(1);
  });

  it("handles 500 branches: a few lanes, the rest marks, quickly", () => {
    const lanes = [
      lane({ branch: "main", blocks: [chat("main", 60)] }),
      ...Array.from({ length: 40 }, (_, i) => merged(`done/${i}`, 58 - i, 57 - i)),
      ...Array.from({ length: 460 }, (_, i) => lane({ branch: `origin/${i}`, on_origin: true, on_hub: false, tip: tip(i * 0.8 + 0.1), last_activity_at: ago(i * 0.8 + 0.1) })),
    ];
    const t = performance.now();
    const l = lay(lanes);
    expect(performance.now() - t).toBeLessThan(150);
    expect(l.lanes).toHaveLength(41 + MAX_CHATLESS);
    expect(l.tracks).toBeLessThan(12);
    expect(l.marks.reduce((n, m) => n + m.lanes.length, 0)).toBe(460 - MAX_CHATLESS);
    expect(l.marks.length).toBeLessThan(80);
    for (let i = 1; i < l.marks.length; i++) expect(l.marks[i].x - l.marks[i - 1].x).toBeGreaterThanOrEqual(26);
    // Picking one gives it a lane.
    expect(of(lay(lanes, { pinned: new Set(["origin/300"]) }), "origin/300").state).toBe("idle");
    // No two branches overlap on a track.
    for (const a of l.lanes.slice(1)) for (const b of l.lanes.slice(1)) if (a !== b && a.track === b.track) expect(a.right <= b.left || b.right <= a.left).toBe(true);
  });
});

describe("what is readable", () => {
  const l = lay(history);
  const width = 700;
  const atNow = { left: l.width - width, width };
  const names = (v: { left: number; width: number }, level: string, emphasised?: Set<string>) =>
    laneLevels(l, v, emphasised)
      .map((x, i) => (x === level ? l.lanes[i].lane.branch : ""))
      .filter(Boolean);

  it("at Now only current work is spelled out", () => {
    const [from, to] = focusZone(l, atNow);
    expect(from).toBeCloseTo(l.nowX);
    expect(to).toBeCloseTo(l.nowX);
    expect(names(atNow, "full")).toEqual(["main", "feat/now"]);
  });

  it("scrolling back opens branches as their time comes into view", () => {
    const back = { left: of(l, "feat/mid").spanStart - 200, width };
    expect(names(back, "full")).toContain("feat/mid");
    expect(names(back, "full")).not.toContain("feat/now");
    expect(names(atNow, "full", new Set(["feat/old"]))).toContain("feat/old");
  });

  it("tracks with nothing in view take no room", () => {
    const busy = lay([lane({ branch: "main", blocks: [chat("main", 60)] }), merged("a", 50, 40), merged("b", 49, 41), lane({ branch: "c", parent_branch: "main", blocks: [chat("c", 0.5)] })]);
    const v = { left: busy.width - 420, width: 420 };
    const h = trackHeights(busy, laneLevels(busy, v), v);
    expect(of(busy, "c").track).toBe(1);
    expect(h).toEqual([ROW_LABEL, ROW_CARDS, 0]);
    const all = { left: 0, width: 0 };
    expect(trackHeights(busy, laneLevels(busy, all), all)).toEqual([ROW_CARDS, ROW_CARDS, ROW_CARDS]);
  });

  it("the rail never jumps while a row changes height", () => {
    for (let h = 1, prev = railOffset(0); h <= ROW_CARDS; h++) {
      const y = railOffset(h);
      expect(y - prev).toBeGreaterThan(0);
      expect(y - prev).toBeLessThan(1.01);
      prev = y;
    }
    expect(railOffset(ROW_QUIET)).toBe(21);
  });
});

describe("ruler", () => {
  it("names days and ranges", () => {
    const d = (m: number, day: number, y = 2026) => new Date(y, m, day, 12).getTime();
    expect(dayLabel(NOW, NOW, NOW)).toBe("Today");
    expect(dayLabel(ago(1), ago(1), NOW)).toBe("Yesterday");
    expect(dayLabel(d(5, 10), d(5, 10), NOW)).toBe("Wed 10 Jun");
    expect(dayLabel(d(5, 3), d(5, 7), NOW)).toBe("3 – 7 Jun");
    expect(dayLabel(d(4, 28), d(5, 3), NOW)).toBe("28 May – 3 Jun");
    expect(dayLabel(d(9, 1, 2025), d(10, 30, 2025), NOW)).toBe("Oct – Nov 2025");
  });

  it("covers the whole canvas without gaps, ending with today", () => {
    const l = lay(history);
    expect(l.ticks[0].x).toBe(0);
    expect(l.ticks.at(-1)).toMatchObject({ label: "Today", end: l.width });
    for (let i = 1; i < l.ticks.length; i++) expect(l.ticks[i].x).toBe(l.ticks[i - 1].end);
  });
});
