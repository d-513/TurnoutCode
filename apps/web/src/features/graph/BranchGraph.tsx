// The project timeline: a canvas you scroll through time. Branches take up room only while they live;
// what is readable depends on the moment you look at (lib/graphLayout.ts has the rules and the maths).
// Scrolling and row animation: useTimeline.ts. Names: BranchLabel.tsx. What a branch can do: branchActions.tsx.
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type { Block, BranchGraph as Graph, Node, Project } from "../../bindings";
import {
  COMPOSER_H,
  COMPOSER_W,
  dayLabel,
  FORK_W,
  inView,
  lastActivity,
  layoutGraph,
  MARK_BAND,
  NODE_H,
  railCurve,
  RULER_H,
  SETTLED_W,
  TAIL_H,
  TOP_PAD,
  type GraphLayout,
  type LaneLayout,
  type Level,
  type MarkLayout,
  type NodeLayout,
  type View,
} from "../../lib/graphLayout";
import { isQuarantineBranch, KIND_LABEL, relativeTime, STATUS_LABEL, STATUS_TONE } from "../../lib/format";
import { href, navigate } from "../../lib/router";
import { useSettled } from "../../store/settled";
import { AgentLogo } from "../../components/AgentLogo";
import { cx, Dot, railVar, toneText } from "../../components/ui";
import { IconArrowRight, IconCheck, IconPlus } from "../../components/icons";
import { BranchLabel, branchFate } from "./BranchLabel";
import { BranchPanel, type PanelScope } from "./BranchPanel";
import { useBranchActions } from "./branchActions";
import { ChatComposer } from "./ChatComposer";
import { branchNames } from "./NewChatView";
import { useRows, useTimelineScroll, useTrackOffsets } from "./useTimeline";

/** Which branch the composer is open on; bump `nonce` to re-focus it. */
export type ComposerState = { branch: string; nonce: number };

const tint = (color: string, pct: number) => `color-mix(in oklab, ${color} ${pct}%, transparent)`;
const laneColor = (l: LaneLayout) => (isQuarantineBranch(l.lane.branch) ? "var(--color-err)" : railVar(l.rail));
/** Branches that are over keep a hint of their colour. */
const quietColor = (l: LaneLayout) => `color-mix(in oklab, ${laneColor(l)} 45%, var(--color-ghost))`;

/** Statuses that get a quiet grey dot on the timeline (no green orbs). */
const CALM_STATUS = new Set<Block["status"]>(["completed", "planned", "blocked"]);
/** Below this there is no room for the message bar on the canvas; the New chat page opens instead. */
const COMPOSER_MIN_VIEW = 700;

export function BranchGraph({
  project,
  graph,
  nodes,
  hideSettled = false,
  composer: controlled,
  onComposerChange,
  branch,
  panel = false,
  onPanelChange,
  className,
}: {
  project: Project;
  graph: Graph;
  nodes: Node[];
  hideSettled?: boolean;
  /** Controlled composer state (omit to let the graph manage it). */
  composer?: ComposerState | null;
  onComposerChange?: (c: ComposerState | null) => void;
  /** Branch to open at, from the URL. */
  branch?: string;
  /** All branches panel. */
  panel?: boolean;
  onPanelChange?: (open: boolean) => void;
  className?: string;
}) {
  const [inner, setInner] = useState<ComposerState | null>(null);
  const composer = controlled !== undefined ? controlled : inner;
  const setComposer = (c: ComposerState | null) => (onComposerChange ? onComposerChange(c) : setInner(c));
  const composing = composer?.branch ?? null;
  const [fork, setFork] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [hovered, setHovered] = useState<string | null>(null);
  const [scope, setScope] = useState<PanelScope | null>(null);
  const { settled, settle, unsettle } = useSettled();
  const now = useMinute();

  const emphasised = useMemo(() => new Set([selected, composing].filter((b): b is string => !!b)), [selected, composing]);
  const tracks = useRef<Map<string, number>>(new Map());
  const [minWidth, setMinWidth] = useState(0);
  const layout = useMemo(
    () =>
      layoutGraph(graph, {
        defaultBranch: project.default_branch,
        settled,
        hideSettled,
        pinned: emphasised,
        composing,
        previous: tracks.current,
        minWidth,
        now,
      }),
    [graph, project.default_branch, settled, hideSettled, emphasised, composing, minWidth, now],
  );
  useEffect(() => {
    tracks.current = new Map(layout.lanes.map((l) => [l.lane.branch, l.track]));
  }, [layout]);

  // --- view ---------------------------------------------------------------------------------
  const onTap = (target: Element) => {
    const rail = target.closest("[data-rail]")?.getAttribute("data-rail");
    setSelected(rail && rail !== selected && rail !== project.default_branch ? rail : null);
  };
  const { scrollerRef, view, scrolling, dragging, atNow, toNow, scrollToX, panHandlers } = useTimelineScroll(layout, onTap);
  useLayoutEffect(() => setMinWidth(view.width), [view.width]);
  const { levels, heights: target } = useRows(layout, view, scrolling, emphasised);
  const pointerY = useRef<number | null>(null);
  const top = TOP_PAD + (layout.marks.length ? MARK_BAND : 0);
  const rows = useTrackOffsets(target, top, scrollerRef, pointerY);
  const railY = (l: LaneLayout) => rows.rails[l.track] ?? top;

  // --- selection ----------------------------------------------------------------------------
  const reveal = useRef<string | null>(branch ?? null);
  const show = useCallback((b: string) => {
    reveal.current = b;
    setSelected(b);
  }, []);
  useEffect(() => {
    if (branch) show(branch);
  }, [branch, show]);
  useEffect(() => {
    const i = reveal.current === null ? undefined : layout.byBranch.get(reveal.current);
    if (i === undefined || !view.width) return;
    const l = layout.lanes[i];
    reveal.current = null;
    if (l.state === "current" || l.state === "spine") toNow();
    else scrollToX(l.spanEnd, 0.6);
  });
  // Once its row has its final height, make sure the selected branch isn't above or below the fold.
  const settledRows = rows.heights.join() === target.join();
  useEffect(() => {
    const el = scrollerRef.current;
    const l = selected === null ? undefined : layout.lanes[layout.byBranch.get(selected) ?? -1];
    if (!el || !l || !settledRows || scrolling || !inView(l, view)) return;
    const y = rows.tops[l.track];
    const low = y + rows.heights[l.track] + RULER_H + 8 - el.clientHeight;
    if (y - 8 < el.scrollTop) el.scrollTo?.({ top: Math.max(0, y - 8), behavior: "smooth" });
    else if (low > el.scrollTop) el.scrollTo?.({ top: low, behavior: "smooth" });
  }, [selected, settledRows, scrolling]);

  // --- actions ------------------------------------------------------------------------------
  const newChat = (b: string) => {
    if (view.width && view.width < COMPOSER_MIN_VIEW) navigate({ name: "new-chat", projectId: project.id, branch: b });
    else setComposer({ branch: b, nonce: (composer?.nonce ?? 0) + 1 });
  };
  // An open message bar moves along to the new branch, with what was typed in it.
  const onCreated = (b: string) => {
    show(b);
    if (composer) setComposer({ branch: b, nonce: composer.nonce + 1 });
  };
  const actions = useBranchActions({ project, graph, nodes, onNewChat: newChat, onCreated });
  const nodeName = (id?: string | null) => nodes.find((n) => n.id === id)?.name;
  const branches = useMemo(() => branchNames(graph), [graph]);
  const openMark = (m: MarkLayout) => {
    if (m.lanes.length === 1) return show(m.lanes[0].branch);
    setScope({
      branches: m.lanes.map((l) => l.branch),
      label: `${m.lanes.length} quiet branches, last touched ${dayLabel(m.from, m.to, now).replace(/^(Today|Yesterday)$/, (s) => s.toLowerCase())}`,
    });
    onPanelChange?.(true);
  };

  // --- composer -------------------------------------------------------------------------------
  const anchor = composing === null ? undefined : layout.lanes[layout.byBranch.get(composing) ?? 0];
  const isFork = !!anchor && !!fork?.trim() && !layout.byBranch.has(fork);
  const ghostY = rows.bottom + 34;
  const composerY = anchor ? (isFork ? ghostY : railY(anchor)) : 0;
  const composerW = Math.min(COMPOSER_W, (view.width || COMPOSER_W + 40) - 40);
  const composerX = layout.nowX + 30;
  const width = Math.max(layout.width, anchor ? composerX + composerW + 40 : 0);
  const height = Math.max(rows.bottom + TAIL_H, anchor ? Math.max(4, composerY - COMPOSER_H / 2) + COMPOSER_H + 20 : 0);

  // --- what is near the view ------------------------------------------------------------------
  const near = (a: { left: number; right: number }) => inView(a, view, 240);
  const drawn = layout.lanes.filter((l) => near(l) && (rows.heights[l.track] ?? 0) > 0.5);
  const fateOf = (l: LaneLayout) => branchFate(l, lastActivity(l.lane));
  const canvas = { layout, levels, rows, view, hovered, selected };

  return (
    <div className={cx("flex min-h-0", className)} data-testid="branch-graph">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        <div
          ref={scrollerRef}
          role="region"
          aria-label="Branch timeline"
          tabIndex={0}
          className={cx("min-h-0 flex-1 overflow-auto overscroll-x-contain focus-visible:shadow-none", dragging ? "cursor-grabbing select-none" : "cursor-grab")}
          {...panHandlers}
          onMouseMove={(e) => {
            pointerY.current = e.clientY - e.currentTarget.getBoundingClientRect().top - RULER_H;
          }}
          onMouseLeave={() => {
            pointerY.current = null;
          }}
        >
          <div className="relative flex min-h-full flex-col" style={{ width, minWidth: "100%" }}>
            <Ruler layout={layout} />
            <div className="relative flex-1" style={{ minHeight: height }}>
              <TimelineSvg {...canvas} height={height} railY={railY} composer={anchor ? { lane: anchor, y: composerY, x: composerX, fork: isFork ? ghostY : null } : null} />

              {/* Wider than the drawn line, so a rail is easy to point at */}
              {drawn.map((l) =>
                l.state === "spine" ? null : (
                  <div
                    key={l.lane.branch}
                    data-rail={l.lane.branch}
                    aria-hidden
                    onMouseEnter={() => setHovered(l.lane.branch)}
                    onMouseLeave={() => setHovered((h) => (h === l.lane.branch ? null : h))}
                    className="absolute h-4 cursor-pointer"
                    style={{ left: l.spanStart, width: l.spanEnd - l.spanStart, top: railY(l) - 8 }}
                  />
                ),
              )}

              {layout.marks.filter((m) => near({ left: m.x, right: m.x })).map((m) => (
                <Mark key={m.lanes[0].branch} mark={m} now={now} onOpen={() => openMark(m)} />
              ))}

              {drawn.map((l) => (
                <BranchLabel
                  key={l.lane.branch}
                  project={project}
                  layout={l}
                  level={levels[l.index]}
                  color={levels[l.index] === "quiet" ? quietColor(l) : laneColor(l)}
                  top={(rows.tops[l.track] ?? top) + (levels[l.index] === "quiet" ? 0 : 2)}
                  width={(l.state === "spine" ? width : Math.min(l.right, layout.width)) - l.spanStart}
                  viewWidth={view.width}
                  fate={fateOf(l)}
                  selected={selected === l.lane.branch}
                  composing={composing === l.lane.branch}
                  hovered={hovered === l.lane.branch}
                  actions={actions}
                  nodeName={nodeName}
                  onHover={(on) => setHovered((h) => (on ? l.lane.branch : h === l.lane.branch ? null : h))}
                  onSelect={() => setSelected((s) => (s === l.lane.branch || l.state === "spine" ? null : l.lane.branch))}
                  onCompose={() => (composing === l.lane.branch ? setComposer(null) : newChat(l.lane.branch))}
                />
              ))}

              {layout.nodes.map((n) => {
                const l = layout.lanes[n.lane];
                if (!near({ left: n.x, right: n.x + n.w }) || (rows.heights[l.track] ?? 0) < 1) return null;
                const y = railY(l);
                return n.settled || levels[n.lane] === "quiet" ? (
                  <ChatDot key={n.block.id} n={n} y={y} color={levels[n.lane] === "quiet" ? quietColor(l) : laneColor(l)} onUnsettle={() => unsettle(n.block.id)} />
                ) : (
                  <ChatCard key={n.block.id} n={n} y={y} color={laneColor(l)} onSettle={() => settle(n.block.id)} />
                );
              })}

              {drawn.map((l) =>
                l.state === "current" || l.state === "spine" ? (
                  <TipButton key={l.lane.branch} lane={l} x={layout.nowX} y={railY(l)} active={composing === l.lane.branch} onClick={() => (composing === l.lane.branch ? setComposer(null) : newChat(l.lane.branch))} />
                ) : null,
              )}

              {anchor ? (
                <div data-no-pan className="absolute z-30" style={{ left: composerX, top: Math.max(4, composerY - COMPOSER_H / 2), width: composerW, height: COMPOSER_H }}>
                  <ChatComposer
                    variant="inline"
                    project={project}
                    branch={anchor.lane.branch}
                    branches={branches}
                    nodes={nodes}
                    color={laneColor(anchor)}
                    focusKey={composer?.nonce}
                    onForkChange={setFork}
                    onClose={() => setComposer(null)}
                    className="shadow-pop"
                  />
                </div>
              ) : null}
            </div>
          </div>
        </div>

        <Overview layout={layout} view={view} onJump={(x) => scrollerRef.current && (scrollerRef.current.scrollLeft = x - view.width / 2)} />

        {!atNow ? (
          <button
            type="button"
            onClick={toNow}
            className="absolute right-4 bottom-12 z-40 inline-flex h-8 animate-pop-in items-center gap-1.5 rounded-full bg-overlay px-3.5 text-xs font-medium text-fg shadow-pop transition-colors hover:bg-hover pointer-coarse:h-10"
          >
            Now
            <IconArrowRight size={13} />
          </button>
        ) : null}
      </div>

      {panel ? (
        <div className="max-lg:absolute max-lg:inset-0 max-lg:z-50 lg:w-[380px] lg:shrink-0 lg:border-l lg:border-line">
          <BranchPanel
            project={project}
            graph={graph}
            actions={actions}
            scope={scope}
            selected={selected}
            onScope={setScope}
            onShow={(b) => {
              show(b);
              if (window.matchMedia("(max-width: 1023px)").matches) onPanelChange?.(false);
            }}
            onClose={() => {
              setScope(null);
              onPanelChange?.(false);
            }}
          />
        </div>
      ) : null}
      {actions.dialogs}
    </div>
  );
}

/** The current time, once a minute: branches age and the ruler moves on while the page stays open. */
function useMinute(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(t);
  }, []);
  return now;
}

// --- ruler, rails, curves ---------------------------------------------------------------------

/** Day names stick to the left edge for as long as that day is in view. */
function Ruler({ layout }: { layout: GraphLayout }) {
  return (
    <div aria-hidden className="sticky top-0 z-40 shrink-0 border-b border-line bg-bg" style={{ height: RULER_H }}>
      {layout.hours.map((h) => (
        <span key={h.x} className="absolute top-2 -translate-x-1/2 text-[10px] leading-4 text-faint tabular-nums" style={{ left: h.x }}>
          {h.label}
        </span>
      ))}
      {layout.ticks.map((t) => (
        <span key={t.x} className="absolute inset-y-0" style={{ left: t.x, width: t.end - t.x }}>
          {t.x ? <span className="absolute bottom-0 left-0 h-2 w-px bg-line-strong" /> : null}
          <span className={cx("sticky left-2 z-10 mt-2 inline-block bg-linear-to-r from-bg from-70% to-transparent pr-8 pl-2 text-2xs leading-4 whitespace-nowrap", t.label === "Today" ? "font-medium text-fg" : "text-muted")}>{t.label}</span>
        </span>
      ))}
      <span className="absolute bottom-0 z-20 flex -translate-x-1/2 flex-col items-center" style={{ left: layout.nowX }}>
        <span className="rounded-full bg-fg px-1.5 text-[10px] leading-4 font-medium text-bg">Now</span>
        <span className="h-1.5 w-px bg-fg" />
      </span>
    </div>
  );
}

function TimelineSvg({
  layout,
  levels,
  rows,
  view,
  hovered,
  selected,
  height,
  railY,
  composer,
}: {
  layout: GraphLayout;
  levels: Level[];
  rows: { heights: number[] };
  view: View;
  hovered: string | null;
  selected: string | null;
  height: number;
  railY: (l: LaneLayout) => number;
  composer: { lane: LaneLayout; x: number; y: number; fork: number | null } | null;
}) {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const { lanes, nowX } = layout;
  const shown = (l: LaneLayout) => (rows.heights[l.track] ?? 0) > 0.5 && inView(l, view, 240);
  const spine = lanes[0];
  const placed = new Map(layout.nodes.map((n) => [n.block.id, n]));

  return (
    <svg className="pointer-events-none absolute top-0 left-0 overflow-visible" width={layout.width} style={{ height: "100%", minHeight: height }} aria-hidden>
      <defs>
        <linearGradient id={`${uid}-spine`} gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="180" y2="0">
          <stop offset="0" stopColor={railVar(0)} stopOpacity="0.1" />
          <stop offset="1" stopColor={railVar(0)} stopOpacity="0.5" />
        </linearGradient>
        <marker id={`${uid}-arrow`} viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="5" markerHeight="5" orient="auto">
          <path d="M0,0.5 L7,4 L0,7.5 z" fill="var(--color-muted)" />
        </marker>
        <marker id={`${uid}-gate`} viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="5" markerHeight="5" orient="auto">
          <path d="M0,0.5 L7,4 L0,7.5 z" fill="var(--color-warn)" />
        </marker>
      </defs>

      {layout.ticks.map((t) => (t.x ? <line key={t.x} x1={t.x} x2={t.x} y1={0} y2="100%" stroke="var(--color-line-soft)" /> : null))}
      <line x1={nowX} x2={nowX} y1={0} y2="100%" stroke="var(--color-fg)" strokeOpacity={0.16} />

      {/* Twigs: branches without a track, at the time of their last commit */}
      {layout.marks.map((m) => (
        <path key={m.x} data-testid="twig" d={railCurve(m.x - 22, railY(spine), m.x, TOP_PAD + 10)} fill="none" stroke="var(--color-ghost)" strokeOpacity={0.7} strokeWidth={1} />
      ))}

      {[...lanes].reverse().map((l) => {
        if (!shown(l)) return null;
        const y = railY(l);
        const quiet = levels[l.index] === "quiet";
        const lit = hovered === l.lane.branch || selected === l.lane.branch;
        const isSpine = l.state === "spine";
        const recovered = isQuarantineBranch(l.lane.branch);
        const line = {
          fill: "none",
          stroke: isSpine ? `url(#${uid}-spine)` : quiet && !lit ? quietColor(l) : laneColor(l),
          strokeWidth: quiet ? 1.25 : 2,
          strokeOpacity: lit || isSpine ? 1 : quiet ? 0.75 : 0.75,
          strokeDasharray: recovered ? "3 4" : undefined,
          strokeLinecap: "round" as const,
        };
        const dirty = !!l.lane.dirty?.files;
        const end = l.state === "current" || isSpine ? nowX : l.spanEnd;
        // The dashed stretch says "after the last commit"; days of it would shout.
        const loose = dirty ? Math.max(l.workEnd, end - 120) : end;
        const parent = l.parent === null ? null : lanes[l.parent];
        const into = l.mergeTo === null ? null : lanes[l.mergeTo];
        return (
          <g key={l.lane.branch} data-testid="rail" data-branch={l.lane.branch}>
            {parent ? (
              <>
                <path data-testid="fork" d={railCurve(l.spanStart - FORK_W, railY(parent), l.spanStart, y)} {...line} />
                <circle cx={l.spanStart - FORK_W} cy={railY(parent)} r={quiet ? 2 : 3} fill="var(--color-bg)" stroke={line.stroke} strokeWidth={1.5} />
              </>
            ) : null}
            <line x1={l.spanStart} x2={isSpine ? loose : l.workEnd} y1={y} y2={y} {...line} />
            {!isSpine && l.workEnd < loose ? <line x1={l.workEnd} x2={loose} y1={y} y2={y} {...line} strokeOpacity={0.3} /> : null}
            {dirty ? (
                <line data-testid="uncommitted-tip" x1={loose} x2={end} y1={y} y2={y} stroke="var(--color-warn)" strokeWidth={quiet ? 1.5 : 2} strokeDasharray="5 5" />
            ) : null}
            {into ? (
              <>
                <path data-testid="merge-edge" d={railCurve(l.spanEnd, y, l.spanEnd + FORK_W, railY(into))} {...line} />
                <circle cx={l.spanEnd + FORK_W} cy={railY(into)} r={quiet ? 2.5 : 3.5} fill="var(--color-bg)" stroke={line.stroke} strokeWidth={1.5} />
              </>
            ) : null}
            {l.state === "idle" ? (
              <circle
                cx={l.spanEnd + 4}
                cy={y}
                r={dirty ? 4.5 : 2.5}
                fill="var(--color-bg)"
                stroke={dirty ? "var(--color-warn)" : line.stroke}
                strokeWidth={1.5}
                strokeDasharray={dirty ? "2.4 2.3" : undefined}
              />
            ) : null}
          </g>
        );
      })}

      {/* A chat that has to wait for another one */}
      {layout.deps.map((d) => {
        const a = placed.get(d.parent_block_id);
        const b = placed.get(d.child_block_id);
        if (!a || !b) return null;
        const la = lanes[a.lane];
        const lb = lanes[b.lane];
        if (levels[a.lane] === "quiet" || levels[b.lane] === "quiet" || !shown(la) || !shown(lb)) return null;
        const gate = d.require_approval;
        return (
          <path
            key={`${d.parent_block_id}-${d.child_block_id}`}
            data-testid="dep-edge"
            d={waitPath(a, railY(la), b, railY(lb))}
            fill="none"
            stroke={gate ? "var(--color-warn)" : "var(--color-muted)"}
            strokeOpacity={gate ? 0.75 : 0.5}
            strokeDasharray={gate ? "4 3" : "2 3"}
            strokeWidth={1.25}
            markerEnd={`url(#${uid}-${gate ? "gate" : "arrow"})`}
          />
        );
      })}

      {composer ? (
        <g className="animate-fade-in" stroke={laneColor(composer.lane)} strokeOpacity={0.8} strokeDasharray="4 4" strokeWidth={2} fill="none">
          {composer.fork !== null ? <path data-testid="fork-preview" d={railCurve(nowX - FORK_W, railY(composer.lane), nowX + 12, composer.fork)} /> : null}
          <line x1={nowX + 12} x2={composer.x} y1={composer.y} y2={composer.y} />
        </g>
      ) : null}
    </svg>
  );
}

/** From one chat to the one waiting for it. */
function waitPath(a: NodeLayout, ay: number, b: NodeLayout, by: number): string {
  const half = (n: NodeLayout) => (n.settled ? SETTLED_W : NODE_H) / 2;
  const right = a.x + a.w;
  if (a.lane === b.lane) {
    if (b.x - right < 80) return `M${right + 1},${ay} L${b.x - 1},${by}`;
    const x1 = right - 14;
    const x2 = b.x + 14;
    return `M${x1},${ay + half(a)} C${x1 + 14},${ay + half(a) + 10} ${x2 - 14},${by + half(b) + 10} ${x2},${by + half(b)}`;
  }
  if (b.x >= right + 12) return railCurve(right, ay, b.x, by);
  // Overlapping in time: leave and arrive vertically.
  const down = by > ay;
  const y1 = ay + (down ? half(a) : -half(a));
  const y2 = by + (down ? -half(b) : half(b));
  const x1 = a.x + a.w / 2;
  const x2 = b.x + b.w / 2;
  const k = (y2 - y1) * 0.55;
  return `M${x1},${y1} C${x1},${y1 + k} ${x2},${y2 - k} ${x2},${y2}`;
}

// --- on the canvas ----------------------------------------------------------------------------

function Mark({ mark: m, now, onOpen }: { mark: MarkLayout; now: number; onOpen: () => void }) {
  const n = m.lanes.length;
  const when = dayLabel(m.from, m.to, now);
  const label = n === 1 ? `${m.lanes[0].branch}, last touched ${when}` : `${n} quiet branches, last touched ${when}`;
  return (
    <button
      type="button"
      data-testid="mark"
      aria-label={label}
      title={n === 1 ? label : `${label}\n${m.lanes.slice(0, 6).map((l) => l.branch).join("\n")}${n > 6 ? `\nand ${n - 6} more` : ""}`}
      onClick={onOpen}
      className="absolute z-20 grid h-6 min-w-6 -translate-x-1/2 place-items-center rounded-full text-[10px] text-faint tabular-nums transition-colors hover:text-fg"
      style={{ left: m.x, top: TOP_PAD - 2 }}
    >
      <span className={cx("grid place-items-center rounded-full bg-raised ring-1 ring-line-strong ring-inset", n === 1 ? "size-2" : "h-4 min-w-4 px-1")}>{n === 1 ? null : n}</span>
    </button>
  );
}

function ChatCard({ n, y, color, onSettle }: { n: NodeLayout; y: number; color: string; onSettle: () => void }) {
  const b = n.block;
  const tone = STATUS_TONE[b.status];
  const waiting = b.status === "needs_approval";
  const card = n.weight === "card";
  const box: CSSProperties = { left: n.x, top: y - NODE_H / 2, width: n.w, height: NODE_H };
  const ring = waiting
    ? `inset 2px 0 0 0 var(--color-warn), 0 0 0 1px ${tint("var(--color-warn)", 45)}`
    : `inset 2px 0 0 0 ${color}, var(--shadow-card)`;

  return (
    <div className="group/node absolute z-10 animate-fade-in" style={box}>
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        aria-label={`${b.title} — ${STATUS_LABEL[b.status]}`}
        title={b.title}
        data-weight={n.weight}
        data-testid="session"
        className={cx(
          "flex h-full items-center gap-2 rounded-lg pr-2.5 pl-2.5 ring-1 ring-inset transition-[background-color,box-shadow] duration-150",
          "hover:bg-overlay focus-visible:ring-accent/70",
          card ? "bg-overlay ring-line-strong" : "bg-raised ring-line hover:ring-line-strong",
        )}
        style={{ boxShadow: ring }}
      >
        {/* Calm dot for settled-ish states; colour is reserved for running / attention. */}
        <Dot tone={CALM_STATUS.has(b.status) ? "muted" : tone} pulse={b.status === "running"} className={cx("size-1.5", CALM_STATUS.has(b.status) && "opacity-60")} />
        <span className="min-w-0 flex-1">
          <span className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-[12.5px] leading-4 font-medium text-fg">{b.title}</span>
            {b.kind !== "chat" ? (
              <span
                data-testid="kind-tag"
                className="inline-flex h-3.5 shrink-0 items-center rounded-[4px] px-1 text-[9.5px] leading-none font-medium text-muted ring-1 ring-line-strong ring-inset"
              >
                {KIND_LABEL[b.kind]}
              </span>
            ) : null}
          </span>
          <span className="mt-0.5 flex min-w-0 items-center gap-1.5 overflow-hidden text-2xs leading-3.5 whitespace-nowrap text-faint">
            {b.status !== "completed" ? <span className={cx("shrink-0", toneText(tone))}>{STATUS_LABEL[b.status]}</span> : null}
            {b.files_changed > 0 ? (
              <span className="shrink-0 font-mono tabular-nums">
                <span className="text-ok/60">+{b.lines_added}</span> <span className="text-err/60">−{b.lines_deleted}</span>
              </span>
            ) : (
              <AgentLogo agent={b.harness} size={12} title />
            )}
            <span aria-hidden className="text-ghost">·</span>
            <time className="shrink-0 tabular-nums" dateTime={new Date(b.updated_at).toISOString()}>
              {relativeTime(b.updated_at).replace(/ ago$/, "")}
            </time>
          </span>
        </span>
      </a>
      <button
        type="button"
        aria-label="Settle chat"
        title="Settle chat"
        onClick={onSettle}
        className="absolute -top-2 -right-2 grid size-5 place-items-center rounded-full bg-overlay text-muted opacity-0 shadow-pop transition-[opacity,color] duration-150 group-hover/node:opacity-100 hover:text-ok focus-visible:opacity-100 [@media(hover:none)]:hidden"
      >
        <IconCheck size={11} />
      </button>
    </div>
  );
}

/** A settled chat, or any chat on a quiet branch. Its title shows on hover and focus. */
function ChatDot({ n, y, color, onUnsettle }: { n: NodeLayout; y: number; color: string; onUnsettle: () => void }) {
  const b = n.block;
  const tone = STATUS_TONE[b.status];
  return (
    <div className="group/node absolute z-10 hover:z-40 focus-within:z-40" style={{ left: n.x, top: y - SETTLED_W / 2, width: SETTLED_W, height: SETTLED_W }}>
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        aria-label={`${b.title} — ${n.settled ? "Settled" : STATUS_LABEL[b.status]}`}
        data-weight={n.weight}
        data-settled={n.settled || undefined}
        data-testid="session"
        className="grid size-full place-items-center rounded-full transition-transform duration-150 hover:scale-125"
      >
        <span
          className={cx("size-[9px] rounded-full", n.settled && "bg-bg")}
          style={n.settled ? { boxShadow: `0 0 0 2px var(--color-bg), inset 0 0 0 1.5px ${tint(color, 60)}` } : { background: CALM_STATUS.has(b.status) ? color : `var(--color-${tone})`, boxShadow: "0 0 0 2px var(--color-bg)" }}
        />
      </a>
      <div className="pointer-events-none absolute top-full left-1/2 mt-1.5 flex -translate-x-1/2 items-center gap-2 rounded-md bg-overlay py-1 pr-1.5 pl-2 text-2xs whitespace-nowrap opacity-0 shadow-pop transition-opacity duration-150 group-focus-within/node:pointer-events-auto group-focus-within/node:opacity-100 group-hover/node:pointer-events-auto group-hover/node:opacity-100">
        <span className="max-w-56 truncate text-fg">{b.title}</span>
        <span className="text-faint">{relativeTime(b.updated_at)}</span>
        {n.settled ? (
          <button type="button" onClick={onUnsettle} className="rounded px-1.5 py-0.5 text-muted ring-1 ring-line ring-inset hover:text-fg">
            Unsettle
          </button>
        ) : null}
      </div>
    </div>
  );
}

/** Where the branch is now. Open and dashed when there is work after the last commit. */
function TipButton({ lane: l, x, y, active, onClick }: { lane: LaneLayout; x: number; y: number; active: boolean; onClick: () => void }) {
  const dirty = !!l.lane.dirty?.files;
  const color = dirty ? "var(--color-warn)" : laneColor(l);
  return (
    <button
      type="button"
      aria-label={`Add a chat at the tip of ${l.lane.branch}`}
      title={`New chat on ${l.lane.branch}`}
      aria-expanded={active}
      onClick={onClick}
      className="absolute z-10 grid size-6 place-items-center rounded-full border-[1.5px] transition-transform duration-150 hover:scale-110"
      style={{
        left: x - 12,
        top: y - 12,
        color: active ? "var(--color-bg)" : color,
        background: active ? color : "var(--color-bg)",
        borderColor: color,
        borderStyle: dirty ? "dashed" : "solid",
        boxShadow: "0 0 0 3px var(--color-bg)",
      }}
    >
      <IconPlus size={12} />
    </button>
  );
}

// --- the whole timeline at a glance -------------------------------------------------------------

/** All of the project's time in one strip. Drag the window to move through it. */
function Overview({ layout, view, onJump }: { layout: GraphLayout; view: View; onJump: (x: number) => void }) {
  if (!view.width || layout.width < view.width * 1.5) return null;
  const k = view.width / layout.width;
  const step = Math.min(3, 20 / Math.max(1, layout.tracks));
  const jump = (e: React.PointerEvent<SVGSVGElement>) => onJump((e.clientX - e.currentTarget.getBoundingClientRect().left) / k);
  return (
    <svg
      aria-hidden
      data-testid="overview"
      width={view.width}
      height={32}
      className="shrink-0 cursor-ew-resize touch-none border-t border-line bg-bg"
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture?.(e.pointerId);
        jump(e);
      }}
      onPointerMove={(e) => e.buttons & 1 && jump(e)}
    >
      <rect x={view.left * k} y={0} width={Math.max(12, view.width * k)} height={32} fill="white" fillOpacity={0.06} />
      <line x1={view.left * k + 0.5} x2={view.left * k + 0.5} y1={0} y2={32} stroke="var(--color-line-strong)" />
      <line x1={(view.left + view.width) * k - 0.5} x2={(view.left + view.width) * k - 0.5} y1={0} y2={32} stroke="var(--color-line-strong)" />
      {layout.marks.map((m) => (
        <circle key={m.x} cx={m.x * k} cy={4} r={m.lanes.length > 5 ? 1.5 : 1} fill="var(--color-ghost)" />
      ))}
      {layout.lanes.map((l) => (
        <line
          key={l.lane.branch}
          x1={l.spanStart * k}
          x2={Math.max(l.spanStart * k + 1, Math.min(l.spanEnd, layout.nowX) * k)}
          y1={9 + l.track * step}
          y2={9 + l.track * step}
          stroke={l.state === "idle" || l.state === "merged" ? quietColor(l) : laneColor(l)}
          strokeOpacity={0.8}
          strokeWidth={Math.min(1.5, step)}
        />
      ))}
    </svg>
  );
}
