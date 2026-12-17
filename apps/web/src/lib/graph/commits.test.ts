import { describe, expect, it } from "vitest";
import type { BranchLane, GraphCommit } from "../../bindings";
import { block, graph, lane } from "../../test/fixtures";
import { buildModel, COMMIT_GAP, gather, hitMerge, layout, markWidth, PEEK_W, placePeek, ZOOM_START, type ModelOptions, type TimelineLayout } from ".";
import { placeFloating } from "../../features/graph/FloatingComposer";

const NOW = new Date(2026, 5, 17, 16, 0).getTime();
const MIN = 60_000;
const DAY = 86_400_000;
let n = 0;
/** A commit `ago` minutes ago. */
const commit = (ago: number, o: Partial<GraphCommit> = {}): GraphCommit => ({ sha: `c${String(++n).padStart(6, "0")}`, parents: [], author: "Anna", subject: `commit ${n}`, at: NOW - ago * MIN, ...o });
const newest = (...cs: GraphCommit[]) => [...cs].sort((a, b) => b.at - a.at);
const chat = (branch: string, from: number, to: number) => block({ branch, created_at: NOW - from * MIN, updated_at: NOW - to * MIN, status: "completed" });
const lay = (lanes: BranchLane[], commits: Map<string, GraphCommit[]>, o: ModelOptions & { zoom?: number } = {}) =>
  layout(buildModel(graph(lanes), { defaultBranch: "main", now: NOW, commits, ...o }), { zoom: o.zoom });
const of = (l: TimelineLayout, branch: string) => l.lanes[l.model.byBranch.get(branch)!];

const lanes = [
  lane({ branch: "main", blocks: [chat("main", 600, 590)] }),
  lane({ branch: "feat/a", parent_branch: "main", created_at: NOW - 300 * MIN, blocks: [chat("feat/a", 290, 200), chat("feat/a", 100, 10)] }),
];

describe("gather", () => {
  it("keeps commits apart that can be told apart, and gathers runs", () => {
    expect(gather([0, 20, 40])).toEqual([
      { first: 0, last: 0 },
      { first: 1, last: 1 },
      { first: 2, last: 2 },
    ]);
    expect(gather([0, 4, 8, 12, 60])).toEqual([
      { first: 0, last: 3 },
      { first: 4, last: 4 },
    ]);
  });

  it("a gathering wide enough for its count swallows a neighbour it would touch", () => {
    // Ten commits at one place need room for "10"; the one next to it is too close then.
    const xs = [...Array(10).fill(100), 100 + COMMIT_GAP + 1];
    expect(markWidth(10)).toBeGreaterThan(COMMIT_GAP);
    expect(gather(xs)).toEqual([{ first: 0, last: 10 }]);
  });
});

describe("commits on the timeline", () => {
  const own = newest(commit(250), commit(240), commit(90), commit(30), commit(20));
  const commits = new Map([["feat/a", own]]);

  it("sit in a band below the rail at their time, oldest left; lines without commits have no band", () => {
    const l = lay(lanes, commits);
    const a = of(l, "feat/a");
    expect(a.band).toBeGreaterThan(0);
    expect(of(l, "main").band).toBe(0);
    expect(a.commitY).toBeGreaterThan(a.railY);
    const marks = l.commits.filter((m) => m.lane === a.index);
    expect(marks.flatMap((m) => m.commits.map((c) => c.sha))).toEqual([...own].reverse().map((c) => c.sha));
    for (const m of marks) {
      expect(m.x).toBeGreaterThanOrEqual(a.spanStart);
      expect(m.x + m.w).toBeLessThanOrEqual(l.nowX);
      expect(m.y).toBe(a.commitY);
    }
    // In order of time.
    expect(marks.map((m) => m.x)).toEqual([...marks.map((m) => m.x)].sort((x, y) => x - y));
  });

  it("gather far out, and never overlap", () => {
    const close = lay(lanes, commits, { zoom: ZOOM_START * 4 });
    const far = lay(lanes, commits, { zoom: 2 });
    expect(close.commits.length).toBe(5);
    expect(far.commits.length).toBeLessThan(5);
    expect(far.commits.reduce((s, m) => s + m.commits.length, 0)).toBe(5);
    for (const l of [close, far]) {
      const ms = l.commits.filter((m) => m.lane === of(l, "feat/a").index);
      for (let i = 1; i < ms.length; i++) expect(ms[i].x).toBeGreaterThanOrEqual(ms[i - 1].x + ms[i - 1].w);
    }
  });

  it("a branch from origin starts at its oldest commit, not at its tip", () => {
    const theirs = lane({ branch: "feat/b", parent_branch: "main", tip: { sha: "t", subject: "x", body: "", author: "B", committed_at: NOW - 60 * MIN, parents: [], on_origin: true }, last_activity_at: NOW - 60 * MIN });
    const without = buildModel(graph([...lanes, theirs]), { defaultBranch: "main", now: NOW });
    const withCommits = buildModel(graph([...lanes, theirs]), { defaultBranch: "main", now: NOW, commits: new Map([["feat/b", newest(commit(60), commit(400))]]) });
    const b = (m: typeof without) => m.lanes[m.byBranch.get("feat/b")!];
    expect(b(without).from).toBe(NOW - 60 * MIN);
    expect(b(withCommits).from).toBe(NOW - 400 * MIN);
  });

  it("depend on data and zoom only", () => {
    expect(lay(lanes, commits).commits).toEqual(lay(lanes, commits).commits);
  });

  it("a merge commit whose other side is on another line comes from there", () => {
    const side = commit(200);
    const merge = commit(15, { parents: ["x", side.sha], subject: "Merge feat/b" });
    const b = lane({ branch: "feat/b", parent_branch: "main", created_at: NOW - 300 * MIN, blocks: [chat("feat/b", 250, 190)] });
    const l = lay([...lanes, b], new Map([["feat/a", newest(...own, merge)], ["feat/b", [side]]]));
    expect(l.commitMerges).toHaveLength(1);
    const m = l.commitMerges[0];
    expect([m.from, m.to]).toEqual([of(l, "feat/b").index, of(l, "feat/a").index]);
    expect(m.fromX).toBeLessThan(m.toX);
    expect(m.toY).toBe(of(l, "feat/a").railY);
    expect(l.commits.some((c) => c.merge && c.commits.some((x) => x.sha === merge.sha))).toBe(true);
  });

  it("a branch merged with its own curve doesn't get a second one", () => {
    const side = commit(200);
    const merge = commit(150, { parents: ["x", side.sha] });
    const b = lane({ branch: "feat/b", parent_branch: "main", blocks: [chat("feat/b", 250, 190)], merged_into: { head: "feat/b", base: "main", commit: merge.sha, merged_at: NOW - 150 * MIN } });
    const l = lay([...lanes, b], new Map([["main", [merge]], ["feat/b", [side]]]));
    expect(l.commitMerges).toEqual([]);
  });

  it("chats next to the rail move below the band", () => {
    const parallel = [
      lanes[0],
      lane({ branch: "feat/a", parent_branch: "main", created_at: NOW - 300 * MIN, blocks: [chat("feat/a", 200, 50), chat("feat/a", 150, 60)] }),
    ];
    const plain = lay(parallel, new Map());
    const banded = lay(parallel, commits);
    const row1 = (l: TimelineLayout) => l.chats.find((c) => c.row === 1)!;
    const rail = (l: TimelineLayout) => of(l, "feat/a").railY;
    expect(row1(banded).y - rail(banded)).toBeCloseTo(row1(plain).y - rail(plain) + of(banded, "feat/a").band);
  });

  it("are ignored for lines that aren't shown", () => {
    const l = lay(lanes, new Map([["gone", [commit(10)]]]));
    expect(l.commits).toEqual([]);
    expect(l.model.commits.has("gone")).toBe(false);
  });

  it("the default branch's history older than any chat is where it was made, not piled up at the start", () => {
    const old = newest(commit((30 * DAY) / MIN), commit((20 * DAY) / MIN), commit((10 * DAY) / MIN), commit(5));
    const l = lay(lanes, new Map([["main", old]]));
    const main = of(l, "main");
    const marks = l.commits.filter((m) => m.lane === main.index);
    expect(marks).toHaveLength(4);
    for (const m of marks) expect(m.x).toBeGreaterThanOrEqual(main.spanStart);
    // Each one where its time is on the ruler.
    for (const m of marks) expect(m.x + m.w / 2).toBeCloseTo(l.scale.at(m.commits[0].at), 0);
    expect(l.scale.timeAt(main.spanStart + 1)).toBeLessThanOrEqual(old.at(-1)!.at + DAY);
  });

  it("a merge commit of a branch with its own curve is where that curve arrives", () => {
    const side = commit(200);
    const merge = commit(150, { parents: ["x", side.sha] });
    const b = lane({ branch: "feat/b", parent_branch: "main", blocks: [chat("feat/b", 250, 140)], merged_into: { head: "feat/b", base: "main", commit: merge.sha, merged_at: NOW - 150 * MIN } });
    for (const zoom of [ZOOM_START / 4, ZOOM_START, ZOOM_START * 3]) {
      const l = lay([...lanes, b], new Map([["main", newest(commit(400), merge, commit(140), commit(100))], ["feat/b", [side]]]), { zoom });
      const fb = of(l, "feat/b");
      const xs = l.commits.filter((m) => m.lane === 0).flatMap((m) => m.commits.map(() => m.x + m.w / 2));
      const mark = l.commits.find((m) => m.commits.some((c) => c.sha === merge.sha))!;
      if (mark.commits.length === 1) expect(mark.x + mark.w / 2).toBeCloseTo(l.merges.find((g) => g.from === fb.index)!.toX, 5);
      expect(xs).toEqual([...xs].sort((p, q) => p - q));
    }
  });

  it("a merge from another line leaves it just before it arrives, not at the commit it brings in", () => {
    const side = commit(400);
    const merge = commit(15, { parents: ["x", side.sha] });
    const l = lay(lanes, new Map([["feat/a", newest(...own, merge)], ["main", [side]]]));
    const [m] = l.commitMerges;
    expect(m.from).toBe(0);
    expect(m.toX - m.fromX).toBeCloseTo(l.forkW, 5);
  });
});

describe("placeFloating", () => {
  const area = { width: 1000, height: 600, top: 32 };
  it("goes above the point, its right end just past it", () => {
    const p = placeFloating({ x: 900, y: 400 }, { w: 600, h: 120 }, area);
    expect(p.above).toBe(true);
    expect(p.top + 120).toBeLessThan(400);
    expect(p.left + p.width).toBeGreaterThan(900);
    expect(p.left + p.width).toBeLessThanOrEqual(992);
  });
  it("goes below where there is no room above, and stays in the view", () => {
    const p = placeFloating({ x: 100, y: 60 }, { w: 600, h: 120 }, area);
    expect(p.above).toBe(false);
    expect(p.top).toBeGreaterThan(60);
    expect(p.left).toBe(8);
  });
  it("is narrower than a narrow view, and stays inside when its point scrolled away", () => {
    const p = placeFloating({ x: 5000, y: -300 }, { w: 600, h: 120 }, { width: 400, height: 600, top: 32 });
    expect(p.width).toBe(384);
    expect(p.left).toBe(8);
    expect(p.top).toBeGreaterThanOrEqual(40);
  });
});

describe("the read-out", () => {
  const view = { left: 1000, top: 0, width: 800, height: 600 };
  it("goes above the thing, from its left edge, inside the view", () => {
    const p = placePeek({ x: 1200, y: 300, w: 200, h: 28 }, view);
    expect(p).toEqual({ left: 1200, top: 294, above: true, width: PEEK_W });
    // A long chat that started off screen: at the left edge of the view.
    expect(placePeek({ x: 100, y: 300, w: 2000, h: 28 }, view).left).toBe(1008);
    // Near the right edge it stays whole.
    expect(placePeek({ x: 1790, y: 300, w: 6, h: 6 }, view).left).toBe(1800 - 8 - PEEK_W);
  });
  it("goes below what is near the top, and is never wider than a phone", () => {
    const p = placePeek({ x: 1200, y: 20, w: 10, h: 10 }, view);
    expect(p.above).toBe(false);
    expect(p.top).toBe(36);
    expect(placePeek({ x: 0, y: 300, w: 10, h: 10 }, { left: 0, top: 0, width: 300, height: 600 }).width).toBe(284);
  });
  it("knows where a merged branch arrives", () => {
    const b = lane({ branch: "feat/b", parent_branch: "main", blocks: [chat("feat/b", 250, 190)], merged_into: { head: "feat/b", base: "main", commit: "m", merged_at: NOW - 150 * MIN } });
    const l = lay([...lanes, b], new Map());
    const fb = of(l, "feat/b");
    const g = l.merges.findIndex((x) => x.from === fb.index);
    expect(hitMerge(l, l.merges[g].toX + 2, of(l, "main").railY - 2)).toBe(g);
    expect(hitMerge(l, l.merges[g].toX + 30, of(l, "main").railY)).toBeNull();
  });
});
