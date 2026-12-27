// The lines of the timeline: branches, where they leave and come back, loops for chats side by side, and
// chats that are too small to be sheets. One SVG that ignores the pointer (lib/graph `hitTest` does that).
import { memo, useId, useMemo } from "react";
import type { BlockDependency } from "../../bindings";
import { elbow, forkElbow, MARK_BAND, railCurve, SETTLED_W, TOP_PAD, type ChatLayout, type LaneLayout, type TickLayout, type TimelineLayout } from "../../lib/graph";
import { isQuarantineBranch } from "../../lib/format";
import { railVar } from "../../components/ui";
import { lineAt, snap, strokeWidth, usePixelRatio } from "../../lib/pixels";
import { inView, type TimelineView } from "./useTimeline";

/** From Now to the button that goes on with the branch. Loops end in between. */
export const TIP_X = 24;
/** Longest amber stretch: it says "after the last commit", days of it would shout. */
const LOOSE = 120;
/** A fork or merge curve that passes over more lines than this is a hairline, and quieter, until its branch is lit. */
const FAR = 2;

export const laneColor = (l: Pick<LaneLayout, "lane" | "rail">) => (isQuarantineBranch(l.lane.branch) ? "var(--color-err)" : railVar(l.rail));
export function Rails({
  layout,
  drawn,
  ticks,
  view,
  lit,
  family,
  height,
  composer,
}: {
  layout: TimelineLayout;
  drawn: LaneLayout[];
  ticks: TickLayout[];
  view: TimelineView;
  lit: number | null;
  /** Branches that belong to the selected one; the others step back. */
  family: ReadonlySet<number> | null;
  height: number;
  /** A new branch is being named in the message bar: a stub of it leaves the branch at Now. */
  composer: { lane: LaneLayout; fork: boolean } | null;
}) {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const r = usePixelRatio();
  const { lanes, nowX } = layout;
  const spine = lanes[0];
  const byId = layout.model.deps.length ? new Map(layout.chats.map((c) => [c.block.id, c])) : null;
  const hair = { strokeWidth: strokeWidth(1, r) };
  const railY = (l: LaneLayout) => lineAt(l.railY, railWidth(layout), r);

  const rails = useMemo(() => [...drawn].reverse().map((l) => ({ l, shape: railShape(layout, l, r) })), [layout, drawn, r]);

  return (
    <svg className="pointer-events-none absolute top-0 left-0 overflow-visible" width={layout.width} style={{ height: "100%", minHeight: height }} aria-hidden>
      <defs>
        {["muted", "warn"].map((c) => (
          <marker key={c} id={`${uid}-${c}`} viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="5" markerHeight="5" orient="auto">
            <path d="M0,0.5 L7,4 L0,7.5 z" fill={`var(--color-${c})`} />
          </marker>
        ))}
      </defs>

      {ticks.map((t) => {
        const x = lineAt(t.x, 1, r);
        return t.x ? <line key={t.from} x1={x} x2={x} y1={0} y2="100%" stroke="var(--color-line-soft)" {...hair} /> : null;
      })}
      <line x1={lineAt(nowX, 1, r)} x2={lineAt(nowX, 1, r)} y1={0} y2="100%" stroke="var(--color-fg)" strokeOpacity={0.12} {...hair} />

      {/* Twigs: branches without a line of their own, at the time of their last commit */}
      {layout.marks.map((m) =>
        inView({ left: m.x, right: m.x }, view) ? (
          <path
            key={m.x}
            data-testid="twig"
            d={elbow({ x0: m.x - 22, y0: railY(spine), vx: lineAt(m.x - 11, 1, r), y1: TOP_PAD + MARK_BAND - 14, r2: 11, x1: m.x })}
            fill="none"
            stroke="var(--color-ghost)"
            strokeOpacity={0.6}
          />
        ) : null,
      )}

      {/* The spine is drawn last, on top of what leaves it */}
      {rails.map(({ l, shape }) => (
        <Rail key={l.lane.branch} {...shape} lit={lit === l.index} dim={!!family && !family.has(l.index)} />
      ))}

      {/* Commits hang off their line: a hairline from the rail to each mark, so they read as stops of that branch */}
      {layout.commits.map((m) => {
        if (!inView({ left: m.x, right: m.x + m.w }, view, 40)) return null;
        const l = lanes[m.lane];
        const x = lineAt(m.x + m.w / 2, 1, r);
        return (
          <line
            key={`${l.lane.branch} ${m.commits[0].sha}`}
            data-testid="commit-stem"
            x1={x}
            x2={x}
            y1={l.railY}
            y2={snap(m.y - (l.band - 2) / 2, r)}
            stroke={laneColor(l)}
            strokeOpacity={family && !family.has(m.lane) ? 0.15 : 0.45}
            {...hair}
          />
        );
      })}

      {/* A branch went into another: a curve out of its line, which goes on, to a stop on the one that took it */}
      {layout.merges.map((g, i) => {
        if (!inView({ left: g.x, right: g.toX }, view)) return null;
        const from = lanes[g.from];
        const w = railWidth(layout);
        const stop = snap(layout.chatH < 14 ? 4 : 6, r);
        const color = `color-mix(in oklab, ${laneColor(from)} 70%, var(--color-ghost))`;
        const dim = !!family && !family.has(g.from) && !family.has(g.to);
        const on = lit === g.from || lit === g.to;
        const far = g.crosses > FAR && !on;
        return (
          <g key={`${g.merge.base}-${g.merge.commit}-${g.from}-${i}`} data-testid="merge-edge" opacity={dim ? 0.25 : on ? 1 : 0.85}>
            <path d={between(g.x, g.fromY, g.toX, g.toY, layout.bend, w, r)} fill="none" stroke={lit === g.from ? laneColor(from) : color} strokeWidth={far ? strokeWidth(1, r) : strokeWidth(w, r)} strokeOpacity={far ? 0.5 : 1} />
            <rect x={snap(g.toX - stop / 2, r)} y={snap(lineAt(g.toY, w, r) - stop / 2, r)} width={stop} height={stop} rx={1.5} fill={color} />
          </g>
        );
      })}

      {/* Merge commits that brought in another line: from where that line was, like a merged branch */}
      {layout.commitMerges.map((m) => {
        if (!inView({ left: m.fromX, right: m.toX }, view)) return null;
        const from = lanes[m.from];
        const w = railWidth(layout);
        const stop = snap(layout.chatH < 14 ? 4 : 6, r);
        const color = `color-mix(in oklab, ${laneColor(from)} 55%, var(--color-ghost))`;
        const dim = !!family && !family.has(m.from) && !family.has(m.to);
        return (
          <g key={`${m.sha}-${m.from}`} data-testid="commit-merge" opacity={dim ? 0.25 : lit === m.from || lit === m.to ? 1 : 0.85}>
            <path d={between(m.fromX, m.fromY, m.toX, m.toY, layout.bend, w, r)} fill="none" stroke={lit === m.from ? laneColor(from) : color} strokeWidth={strokeWidth(w, r)} />
            <rect x={snap(m.toX - stop / 2, r)} y={snap(lineAt(m.toY, w, r) - stop / 2, r)} width={stop} height={stop} rx={1.5} fill={color} />
          </g>
        );
      })}

      {byId
        ? layout.model.deps.map((d) => {
            const a = byId.get(d.parent_block_id)!;
            const b = byId.get(d.child_block_id)!;
            return a.sheet && b.sheet && inView({ left: a.x, right: b.x + b.w }, view) ? <Waits key={`${a.block.id}-${b.block.id}`} dep={d} a={a} b={b} half={layout.chatH / 2} marker={uid} /> : null;
          })
        : null}

      {composer?.fork ? (
        <path
          data-testid="fork-preview"
          className="animate-fade-in"
          d={elbow({ x0: nowX + TIP_X - 8, y0: railY(composer.lane), vx: lineAt(nowX + TIP_X + 3, 2, r), y1: railY(composer.lane) + 22, r2: 11, x1: nowX + TIP_X + 32 })}
          stroke={laneColor(composer.lane)}
          strokeOpacity={0.5}
          strokeWidth={strokeWidth(2, r)}
          fill="none"
        />
      ) : null}
    </svg>
  );
}

type MarkKind = "plain" | "warn" | "err" | "settled";

/** From one rail to another, leaving at `x0` and arriving at `x1`: two bends of `bend`, the straight part on screen pixels. */
function between(x0: number, y0: number, x1: number, y1: number, bend: number, width: number, r: number): string {
  const vx = lineAt(x0 + Math.min(bend, (x1 - x0) / 2), width, r);
  return elbow({ x0, y0: lineAt(y0, width, r), vx, y1: lineAt(y1, width, r), r2: Math.max(0, Math.min(bend, x1 - vx)), x1 });
}

const railWidth = (layout: TimelineLayout) => (layout.chatH < 14 ? 1.5 : 2);

/** A branch as plain values, so that its line is drawn again only when it looks different. Straight lines and
 *  the edges of marks are on screen pixels (`r` per CSS pixel); curves end where the lines are. */
function railShape(layout: TimelineLayout, l: LaneLayout, r: number) {
  const { forkW, loopW, nowX, chatH, bend } = layout;
  const width = railWidth(layout);
  const Y = (v: number) => lineAt(v, width, r);
  const y = Y(l.railY);
  const open = l.state === "spine" || l.state === "current";
  const dirty = !!l.lane.dirty?.files;
  const tip = nowX + TIP_X;
  const stop = snap(chatH < 14 ? 4 : 6, r);
  const marks: Record<MarkKind, string> = { plain: "", warn: "", err: "", settled: "" };
  const h = Math.min(10, chatH);
  const settledStroke = strokeWidth(chatH >= 20 ? 1.5 : 1, r);
  /** A rectangle with its edges between screen pixels, at least one pixel wide and high. `inset`: half of its
   *  outline, which is then drawn on whole pixels too. Softly rounded when large enough to read. */
  const box = (x: number, cy: number, w: number, bh: number, inset = 0) => {
    const left = snap(x, r) + inset;
    const top = snap(Y(cy) - bh / 2, r) + inset;
    const wide = Math.max(1 / r, snap(x + w, r) - snap(x, r)) - 2 * inset;
    const high = Math.max(1 / r, snap(bh, r)) - 2 * inset;
    const rad = wide >= 3 && high >= 3 ? Math.min(2.5, wide / 2, high / 2) : 0;
    if (!rad) return `M${left},${top}h${wide}v${high}h${-wide}z`;
    const iw = wide - 2 * rad;
    const ih = high - 2 * rad;
    return `M${left + rad},${top}h${iw}a${rad},${rad} 0 0 1 ${rad},${rad}v${ih}a${rad},${rad} 0 0 1 ${-rad},${rad}h${-iw}a${rad},${rad} 0 0 1 ${-rad},${-rad}v${-ih}a${rad},${rad} 0 0 1 ${rad},${-rad}z`;
  };
  for (const i of l.chats) {
    const c = layout.chats[i];
    // A subagent is a mark even while it works, a solid one; finished or settled ones are hollow.
    const hollow = c.compact && !c.live;
    if (c.sheet && !c.compact) continue;
    const kind: MarkKind = c.block.status === "needs_approval" || c.subs.some((b) => b.status === "needs_approval") ? "warn" : hollow ? "settled" : c.block.status === "failed" ? "err" : "plain";
    if (kind === "settled") {
      const s = Math.max(3, Math.min(h, c.w));
      marks.settled += box(c.x + (c.w - s) / 2, c.y, s, s, settledStroke / 2);
    } else marks[kind] += box(c.x, c.y, c.w, h);
  }
  return {
    branch: l.lane.branch,
    state: l.state,
    y,
    from: l.spanStart,
    workEnd: l.workEnd,
    nowX,
    color: laneColor(l),
    dirty,
    /** Where uncommitted work starts, as far as it is shown. */
    loose: dirty && open ? Math.min(nowX, Math.max(l.workEnd, nowX - LOOSE)) : l.spanEnd,
    looseTo: open ? nowX : l.spanEnd + forkW / 2,
    fork: forkPath(layout, l, width, r),
    forkFar: l.forkCrosses > FAR,
    hair: strokeWidth(1, r),
    loops: l.tracks
      .map((t) => {
        const end = t.open ? nowX : t.to;
        const [from, at, to] = [Y(t.fromY), Y(t.y), Y(t.toY)];
        const out = elbow({ x0: t.from - loopW, y0: from, vx: lineAt(t.from - loopW + bend, width, r), y1: at, r2: bend, x1: t.from });
        const back = elbow({ x0: end, y0: at, vx: lineAt(end + bend, width, r), y1: to, r2: bend, x1: t.open ? tip : t.to + loopW });
        return `${out} L${end},${at} ${back.replace("M", "L")}`;
      })
      .join(" "),
    ...marks,
    width: strokeWidth(width, r),
    stop,
    /** The stop at the end of an idle branch. */
    toX: lineAt(l.spanEnd, width, r),
    settledStroke,
    /** The outline in the page's colour keeps neighbouring chats apart, however many there are. Twice a screen
     *  pixel and under the fill, so one pixel of it shows. */
    edge: layout.zoom > 6 ? 2 / r : 0,
  };
}

/** A branch leaving its parent: from the commit it was made from, the straight part on screen pixels. */
function forkPath(layout: TimelineLayout, l: LaneLayout, width: number, r: number): string {
  const e = forkElbow(layout, l);
  if (!e) return "";
  const x0 = lineAt(e.x0, 1, r);
  return elbow({ ...e, x0, y0: lineAt(e.y0, width, r), y1: lineAt(e.y1, width, r), vx: lineAt(e.vx, width, r) });
}

const Rail = memo(function Rail(p: ReturnType<typeof railShape> & { lit: boolean; dim: boolean }) {
  const { y, nowX, color: own, dirty, stop } = p;
  const spine = p.state === "spine";
  const open = spine || p.state === "current";
  // Branches that are over keep a hint of their colour.
  const color = open ? own : `color-mix(in oklab, ${own} 55%, var(--color-ghost))`;
  const line = { fill: "none", stroke: p.lit ? own : color, strokeWidth: p.width };
  const loose = { stroke: "var(--color-warn)" };
  // Far curves cross out the lines between them; a branch that is over has even less to say there.
  const far = p.lit ? {} : { strokeWidth: p.hair, strokeOpacity: open ? 0.55 : 0.35 };
  const edge = p.edge ? { stroke: "var(--color-bg)", strokeWidth: p.edge, paintOrder: "stroke" } : {};
  return (
    <g data-testid="rail" data-branch={p.branch} opacity={p.dim ? 0.25 : p.lit ? 1 : spine ? 0.6 : 0.85}>
      {p.fork ? <path data-testid="fork" d={p.fork} {...line} {...(p.forkFar ? far : {})} /> : null}
      <line x1={p.from} x2={p.workEnd} y1={y} y2={y} {...line} />
      {open && p.workEnd < p.loose ? <line x1={p.workEnd} x2={p.loose} y1={y} y2={y} {...line} strokeOpacity={spine ? 1 : 0.4} /> : null}
      {p.loops ? <path data-testid="loops" d={p.loops} {...line} /> : null}
      {open ? <line x1={nowX} x2={nowX + TIP_X} y1={y} y2={y} {...line} {...(dirty ? loose : {})} /> : null}
      {dirty ? <line data-testid="uncommitted-tip" x1={p.loose} x2={p.looseTo} y1={y} y2={y} {...line} {...loose} /> : null}
      {p.state === "idle" ? <line x1={p.toX} x2={p.toX} y1={y - stop / 2 - 1} y2={y + stop / 2 + 1} strokeLinecap="round" {...line} /> : null}
      {/* Chats too small for a sheet, and settled ones. Solid: worth opening. Hollow: settled. */}
      {p.settled ? <path d={p.settled} fill="var(--color-bg)" stroke={color} strokeWidth={p.settledStroke} /> : null}
      {p.plain ? <path data-testid="chat-marks" d={p.plain} fill={color} {...edge} /> : null}
      {p.err ? <path d={p.err} fill="var(--color-err)" {...edge} /> : null}
      {p.warn ? <path d={p.warn} fill="var(--color-warn)" {...edge} /> : null}
    </g>
  );
});

/** From one chat to the one that waits for it. */
function Waits({ dep, a, b, half, marker }: { dep: BlockDependency; a: ChatLayout; b: ChatLayout; half: number; marker: string }) {
  const gate = dep.require_approval;
  return (
    <path
      data-testid="dep-edge"
      d={waitPath(a, b, half)}
      fill="none"
      stroke={gate ? "var(--color-warn)" : "var(--color-muted)"}
      strokeOpacity={gate ? 0.75 : 0.5}
      strokeWidth={1.25}
      markerEnd={`url(#${marker}-${gate ? "warn" : "muted"})`}
    />
  );
}

function waitPath(a: ChatLayout, b: ChatLayout, h: number): string {
  const half = (c: ChatLayout) => (c.compact ? SETTLED_W / 2 : h);
  const right = a.x + a.w;
  if (a.y === b.y) {
    if (b.x - right < 80) return `M${right + 1},${a.y} L${b.x - 1},${b.y}`;
    const x1 = right - 14;
    const x2 = b.x + 14;
    return `M${x1},${a.y + half(a)} C${x1 + 14},${a.y + half(a) + 10} ${x2 - 14},${b.y + half(b) + 10} ${x2},${b.y + half(b)}`;
  }
  if (b.x >= right + 12) return railCurve(right, a.y, b.x, b.y);
  // Overlapping in time: leave and arrive vertically.
  const down = b.y > a.y;
  const y1 = a.y + (down ? half(a) : -half(a));
  const y2 = b.y + (down ? -half(b) : half(b));
  const x1 = Math.max(a.x + 10, Math.min(right - 10, b.x - 10));
  const x2 = b.x + 14;
  const k = (y2 - y1) * 0.55;
  return `M${x1},${y1} C${x1},${y1 + k} ${x2},${y2 - k} ${x2},${y2}`;
}

