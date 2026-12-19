// Branches leaving their parent: exactly at the commit they were made from, siblings as a bundle of parallel
// tracks that turn off one by one, nearest row first, none crossing another.
import { describe, expect, it } from "vitest";
import type { BranchLane, GraphCommit } from "../../bindings";
import { block, graph, lane } from "../../test/fixtures";
import { buildModel, elbow, elbowPoints, fitZoom, forkElbow, layout, nowColumn, ROOM, shrink, trackKey, walk, ZOOM_MAX, ZOOM_START, type ModelOptions, type TimelineLayout } from ".";

const NOW = new Date(2026, 5, 17, 16, 0).getTime();
const MIN = 60_000;
let n = 0;
const commit = (ago: number, parent?: GraphCommit, o: Partial<GraphCommit> = {}): GraphCommit => ({
  sha: `s${String(++n).padStart(6, "0")}`,
  parents: parent ? [parent.sha] : [],
  author: "Anna",
  subject: `commit ${n}`,
  at: NOW - ago * MIN,
  ...o,
});
const chat = (branch: string, from: number, to: number, o = {}) => block({ branch, created_at: NOW - from * MIN, updated_at: NOW - to * MIN, status: "completed", ...o });
const of = (l: TimelineLayout, branch: string) => l.lanes[l.model.byBranch.get(branch)!];
const build = (lanes: BranchLane[], commits: Map<string, GraphCommit[]>, o: ModelOptions = {}) => buildModel(graph(lanes), { defaultBranch: "main", now: NOW, commits, ...o });

type Pt = [number, number];
/** Two segments cross (not just touch at an end). */
function cross([a, b]: [Pt, Pt], [c, d]: [Pt, Pt]): Pt | null {
  const o = (p: Pt, q: Pt, r: Pt) => (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
  const [d1, d2, d3, d4] = [o(c, d, a), o(c, d, b), o(a, b, c), o(a, b, d)];
  if (!((d1 > 1e-9 && d2 < -1e-9) || (d1 < -1e-9 && d2 > 1e-9)) || !((d3 > 1e-9 && d4 < -1e-9) || (d3 < -1e-9 && d4 > 1e-9))) return null;
  const t = d1 / (d1 - d2);
  return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
}
/** Where two lines cross, away from a point they share (`near`, e.g. the commit they both leave from). */
function crossings(p: Pt[], q: Pt[], near: Pt | null = null): Pt[] {
  const out: Pt[] = [];
  for (let i = 1; i < p.length; i++)
    for (let j = 1; j < q.length; j++) {
      const x = cross([p[i - 1], p[i]], [q[j - 1], q[j]]);
      if (x && (!near || Math.hypot(x[0] - near[0], x[1] - near[1]) > 1)) out.push(x);
    }
  return out;
}
const rail = (l: TimelineLayout["lanes"][number]): Pt[] => [
  [l.spanStart, l.railY],
  [l.spanEnd, l.railY],
];

/** Every fork of the layout: no crossing with another fork that leaves the same point, nor with a rail other than its parent's and its own. */
function expectClean(l: TimelineLayout, only?: (lane: number) => boolean) {
  const forks = l.lanes.flatMap((x) => {
    const e = forkElbow(l, x);
    return e && (!only || only(x.index)) ? [{ lane: x, e, pts: elbowPoints(e, 0.5) }] : [];
  });
  for (const a of forks) {
    for (const b of forks) if (a !== b) expect(crossings(a.pts, b.pts, [a.e.x0, a.e.y0]), `${a.lane.lane.branch} × ${b.lane.lane.branch}`).toEqual([]);
    for (const o of l.lanes) if (o !== a.lane && o.index !== a.lane.parent && (!only || only(o.index))) expect(crossings(a.pts, rail(o)), `${a.lane.lane.branch} × rail ${o.lane.branch}`).toEqual([]);
  }
}

// main: three commits; five apps made from the newest one, a few seconds apart, each with a chat and a commit.
const c1 = commit(300);
const c2 = commit(200, c1);
const base = commit(120, c2);
const apps = ["beatgrid", "wordrain", "colorlife", "tinyworlds", "gravitywell"].map((name) => `app/${name}`);
const fanLanes = [
  lane({ branch: "main", blocks: [chat("main", 320, 310), chat("main", 130, 125)] }),
  ...apps.map((branch, i) => lane({ branch, parent_branch: "main", created_at: NOW - (100 - i * 0.07) * MIN, blocks: [chat(branch, 100 - i * 0.07, 60 - i * 5)] })),
];
const own = new Map(apps.map((b, i) => [b, [commit(70 - i * 4, base)]]));
const fanCommits = new Map<string, GraphCommit[]>([["main", [base, c2, c1]], ...own]);
const fan = build(fanLanes, fanCommits);
const zooms = [fitZoom(fan, 1200), ZOOM_START / 4, ZOOM_START, ZOOM_START * 4, ZOOM_MAX];

describe("branches made from one commit", () => {
  it("know the commit and leave together", () => {
    for (const b of apps) {
      const x = fan.lanes[fan.byBranch.get(b)!];
      expect(x.base).toEqual({ sha: base.sha, at: base.at });
      expect(x.bundle).toBe(5);
      expect(x.parent).toBe(0);
      expect(x.from).toBe(base.at);
    }
    // Rows in the order they were made.
    const l = layout(fan);
    expect(apps.map((b) => of(l, b).railY)).toEqual(apps.map((b) => of(l, b).railY).sort((a, b) => a - b));
  });

  for (const zoom of zooms) {
    it(`leave exactly at the commit's mark, at zoom ${zoom.toFixed(1)}`, () => {
      const l = layout(fan, { zoom, minWidth: 1200 });
      const mark = l.commits.find((m) => m.lane === 0 && m.commits.some((c) => c.sha === base.sha))!;
      const at = mark.x + mark.w / 2;
      for (const b of apps) {
        const e = forkElbow(l, of(l, b))!;
        expect(e.x0).toBeCloseTo(at, 6);
        expect(e.y0).toBe(of(l, "main").railY);
        expect(of(l, b).forkCrosses).toBe(0);
      }
    });

    it(`run as evenly spaced parallel tracks and turn off nearest first without crossing, at zoom ${zoom.toFixed(1)}`, () => {
      const l = layout(fan, { zoom, minWidth: 1200 });
      const rows = apps.map((b) => of(l, b)).sort((a, b) => a.railY - b.railY);
      const es = rows.map((x) => forkElbow(l, x)!);
      // The straight parts: nearest row outermost (right), the same distance apart.
      const vx = es.map((e) => e.vx);
      const gaps = vx.slice(1).map((v, i) => vx[i] - v);
      for (const g of gaps) expect(g).toBeCloseTo(gaps[0], 6);
      expect(gaps[0]).toBeGreaterThan(2);
      // One bend into every row; every rail begins where its bend ends.
      for (const [i, e] of es.entries()) {
        expect(e.r2).toBeCloseTo(l.bend, 6);
        expect(rows[i].spanStart).toBeCloseTo(e.vx + e.r2, 6);
        expect(Math.abs(e.y1 - e.y0)).toBeGreaterThanOrEqual(e.vx - e.x0 + e.r2 - 1e-6);
      }
      // The innermost turns with the same radius as everything else.
      expect(es.at(-1)!.vx - es.at(-1)!.x0).toBeCloseTo(l.bend, 6);
      expectClean(l);
    });
  }

  it("find their rows again when the commits come after the branches", () => {
    const first = build(fanLanes, new Map());
    const previous = new Map(first.lanes.map((x) => [trackKey(x), x.track]));
    const l = layout(build(fanLanes, fanCommits, { previous }));
    expect(apps.map((b) => of(l, b).track)).toEqual([1, 2, 3, 4, 5]);
    expectClean(l);
  });

  it("make room for a branch made later from a newer commit rather than let it cross them", () => {
    const previous = new Map(layout(fan).lanes.map((x) => [trackKey(x), x.track]));
    const later = commit(30, base);
    const lanes = [...fanLanes, lane({ branch: "app/later", parent_branch: "main", created_at: NOW - 20 * MIN, blocks: [chat("app/later", 20, 1)] })];
    const l = layout(build(lanes, new Map([...fanCommits, ["main", [later, base, c2, c1]], ["app/later", [commit(10, later)]]]), { previous }));
    expect(of(l, "app/later").track).toBe(1);
    expect(apps.map((b) => of(l, b).track)).toEqual([2, 3, 4, 5, 6]);
    expectClean(l);
  });

  it("keep the parent's sheets off the point they leave from", () => {
    const l = layout(fan);
    const x = forkElbow(l, of(l, apps[0]))!.x0;
    for (const c of l.chats.filter((c) => c.lane === 0 && c.x < x)) expect(c.x + c.w).toBeLessThan(x);
  });

  // The regression: a short chat on main ten minutes before the commit the branches leave from. The sheet was cut at
  // the fork down to an empty box with only its mark; now the fork comes after it like a next chat would.
  it("leave after a finished sheet before them, which keeps its title", () => {
    const lanes = [lane({ branch: "main", blocks: [chat("main", 131, 130, { title: "Create a test app" })] }), ...fanLanes.slice(1)];
    const m = build(lanes, fanCommits);
    for (const zoom of [ZOOM_START / 2, ZOOM_START * 0.7, ZOOM_START, ZOOM_START * 4, ZOOM_MAX]) {
      const l = layout(m, { zoom, minWidth: 1200 });
      const c = l.chats.find((x) => x.block.title === "Create a test app")!;
      const x = forkElbow(l, of(l, apps[0]))!.x0;
      expect(c.sheet).toBe(true);
      // As long as before a next chat on its row, and ending before the fork.
      expect(c.w).toBeGreaterThanOrEqual((ROOM.next - 8) * shrink(zoom) - 1e-6);
      expect(c.x + c.w).toBeLessThan(x);
      // The fork is still at the commit's mark.
      const mark = l.commits.find((k) => k.lane === 0 && k.commits.some((y) => y.sha === base.sha))!;
      expect(x).toBeCloseTo(mark.x + mark.w / 2, 6);
    }
    // Room for its title (ChatSheet shows it from 64 px) at the starting zoom.
    const c = layout(m).chats.find((x) => x.block.title === "Create a test app")!;
    expect(c.w).toBeGreaterThanOrEqual(120);
  });

  it("go first: a sheet on the parent right after them starts where they have turned away", () => {
    const lanes = [lane({ branch: "main", blocks: [chat("main", 119.9, 100, { title: "Right after" })] }), ...fanLanes.slice(1)];
    const m = build(lanes, fanCommits);
    for (const zoom of zooms) {
      const l = layout(m, { zoom, minWidth: 1200 });
      const c = l.chats.find((x) => x.block.title === "Right after")!;
      for (const b of apps) expect(c.x).toBeGreaterThan(forkElbow(l, of(l, b))!.vx);
    }
  });

  it("a chat still going on when they leave is not cut short", () => {
    const lanes = [lane({ branch: "main", blocks: [chat("main", 125, 110, { title: "Across" })] }), ...fanLanes.slice(1)];
    const l = layout(build(lanes, fanCommits));
    const c = l.chats.find((x) => x.block.title === "Across")!;
    expect(c.x + c.w).toBeGreaterThanOrEqual(l.scale.at(NOW - 110 * MIN) - 1e-6);
    expect(c.x + c.w).toBeGreaterThan(forkElbow(l, of(l, apps[0]))!.x0);
  });

  it("draw every bend as two quarter circles of the same shape", () => {
    expect(elbow({ x0: 0, y0: 0, vx: 12, y1: 50, r2: 12, x1: 30 })).toBe("M0,0 A12,12 0 0 1 12,12 V38 A12,12 0 0 0 24,50 H30");
    expect(elbow({ x0: 0, y0: 50, vx: 12, y1: 0, r2: 12, x1: 24 })).toBe("M0,50 A12,12 0 0 0 12,38 V12 A12,12 0 0 1 24,0");
    // Rows closer than the bends need: both turn tighter, alike.
    expect(elbow({ x0: 0, y0: 0, vx: 12, y1: 12, r2: 12, x1: 24 })).toBe("M0,0 A6,6 0 0 1 6,6 V6 A6,6 0 0 0 12,12 H24");
  });
});

describe("other forks", () => {
  it("a single branch leaves at its commit and turns with one radius", () => {
    const l = layout(build(fanLanes.slice(0, 2), new Map([["main", [base, c2, c1]], [apps[0], own.get(apps[0])!]])));
    const e = forkElbow(l, of(l, apps[0]))!;
    const mark = l.commits.find((m) => m.commits.some((c) => c.sha === base.sha))!;
    expect(e.x0).toBeCloseTo(mark.x + mark.w / 2, 6);
    expect(e.vx - e.x0).toBeCloseTo(l.bend, 6);
    expect(e.r2).toBeCloseTo(l.bend, 6);
  });

  it("bundles from neighbouring commits each leave at their own commit, the newer nearer, nothing crossing", () => {
    const lanes = [
      lane({ branch: "main", blocks: [chat("main", 320, 310)] }),
      ...["a1", "a2"].map((b, i) => lane({ branch: b, parent_branch: "main", created_at: NOW - (190 - i) * MIN, blocks: [chat(b, 190 - i, 20)] })),
      ...["b1", "b2"].map((b, i) => lane({ branch: b, parent_branch: "main", created_at: NOW - (100 - i) * MIN, blocks: [chat(b, 100 - i, 10)] })),
    ];
    const commits = new Map<string, GraphCommit[]>([
      ["main", [base, c2, c1]],
      ["a1", [commit(150, c2)]],
      ["a2", [commit(140, c2)]],
      ["b1", [commit(80, base)]],
      ["b2", [commit(70, base)]],
    ]);
    const m = build(lanes, commits);
    for (const zoom of zooms) {
      const l = layout(m, { zoom, minWidth: 1200 });
      const markX = (sha: string) => {
        const k = l.commits.find((x) => x.lane === 0 && x.commits.some((c) => c.sha === sha))!;
        return k.x + k.w / 2;
      };
      for (const b of ["a1", "a2"]) expect(forkElbow(l, of(l, b))!.x0).toBeCloseTo(markX(c2.sha), 6);
      for (const b of ["b1", "b2"]) expect(forkElbow(l, of(l, b))!.x0).toBeCloseTo(markX(base.sha), 6);
      expect(markX(c2.sha)).toBeLessThan(markX(base.sha));
      expect(["b1", "b2", "a1", "a2"].map((b) => of(l, b).track)).toEqual([1, 2, 3, 4]);
      expectClean(l);
    }
  });

  it("a branch off a branch leaves at the commit of its parent it was made from", () => {
    const featOwn = [commit(60, base), commit(90, base)];
    featOwn[0].parents = [featOwn[1].sha];
    const lanes = [
      lane({ branch: "main", blocks: [chat("main", 320, 310)] }),
      lane({ branch: "feat", parent_branch: "main", created_at: NOW - 110 * MIN, blocks: [chat("feat", 110, 5)] }),
      lane({ branch: "feat/sub", parent_branch: "feat", created_at: NOW - 80 * MIN, blocks: [chat("feat/sub", 80, 10)] }),
    ];
    const l = layout(build(lanes, new Map([["main", [base, c2, c1]], ["feat", featOwn], ["feat/sub", [commit(30, featOwn[1])]]])));
    const sub = of(l, "feat/sub");
    expect(sub.parent).toBe(of(l, "feat").index);
    expect(sub.base?.sha).toBe(featOwn[1].sha);
    const mark = l.commits.find((m) => m.lane === of(l, "feat").index && m.commits.some((c) => c.sha === featOwn[1].sha))!;
    expect(forkElbow(l, sub)!.x0).toBeCloseTo(mark.x + mark.w / 2, 6);
    expect(forkElbow(l, sub)!.y0).toBe(of(l, "feat").railY);
    expectClean(l);
  });

  it("a branch made later off one of a bundle sits right below it, not across its siblings", () => {
    const sub = commit(20, own.get(apps[0])![0]);
    const lanes = [...fanLanes, lane({ branch: "app/beatgrid-audio", parent_branch: apps[0], created_at: NOW - 40 * MIN, blocks: [chat("app/beatgrid-audio", 40, 2)] })];
    const m = build(lanes, new Map([...fanCommits, ["app/beatgrid-audio", [sub]]]));
    for (const zoom of zooms) {
      const l = layout(m, { zoom, minWidth: 1200 });
      const audio = of(l, "app/beatgrid-audio");
      expect(audio.parent).toBe(of(l, apps[0]).index);
      expect(audio.track).toBe(of(l, apps[0]).track + 1);
      expect(audio.forkCrosses).toBe(0);
      expectClean(l);
    }
  });

  it("without the commit (not loaded, or newer than the branch's first chat) it leaves where it began", () => {
    const lanes = fanLanes.slice(0, 2);
    // A tip made after the branch's chat started (e.g. it was fast-forwarded into main): not where it was made from.
    const late = commit(50, base);
    const ff = build([lanes[0], { ...lanes[1], tip: { sha: late.sha, subject: "", body: "", author: "a", committed_at: late.at, parents: [], on_origin: true } }], new Map([["main", [late, base, c2, c1]]]));
    expect(ff.lanes[1].base).toBeNull();
    const none = layout(build(lanes, new Map()));
    const x = of(none, apps[0]);
    expect(x.base).toBeNull();
    expect(x.spanStart).toBeCloseTo(x.fork!.x + x.fork!.outer + x.fork!.inner, 6);
    expect(x.from).toBe(NOW - 100 * MIN);
  });

  it("a commit gathered into a counted mark: it leaves from that commit's own place on the mark", () => {
    // Main commits a run within seconds; the branch was made from the last one of the run.
    const run = [commit(121)];
    for (let i = 1; i < 6; i++) run.push(commit(121 - i * 0.02, run[i - 1]));
    const lanes = [fanLanes[0], fanLanes[1]];
    const m = build(lanes, new Map([["main", [...run].reverse()], [apps[0], [commit(70, run[5])]]]));
    for (const zoom of zooms) {
      const l = layout(m, { zoom, minWidth: 1200 });
      const mark = l.commits.find((k) => k.lane === 0 && k.commits.some((y) => y.sha === run[5].sha))!;
      expect(mark.commits.length).toBeGreaterThan(1);
      const e = forkElbow(l, of(l, apps[0]))!;
      expect(e.x0).toBeGreaterThanOrEqual(mark.x);
      expect(e.x0).toBeLessThanOrEqual(mark.x + mark.w);
      expect(e.x0).toBeCloseTo(l.scale.at(run[5].at), 6);
      for (const c of l.chats.filter((c) => c.lane === 0 && c.x < e.x0)) expect(c.x + c.w).toBeLessThan(e.x0);
    }
  });

  it("merges go in with the same bends", () => {
    const b = lane({ branch: "feat/b", parent_branch: "main", blocks: [chat("feat/b", 250, 190)], merged_into: { head: "feat/b", base: "main", commit: "m", merged_at: NOW - 150 * MIN } });
    const l = layout(build([fanLanes[0], b], new Map()));
    const [g] = l.merges;
    expect(g.toX - g.x).toBeCloseTo(2 * l.bend, 6);
  });
});

describe("the whole project in the view", () => {
  const chain = (deep: boolean) => {
    const lanes = [lane({ branch: "main", blocks: [chat("main", 3, 2)] })];
    const commits = new Map<string, GraphCommit[]>([["main", [base, c2, c1]]]);
    for (let i = 0; i < 55; i++) {
      const b = `b${i}`;
      lanes.push(lane({ branch: b, parent_branch: deep && i ? `b${i - 1}` : "main", created_at: NOW - (110 - i) * MIN, blocks: [chat(b, 110 - i, 50)] }));
      if (!deep) commits.set(b, [commit(100 - i, base)]);
    }
    return build(lanes, commits);
  };

  it("fits even where the bends' smallest sizes are most of the room", () => {
    // 55 branches from one commit: a wide bundle that does not shrink with the zoom.
    const m = chain(false);
    for (const width of [390, 600, 1200]) {
      const zoom = fitZoom(m, width);
      expect(walk(m, zoom).nowX - ROOM.left).toBeLessThanOrEqual(width - nowColumn(0, width) - ROOM.left + 0.5);
    }
  });

  it("goes as far out as it can where nothing fits", () => {
    // 55 branches each off the one before: more bends than a phone is wide.
    const m = chain(true);
    expect(fitZoom(m, 390)).toBe(0.05);
    const zoom = fitZoom(m, 1200);
    expect(walk(m, zoom).nowX - ROOM.left).toBeLessThanOrEqual(1200 - nowColumn(0, 1200) - ROOM.left + 0.5);
  });
});
