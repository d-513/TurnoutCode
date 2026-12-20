import { describe, expect, it } from "vitest";
import type { BranchLane } from "../../bindings";
import { block, graph, lane } from "../../test/fixtures";
import {
  buildModel,
  dayLabel,
  dayTicks,
  fitZoom,
  hitTest,
  isArchived,
  isDeleted,
  laneState,
  layout,
  MAX_CHATLESS,
  neighbour,
  pickable,
  NOW_COLUMN,
  packTracks,
  placeAt,
  placeIn,
  SETTLED_W,
  STRIP_ROWS,
  stripLines,
  timeTicks,
  topoBlocks,
  trackKey,
  unarchived,
  xOf,
  ZOOM_MAX,
  ZOOM_START,
  type LayoutOptions,
  type ModelOptions,
  type TimelineLayout,
} from ".";

const DAY = 86_400_000;
const NOW = new Date(2026, 5, 17, 16, 0).getTime();
const ago = (days: number) => NOW - days * DAY;
const chat = (branch: string, days: number, o = {}) => block({ branch, created_at: ago(days), updated_at: ago(days), ...o });
const tip = (days: number) => ({ sha: "a1b2c3d", subject: "x", body: "", author: "a", committed_at: ago(days), parents: [], on_origin: true });
const of = (l: TimelineLayout, branch: string) => l.lanes[l.model.byBranch.get(branch)!];
const model = (lanes: BranchLane[], o: ModelOptions = {}) => buildModel(graph(lanes), { defaultBranch: "main", now: NOW, ...o });
const lay = (lanes: BranchLane[], o: ModelOptions & LayoutOptions = {}) => layout(model(lanes, o), o);
const MIN = 60_000;
/** A chat from `from` to `to` minutes ago; without `to` it is still running. */
const span = (branch: string, from: number, to?: number, o = {}) =>
  block({ branch, title: `${from}`, created_at: NOW - from * MIN, updated_at: NOW - (to ?? 0) * MIN, status: to === undefined ? "running" : "completed", ...o });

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

describe("branches and time", () => {
  it("gives a branch a line from its fork to its last activity or Now; a merge is a curve off it, not an end", () => {
    const l = lay(history);
    expect(l.lanes.map((x) => [x.lane.branch, x.state])).toEqual([
      ["main", "spine"],
      ["feat/old", "idle"],
      ["feat/mid", "idle"],
      ["feat/left", "idle"],
      ["feat/now", "current"],
    ]);
    expect(of(l, "main")).toMatchObject({ track: 0, spanEnd: l.nowX });
    expect(of(l, "feat/now").spanEnd).toBe(l.nowX);
    expect(of(l, "feat/old").spanEnd).toBeLessThan(of(l, "feat/mid").spanStart);
    expect(of(l, "feat/left").spanEnd).toBeLessThan(l.nowX);
    expect(of(l, "feat/mid").track).toBe(of(l, "feat/old").track);
    expect(l.merges.filter((g) => g.from === of(l, "feat/old").index).map((g) => g.to)).toEqual([0]);
    expect(l.width).toBe(l.nowX + NOW_COLUMN);
  });

  it("a merged branch goes on: it keeps its line, its chats and its place, and a second merge is a second curve", () => {
    const at = (min: number) => ({ head: "feat/x", base: "main", commit: `m${min}`, merged_at: NOW - min * MIN });
    const feat = (o: Partial<BranchLane>) => lane({ branch: "feat/x", parent_branch: "main", blocks: [chat("feat/x", 3), span("feat/x", 20, 0.5)], ...o });
    const base = lane({ branch: "main", blocks: [chat("main", 4)] });
    // Merged once, then worked on and running: the line reaches Now, the curve is where the merge was.
    const l = lay([base, feat({ merged_into: at(30), merges: [at(30)], blocks: [chat("feat/x", 3), span("feat/x", 25), span("feat/x", 5)] })]);
    const x = of(l, "feat/x");
    expect(x.state).toBe("current");
    expect(x.spanEnd).toBe(l.nowX);
    expect(l.merges).toHaveLength(1);
    expect(l.merges[0]).toMatchObject({ from: x.index, to: 0 });
    expect(l.merges[0].x).toBeGreaterThanOrEqual(x.spanStart);
    expect(l.merges[0].x).toBeLessThan(x.spanEnd);
    expect(l.chats.filter((c) => c.lane === x.index)).toHaveLength(3);
    // Merged again later (new commits in between): two curves, left to right, the line runs through both.
    const twice = lay([base, feat({ merged_into: at(5), merges: [at(30), at(5)], blocks: [chat("feat/x", 3), span("feat/x", 25), span("feat/x", 0.1)] })]);
    const [a, b] = twice.merges;
    expect(twice.merges).toHaveLength(2);
    expect(a.x).toBeLessThan(b.x);
    expect(b.x).toBeLessThan(of(twice, "feat/x").spanEnd);
    // A merge only seen as `merged_into` (no record) is a curve too, and not twice.
    expect(lay([base, feat({ merged_into: at(30) })]).merges).toHaveLength(1);
  });

  it("an archived branch has no line unless it is asked for", () => {
    const old = lane({ branch: "feat/old", parent_branch: "main", blocks: [chat("feat/old", 1)], archived_at: ago(0.5) });
    const base = lane({ branch: "main", blocks: [chat("main", 2)] });
    expect(model([base, old]).byBranch.has("feat/old")).toBe(false);
    expect(model([base, old], { pinned: new Set(["feat/old"]) }).byBranch.has("feat/old")).toBe(true);
    expect(isArchived(old)).toBe(true);
    expect(isArchived(lane({ branch: "x" }))).toBe(false);
  });

  it("pickers and lists leave archived branches out, except where the page is", () => {
    const lanes = [lane({ branch: "main" }), lane({ branch: "feat/a" }), lane({ branch: "feat/old", archived_at: 5 }), lane({ branch: "feat/older", archived_at: 6 })];
    const names = ["main", "feat/a", "feat/old", "feat/older", "only-origin"];
    expect(pickable(names, lanes)).toEqual(["main", "feat/a", "only-origin"]);
    // The branch the page is on (a link may point at an archived one) and what is chosen stay selectable.
    expect(pickable(names, lanes, ["feat/old", null])).toEqual(["main", "feat/a", "feat/old", "only-origin"]);
    // Before the graph is known nothing is hidden.
    expect(pickable(names, undefined)).toEqual(names);
    expect(unarchived(lanes).map((l) => l.branch)).toEqual(["main", "feat/a"]);
  });

  it("keeps time in order and chats on one branch apart", () => {
    const l = lay([lane({ branch: "main", blocks: [chat("main", 3), chat("main", 2.9999), chat("main", 1)] }), lane({ branch: "b", parent_branch: "main", blocks: [chat("b", 2)] })]);
    const x = (t: number) => l.scale.at(t);
    expect(x(ago(3))).toBeLessThan(x(ago(2)));
    expect(x(ago(2))).toBeLessThan(x(ago(1)));
    expect(x(NOW)).toBe(l.nowX);
    expect(l.scale.timeAt(x(ago(2.5)))).toBeCloseTo(ago(2.5), -2);
    const main = l.chats.filter((c) => c.lane === 0);
    expect(main[1].x).toBeGreaterThan(main[0].x + main[0].w);
  });

  it("stays still when new work arrives", () => {
    const before = lay(history);
    const previous = new Map(before.lanes.map((l) => [trackKey(l), l.track]));
    // A new chat on a branch, and a new branch off the bottom one: it fits right below without moving anything.
    const more = history.map((l) => (l.branch === "feat/left" ? { ...l, blocks: [...l.blocks, chat("feat/left", 0.5)] } : l));
    const after = lay([...more, lane({ branch: "feat/new", parent_branch: "feat/left", created_at: NOW, last_activity_at: NOW })], { previous });
    for (const l of before.lanes) {
      expect(of(after, l.lane.branch).track).toBe(l.track);
      expect(of(after, l.lane.branch).top).toBeCloseTo(l.top);
      expect(of(after, l.lane.branch).spanStart).toBeCloseTo(l.spanStart);
    }
    expect(of(after, "feat/new")).toMatchObject({ state: "current", track: of(after, "feat/left").track + 1 });
    expect(after.nowX - of(after, "feat/new").spanStart).toBeGreaterThan(100);
  });

  it("moves rows for a new branch that belongs nearest its parent rather than let it cross them", () => {
    const before = lay(history);
    const previous = new Map(before.lanes.map((l) => [trackKey(l), l.track]));
    const after = lay([...history, lane({ branch: "feat/new", parent_branch: "main", created_at: NOW, last_activity_at: NOW })], { previous });
    expect(of(after, "feat/new").track).toBe(1);
    for (const l of after.lanes) expect(l.forkCrosses).toBe(0);
    // Only rows move: every branch stays where it is in time.
    for (const l of before.lanes) expect(of(after, l.lane.branch).spanStart).toBeCloseTo(l.spanStart);
    // And once moved, they stay.
    const again = lay([...history, lane({ branch: "feat/new", parent_branch: "main", created_at: NOW, last_activity_at: NOW })], {
      previous: new Map(after.lanes.map((l) => [trackKey(l), l.track])),
    });
    for (const l of after.lanes) expect(of(again, l.lane.branch).track).toBe(l.track);
  });

  it("forks from the parent, merged or not: its line is drawn at least until the last branch left it", () => {
    const l = lay([
      lane({ branch: "main", blocks: [chat("main", 30)] }),
      merged("feat/base", 20, 15),
      lane({ branch: "feat/child", parent_branch: "feat/base", blocks: [chat("feat/child", 17)] }),
      lane({ branch: "feat/late", parent_branch: "feat/base", blocks: [chat("feat/late", 2)] }),
    ]);
    expect(of(l, "feat/child").parent).toBe(of(l, "feat/base").index);
    expect(of(l, "feat/late").parent).toBe(of(l, "feat/base").index);
    expect(of(l, "feat/base").to).toBeGreaterThanOrEqual(of(l, "feat/late").from);
    const loop = lay([lane({ branch: "a", parent_branch: "b", blocks: [chat("a", 1)] }), lane({ branch: "b", parent_branch: "a", blocks: [chat("b", 1)] })]);
    expect(loop.lanes).toHaveLength(3);
  });

  it("shows a chat that moved: on its new branch from the move, the old branch drawn until then", () => {
    const moved = chat("feat/other", 5, { updated_at: ago(1) });
    const lanes = [
      lane({ branch: "main", blocks: [] }),
      lane({ branch: "feat/left", parent_branch: "main", blocks: [], created_at: ago(30) }),
      lane({ branch: "feat/other", parent_branch: "feat/left", blocks: [moved], created_at: ago(3) }),
    ];
    const g = { ...graph(lanes), moves: [{ block_id: moved.id, from_branch: "feat/left", to_branch: "feat/other", at: ago(3) }] };
    const m = buildModel(g, { defaultBranch: "main", now: NOW });
    const c = m.chats.find((x) => x.block.id === moved.id)!;
    const left = m.byBranch.get("feat/left")!;
    expect(left).toBeDefined();
    expect(c.from).toBe(ago(3));
    expect(c.came).toEqual({ branch: "feat/left", at: ago(3) });
    expect(m.lanes[m.byBranch.get("feat/other")!].from).toBe(ago(3));
    expect(m.lanes[left].from).toBeLessThanOrEqual(ago(5));
    expect(m.lanes[left].to).toBeGreaterThanOrEqual(ago(3));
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
    // Deleted an hour ago, its chats were kept.
    expect(s({ blocks: [c], on_hub: false, on_origin: false })).toBe("idle");
  });

  it("tells a deleted branch from one whose first chat hasn't started", () => {
    const gone = { branch: "x", on_hub: false, on_origin: false };
    expect(isDeleted(lane({ ...gone, blocks: [chat("x", 1)] }))).toBe(true);
    expect(isDeleted(lane({ ...gone, blocks: [chat("x", 0, { status: "queued_for_lease" })] }))).toBe(false);
    expect(isDeleted(lane({ ...gone, on_origin: true, blocks: [chat("x", 1)] }))).toBe(false);
  });

  it("collapses or hides settled chats, and synthesises a missing default branch", () => {
    const c = chat("main", 2);
    expect(lay([lane({ blocks: [c] })], { settled: new Set([c.id]) }).chats[0]).toMatchObject({ settled: true, w: SETTLED_W });
    expect(lay([lane({ blocks: [c] })], { settled: new Set([c.id]), hideSettled: true }).chats).toHaveLength(0);
    expect(lay([]).lanes).toHaveLength(1);
  });
});

describe("chats side by side", () => {
  const many = (n: number, end?: number) => lay([lane({ branch: "main", blocks: Array.from({ length: n }, (_, i) => span("main", 120 - i * 5, end)) })]);

  it.each([2, 4, 8])("%i at once get a row each and join again", (n) => {
    const l = many(n);
    expect(l.chats.map((c) => c.row)).toEqual(Array.from({ length: n }, (_, i) => i));
    const main = of(l, "main");
    expect(main.tracks).toHaveLength(n - 1);
    expect(main.tracks.every((t) => t.open)).toBe(true);
    for (let i = 1; i < n; i++) {
      expect(l.chats[i].y - l.chats[i - 1].y).toBeGreaterThanOrEqual(l.chatH);
      // Leaves the rail, or the row above it while that is in use.
      expect(main.tracks[i - 1].fromY).toBe(l.chats[i - 1].y);
    }
    for (const c of l.chats) expect(c.x + c.w).toBe(l.nowX);
    const done = many(n, 30);
    for (const t of done.lanes[0].tracks) expect(t).toMatchObject({ open: false, toY: done.lanes[0].railY });
    for (const t of done.lanes[0].tracks) expect(t.to).toBeLessThanOrEqual(done.nowX);
  });

  it("uses a row again once it is free, and the rail when nothing overlaps", () => {
    const l = lay([lane({ branch: "main", blocks: [span("main", 300, 200), span("main", 280, 260), span("main", 240, 210), span("main", 100, 50)] })]);
    expect(l.chats.map((c) => c.row)).toEqual([0, 1, 1, 0]);
    expect(of(l, "main").rows).toBe(2);
  });
});

/** Everything that went wrong at one point of the history before: parallel work, merges, long names, dirty branches. */
const busy = [
  lane({ branch: "main", blocks: [chat("main", 60), chat("main", 12), span("main", 400, 380)] }),
  ...Array.from({ length: 12 }, (_, i) => merged(`feat/done-${i}`, 58 - i * 4, 53 - i * 4)),
  lane({ branch: "feat/i18n", parent_branch: "main", blocks: [span("feat/i18n", 900, 700), ...Array.from({ length: 8 }, (_, i) => span("feat/i18n", 170 - i * 9, i % 3 ? undefined : 20))] }),
  lane({ branch: "feat/a-very-long-name-that-goes-on-and-on", parent_branch: "feat/i18n", blocks: [span("x", 800, 600), span("x", 12)] }),
  lane({
    branch: "feat/dirty",
    parent_branch: "main",
    blocks: [chat("feat/dirty", 2)],
    tip: tip(2),
    dirty: { files: 3, node_name: "pc", node_online: true, synced_at: ago(1), unfinished: { kind: "merge", theirs: "main", conflicts: ["a"] } },
  }),
  ...Array.from({ length: 20 }, (_, i) => lane({ branch: `origin/${i}`, on_origin: true, on_hub: false, tip: tip(i * 2 + 8), last_activity_at: ago(i * 2 + 8) })),
];

describe("zoom", () => {
  const m = model(busy);
  const zooms = Array.from({ length: 40 }, (_, i) => fitZoom(m, 1200) * (ZOOM_MAX / fitZoom(m, 1200)) ** (i / 39));

  it("goes from the whole project on one screen to minutes", () => {
    const all = layout(m, { zoom: fitZoom(m, 1200), minWidth: 1200 });
    expect(all.width).toBeLessThanOrEqual(1201);
    expect(all.width).toBeGreaterThan(1190);
    const close = layout(m, { zoom: ZOOM_MAX });
    expect(close.scale.at(NOW) - close.scale.at(NOW - MIN)).toBeGreaterThan(60);
  });

  it("keeps the moment under the pointer exactly where it is", () => {
    const start = layout(m, { minWidth: 1200 });
    for (let x = 60; x < start.nowX; x += 137) {
      const place = placeAt(start.scale, x);
      expect(xOf(start.scale, place)).toBeCloseTo(x, 6);
      for (const zoom of zooms) {
        const there = layout(m, { zoom, minWidth: 1200 });
        const at = xOf(there.scale, place);
        expect(placeAt(there.scale, at).index + placeAt(there.scale, at).along).toBeCloseTo(place.index + place.along, 4);
        if (start.scale.timeAt(x) > start.scale.points[0][0] && place.along > 0) expect(there.scale.timeAt(at)).toBeCloseTo(start.scale.timeAt(x), -3);
      }
    }
  });

  it("keeps it there too when news come in: next to the same event", () => {
    const more = [...busy, merged("feat/early", 59, 57), lane({ branch: "feat/fresh", parent_branch: "main", blocks: [span("feat/fresh", 170), span("feat/fresh", 161)] })];
    const was = layout(m, { minWidth: 1200 });
    const next = lay(more, { minWidth: 1200 });
    for (const c of was.chats) {
      const there = next.chats.find((x) => x.block.id === c.block.id)!;
      expect(xOf(next.scale, placeIn(was, next, placeAt(was.scale, c.x)))).toBeCloseTo(there.x, 6);
    }
    expect(xOf(next.scale, placeIn(was, next, placeAt(was.scale, was.nowX + 5)))).toBeCloseTo(next.nowX + 5, 6);
  });

  it("never reorders: distances only grow, rows keep their order", () => {
    let before: TimelineLayout | null = null;
    for (const zoom of zooms) {
      const l = layout(m, { zoom });
      if (before) {
        expect(l.nowX).toBeGreaterThan(before.nowX);
        // Continuous: one step further in is never a jump.
        expect(l.bottom / before.bottom).toBeLessThan(1.3);
        for (const a of l.lanes) for (const b of l.lanes) if (before.lanes[a.index].railY < before.lanes[b.index].railY && a.above.some((x) => x.lane === b.index) === false && b.above.some((x) => x.lane === a.index)) expect(a.railY).toBeLessThan(b.railY);
      }
      before = l;
    }
  });

  it("nothing overlaps at any zoom", () => {
    for (const zoom of zooms) {
      for (const coarse of [false, true]) {
        const l = layout(m, { zoom, minWidth: 1200, minHeight: 800, coarse });
        const boxes = l.chats.map((c) => ({ key: c.block.id, left: c.x, right: c.x + c.w, top: c.y - l.chatH / 2, bottom: c.y + l.chatH / 2 }));
        // Far out marks on one rail may touch; from sheets on, everything has its own place.
        for (const a of boxes)
          for (const b of boxes)
            if (a.key < b.key && a.left < b.right - 0.01 && b.left < a.right - 0.01 && (l.chatH >= 20 || a.top !== b.top)) expect(a.top >= b.bottom || b.top >= a.bottom).toBe(true);
        // The + of one branch is clear of the next one's.
        const ends = l.lanes.filter((x) => x.spanEnd === l.nowX).map((x) => x.railY).sort((a, b) => a - b);
        for (let i = 1; i < ends.length; i++) expect(ends[i] - ends[i - 1]).toBeGreaterThanOrEqual(coarse ? 40 : 28);
      }
    }
  });

  it("spreads the rows over a tall view when zoomed out", () => {
    const zoom = fitZoom(m, 1200);
    expect(layout(m, { zoom, minHeight: 900 }).bottom).toBeGreaterThan(layout(m, { zoom }).bottom + 50);
    expect(layout(m, { zoom, minHeight: 900 }).bottom).toBeLessThanOrEqual(900);
  });
});

describe("pointer and keys", () => {
  const l = lay(busy, { minWidth: 1200 });
  const i18n = of(l, "feat/i18n");

  it("finds a line within 10 px, the nearer one where two compete", () => {
    const x = l.nowX - 5;
    for (const a of l.lanes.filter((y) => y.spanEnd === l.nowX)) for (const dy of [-10, 0, 10]) expect(hitTest(l, x, a.railY + dy)?.lane).toBe(a.index);
    expect(hitTest(l, x, l.bottom + 200)).toBeNull();
    const c = l.chats[i18n.chats[4]];
    expect(hitTest(l, c.x + 10, c.y)).toEqual({ lane: i18n.index, chat: c.index });
  });

  it("arrow keys: branches up and down without leaving the view, chats left and right", () => {
    const view = { left: l.width - 900, right: l.width };
    const first = neighbour(l, null, "down", view)!;
    expect(first.lane).toBe(0);
    const seen = new Set([0]);
    let at = first;
    for (let i = 0; i < 40; i++) {
      at = neighbour(l, at, "down", view)!;
      seen.add(at.lane);
      if (at.chat !== null) expect(l.chats[at.chat].x + l.chats[at.chat].w).toBeGreaterThan(view.left);
    }
    expect([...seen].sort((a, b) => a - b)).toEqual(l.lanes.filter((x) => x.spanEnd === l.nowX).map((x) => x.index));
    const oldest = neighbour(l, { lane: i18n.index, chat: i18n.chats[1] }, "left", view)!;
    expect(oldest.chat).toBe(i18n.chats[0]);
    expect(neighbour(l, oldest, "left", view)).toEqual(oldest);
  });
});

describe("size", () => {
  it("handles 500 branches: a few lines, the rest marks", () => {
    const lanes = [
      lane({ branch: "main", blocks: [chat("main", 60)] }),
      ...Array.from({ length: 40 }, (_, i) => merged(`done/${i}`, 58 - i, 57 - i)),
      ...Array.from({ length: 460 }, (_, i) => lane({ branch: `origin/${i}`, on_origin: true, on_hub: false, tip: tip(i * 0.8 + 0.1), last_activity_at: ago(i * 0.8 + 0.1) })),
    ];
    const l = lay(lanes);
    expect(l.lanes).toHaveLength(41 + MAX_CHATLESS);
    expect(l.model.tracks).toBeLessThan(12);
    expect(l.marks.reduce((n, m) => n + m.lanes.length, 0)).toBe(460 - MAX_CHATLESS);
    expect(l.marks.length).toBeLessThan(80);
    for (let i = 1; i < l.marks.length; i++) expect(l.marks[i].x - l.marks[i - 1].x).toBeGreaterThanOrEqual(26);
    // Picking one gives it a line.
    expect(of(lay(lanes, { pinned: new Set(["origin/300"]) }), "origin/300").state).toBe("idle");
    for (const a of l.lanes.slice(1)) for (const b of l.lanes.slice(1)) if (a !== b && a.track === b.track) expect(a.spanEnd <= b.spanStart || b.spanEnd <= a.spanStart).toBe(true);
  });

  it("lays out 200 branches with 2,000 chats well within a frame, and grows with them linearly", () => {
    const busy = (n: number) => model([lane({ branch: "main" }), ...Array.from({ length: n }, (_, i) => lane({ branch: `b/${i}`, parent_branch: "main", blocks: Array.from({ length: 10 }, (_, j) => chat(`b/${i}`, 100 - (i * 100) / n - j / 10)) }))]);
    const [small, big] = [busy(50), busy(200)];
    layout(small);
    layout(big);
    // Wall-clock time only says something about the code when nothing else runs: the fastest of
    // many runs is the one a busy computer (other tests, a GC) didn't stretch. Both sizes take
    // turns, so they see the same computer.
    const fastest = [Infinity, Infinity];
    for (let i = 0; i < 30; i++)
      [small, big].forEach((m, k) => {
        const t = performance.now();
        layout(m, { zoom: ZOOM_START / ((i % 10) + 1) });
        fastest[k] = Math.min(fastest[k], performance.now() - t);
      });
    // About 4 ms here; a frame is 16.
    expect(fastest[1]).toBeLessThan(16);
    // Four times the branches, about four times the work (16 if it were quadratic). A ratio
    // doesn't care how fast the computer is.
    expect(fastest[1] / fastest[0]).toBeLessThan(8);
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
    for (const zoom of [2, 10, 40, ZOOM_START, 400]) {
      const ticks = dayTicks(lay(history, { zoom }));
      expect(ticks[0].x).toBe(0);
      expect(ticks.at(-1)).toMatchObject({ label: "Today" });
      for (let i = 1; i < ticks.length; i++) expect(ticks[i].x).toBe(ticks[i - 1].end);
    }
  });

  it("goes from months to minutes", () => {
    const year = [lane({ branch: "main", blocks: Array.from({ length: 60 }, (_, i) => chat("main", i * 5 + 1)) }), lane({ branch: "x", parent_branch: "main", blocks: [span("x", 45)] })];
    const m = model(year);
    const far = dayTicks(layout(m, { zoom: fitZoom(m, 1400), minWidth: 1400 })).map((t) => t.label);
    expect(far).toContain("April");
    const l = layout(m, { zoom: ZOOM_MAX });
    const labels = timeTicks(l, dayTicks(l), l.nowX - 1400, l.nowX).map((t) => t.label);
    expect(labels).toContain("15:40");
    expect(timeTicks(l, dayTicks(l), l.nowX - 1400, l.nowX).every((t, i, all) => !i || t.x - all[i - 1].x >= 60)).toBe(true);
  });
});

describe("many branches", () => {
  // 56 branches, each forked from main an hour after the one before and still worked on: all reach Now.
  const many = [
    lane({ branch: "main", blocks: [chat("main", 3)] }),
    ...Array.from({ length: 55 }, (_, i) => {
      const branch = `feat/b${i + 1}`;
      return lane({ branch, parent_branch: "main", blocks: [span(branch, (56 - i) * 60, 10)] });
    }),
  ];

  it("puts the newest nearest its parent, so no fork passes over another line", () => {
    const l = lay(many, { zoom: 1 });
    expect(l.model.tracks).toBe(56);
    expect(of(l, "feat/b55").track).toBe(1);
    expect(of(l, "feat/b1").track).toBe(55);
    for (const x of l.lanes.slice(1)) expect(x.forkCrosses).toBe(0);
  });

  it("keeps the overview strip to a few rows of lines", () => {
    const lines = stripLines(lay(many, { zoom: 1 }));
    const ys = new Set(lines.map((x) => x.y));
    expect(ys.size).toBeLessThanOrEqual(STRIP_ROWS);
    expect(lines.length).toBeLessThan(20);
    expect(lines.every((x) => x.width === 1 && x.y <= 24)).toBe(true);
    // Shared rows are neutral; the spine keeps its own.
    expect(lines.find((x) => x.y === Math.min(...ys))?.lane).toBe(0);
    expect(lines.filter((x) => x.lane === null).length).toBeGreaterThan(0);
  });

  it("gives every branch of a small project its own line in its colour", () => {
    const l = lay(history);
    const lines = stripLines(l);
    expect(lines.map((x) => x.lane)).toEqual(l.lanes.map((x) => x.index));
  });
});
