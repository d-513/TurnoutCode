// Commits on the lines: small square stops in a band below each rail, at the time they were made. Where they
// are too close to tell apart they gather into one mark with a count, as long as the run they cover. Merge
// commits whose other side is on another line get a curve from there, like a recorded merge of a branch.
import type { GraphCommit } from "../../bindings";
import type { LaneLayout, MergeLayout } from "./layout";
import type { Model } from "./model";

/** A commit on its own. */
export const COMMIT_W = 6;
/** Closer than this (centre to centre), commits gather. */
export const COMMIT_GAP = 11;
/** Width of a digit of the count, and room around it. */
const DIGIT_W = 7;
const COUNT_PAD = 6;

export interface CommitMark {
  lane: number;
  /** Left edge and width: one commit is a square, a gathering covers its run and has room for its count. */
  x: number;
  w: number;
  y: number;
  /** Oldest first. */
  commits: GraphCommit[];
  /** One of them merges another line in. */
  merge: boolean;
}

export interface CommitMerge {
  /** Lane of the other side and the lane of the merge commit. */
  from: number;
  to: number;
  sha: string;
  fromX: number;
  fromY: number;
  toX: number;
  toY: number;
}

/** Width of a mark for `n` commits. */
export const markWidth = (n: number) => (n === 1 ? COMMIT_W : String(n).length * DIGIT_W + COUNT_PAD);

/** Gather `xs` (sorted) into runs whose marks keep `COMMIT_GAP - COMMIT_W` apart. */
export function gather(xs: number[]): { first: number; last: number }[] {
  const runs: { first: number; last: number; left: number; right: number }[] = [];
  const box = (first: number, last: number) => {
    const w = Math.max(xs[last] - xs[first] + COMMIT_W, markWidth(last - first + 1));
    const mid = (xs[first] + xs[last]) / 2;
    return { left: mid - w / 2, right: mid + w / 2 };
  };
  for (let i = 0; i < xs.length; i++) {
    const prev = runs.at(-1);
    if (prev && xs[i] - xs[prev.last] < COMMIT_GAP) Object.assign(prev, { last: i }, box(prev.first, i));
    else runs.push({ first: i, last: i, ...box(i, i) });
    // A wider mark can reach the one before it: they become one.
    while (runs.length > 1 && runs.at(-1)!.left - runs.at(-2)!.right < COMMIT_GAP - COMMIT_W) {
      const b = runs.pop()!;
      const a = runs.at(-1)!;
      Object.assign(a, { last: b.last }, box(a.first, b.last));
    }
  }
  return runs.map(({ first, last }) => ({ first, last }));
}

/** Where the commits of every line go, at one zoom. */
export function placeCommits(
  m: Model,
  lanes: LaneLayout[],
  at: (t: number) => number,
  nowX: number,
  forkW: number,
  merges: MergeLayout[] = [],
): { commits: CommitMark[]; commitMerges: CommitMerge[]; commitX: Map<string, number> } {
  const where = new Map<string, { lane: number; x: number }>();
  const end = (l: LaneLayout) => (l.state === "spine" || l.state === "current" ? nowX : l.spanEnd);
  const xOn = (l: LaneLayout, x: number) => Math.min(Math.max(x, l.spanStart + COMMIT_W / 2), end(l) - COMMIT_W / 2);
  const placed: { l: LaneLayout; old: GraphCommit[]; xs: number[] }[] = [];
  for (const l of lanes) {
    const list = m.commits.get(l.lane.branch);
    if (!list?.length) continue;
    const old = [...list].reverse();
    const xs = old.map((c) => xOn(l, at(c.at)));
    old.forEach((c, i) => where.set(c.sha, { lane: l.index, x: xs[i] }));
    placed.push({ l, old, xs });
  }
  /** The line a parent of a merge commit is on, if it has one. */
  const sourceOf = (p: string) => where.get(p) ?? tipOf(lanes, p);
  const commits: CommitMark[] = [];
  /** Where each commit is on its line, by `${lane} ${sha}`: inside its mark, the middle of a mark of its own. */
  const commitX = new Map<string, number>();
  for (const { l, old, xs } of placed) {
    // A merge commit of a branch that has its own curve is where that curve arrives, not a few pixels off: the
    // walk makes room for the branch's chats before it lets the branch go in.
    const fixed = old.map((c) => {
      const own = c.parents.length > 1 ? merges.find((g) => g.to === l.index && g.merge.commit === c.sha) : undefined;
      return own ? xOn(l, own.toX) : null;
    });
    // Clamped to the line or moved to their curve, the order of the times stays.
    for (let i = 0; i < xs.length; i++) {
      const f = fixed[i];
      if (f !== null) {
        xs[i] = f;
        for (let j = i - 1; j >= 0 && xs[j] > f; j--) xs[j] = f;
      } else if (i) xs[i] = Math.max(xs[i], xs[i - 1]);
    }
    old.forEach((c, i) => {
      where.set(c.sha, { lane: l.index, x: xs[i] });
      commitX.set(`${l.index} ${c.sha}`, xs[i]);
    });
    for (const { first, last } of gather(xs)) {
      const n = last - first + 1;
      const w = Math.max(xs[last] - xs[first] + COMMIT_W, markWidth(n));
      const group = old.slice(first, last + 1);
      commits.push({ lane: l.index, x: (xs[first] + xs[last]) / 2 - w / 2, w, y: l.commitY, commits: group, merge: group.some((c) => c.parents.length > 1) });
    }
  }
  const commitMerges: CommitMerge[] = [];
  for (const mark of commits) {
    const to = lanes[mark.lane];
    for (const c of mark.commits) {
      for (const p of c.parents.slice(1)) {
        const src = sourceOf(p);
        if (!src || src.lane === to.index) continue;
        const from = lanes[src.lane];
        // A branch that went in with a curve of its own is drawn by that.
        if (merges.some((g) => g.from === from.index && g.to === to.index && g.merge.commit === c.sha)) continue;
        const toX = where.get(c.sha)!.x;
        // It leaves the other line just before it arrives, like a merged branch, or where that line ended, if it ended
        // before; never before the commit it brings in.
        const fromX = Math.max(Math.min(src.x, toX - forkW), Math.min(toX - forkW, end(from)));
        commitMerges.push({ from: from.index, to: to.index, sha: c.sha, fromX, fromY: from.railY, toX, toY: to.railY });
      }
    }
  }
  return { commits, commitMerges, commitX };
}

/** A line whose tip is `sha`, even without its commits loaded. */
function tipOf(lanes: LaneLayout[], sha: string): { lane: number; x: number } | undefined {
  const l = lanes.find((x) => x.lane.tip?.sha === sha);
  return l && { lane: l.index, x: l.state === "spine" || l.state === "current" ? l.workEnd : l.spanEnd };
}
