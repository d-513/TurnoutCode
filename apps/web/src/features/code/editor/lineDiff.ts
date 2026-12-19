// Diffs for the Code page: lines first, then the characters inside each changed run of lines.
// @codemirror/merge diffs characters over the whole text and, past its scan limit, gives up into one
// crude change: a long file with many small edits came out as a single block from the first edit to
// the last. Diffing lines (one character per distinct line) stays cheap at any length.
import { Change, diff, type DiffConfig } from "@codemirror/merge";

/** Changed runs whose two sides together are longer than this are marked whole, not per character. */
const REFINE = 20000;
/** Characters of the private use areas and the rest of the BMP that are not surrogates. */
const MAX_LINES = 0xffff - 0x800;

function lines(text: string): number[] {
  const starts = [0];
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) starts.push(i + 1);
  return starts;
}

const code = (id: number) => String.fromCharCode(id < 0xd800 ? id : id + 0x800);

/** Same shape as `diff` from @codemirror/merge, for `DiffConfig.override`. */
export function lineDiff(a: string, b: string, config: Omit<DiffConfig, "override"> = {}): readonly Change[] {
  const startsA = lines(a);
  const startsB = lines(b);
  const ids = new Map<string, string>();
  const encode = (text: string, starts: number[]) => {
    let out = "";
    for (let i = 0; i < starts.length; i++) {
      const line = text.slice(starts[i], i + 1 < starts.length ? starts[i + 1] : text.length);
      let c = ids.get(line);
      if (c === undefined) {
        if (ids.size >= MAX_LINES) return null;
        ids.set(line, (c = code(ids.size)));
      }
      out += c;
    }
    return out;
  };
  const la = encode(a, startsA);
  const lb = la === null ? null : encode(b, startsB);
  if (la === null || lb === null) return diff(a, b, config);

  const at = (starts: number[], text: string, line: number) => (line < starts.length ? starts[line] : text.length);
  const out: Change[] = [];
  for (const c of patience(la, lb, config)) {
    const fromA = at(startsA, a, c.fromA);
    const toA = at(startsA, a, c.toA);
    const fromB = at(startsB, b, c.fromB);
    const toB = at(startsB, b, c.toB);
    if (fromA === toA || fromB === toB || toA - fromA + toB - fromB > REFINE) {
      out.push(new Change(fromA, toA, fromB, toB));
      continue;
    }
    for (const d of diff(a.slice(fromA, toA), b.slice(fromB, toB), config)) out.push(new Change(fromA + d.fromA, fromA + d.toA, fromB + d.fromB, fromB + d.toB));
  }
  return out;
}

/** Lines that are in both texts once tie them together (the longest run of them in the same order);
 * only what lies between two such lines is diffed, which keeps each diff small. */
function patience(a: string, b: string, config: Omit<DiffConfig, "override">): Change[] {
  const count = new Map<string, number>();
  for (const c of a) count.set(c, (count.get(c) ?? 0) + 1);
  const inB = new Map<string, number>();
  for (let i = 0; i < b.length; i++) {
    const c = b[i];
    if (count.get(c) === 1) inB.set(c, inB.has(c) ? -1 : i);
  }
  // Longest increasing run of positions in `b`, in the order of `a`.
  const pairs: [number, number][] = [];
  for (let i = 0; i < a.length; i++) {
    const j = inB.get(a[i]);
    if (j !== undefined && j >= 0) pairs.push([i, j]);
  }
  const tails: number[] = [];
  const before = new Array<number>(pairs.length);
  for (let k = 0; k < pairs.length; k++) {
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (pairs[tails[mid]][1] < pairs[k][1]) lo = mid + 1;
      else hi = mid;
    }
    before[k] = lo ? tails[lo - 1] : -1;
    tails[lo] = k;
  }
  const anchors: [number, number][] = [];
  for (let k = tails.length ? tails[tails.length - 1] : -1; k >= 0; k = before[k]) anchors.push(pairs[k]);
  anchors.reverse();
  anchors.push([a.length, b.length]);

  // A line is one character here, so there is no need for the scan limit meant for characters.
  const lines = { timeout: config.timeout && config.timeout * 4 };
  const out: Change[] = [];
  let fromA = 0;
  let fromB = 0;
  for (const [toA, toB] of anchors) {
    if (toA > fromA && toB > fromB) {
      for (const d of diff(a.slice(fromA, toA), b.slice(fromB, toB), lines)) out.push(new Change(fromA + d.fromA, fromA + d.toA, fromB + d.fromB, fromB + d.toB));
    } else if (toA > fromA || toB > fromB) out.push(new Change(fromA, toA, fromB, toB));
    fromA = toA + 1;
    fromB = toB + 1;
  }
  return out;
}

/** A diff configuration that diffs by lines. */
export const byLines = (config: Omit<DiffConfig, "override">): DiffConfig => ({ ...config, override: (a, b) => lineDiff(a, b, config) });
