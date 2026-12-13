// Branch Timeline: a horizontal, scrollable git-network canvas. Time runs left → right, every
// branch is a horizontal track with a sticky header on the left, forks and merge-backs are
// smooth Bézier S-curves, and chats sit on their branch's rail at their point in time.
// Layout math lives in lib/graphLayout.ts. OWNER: W5 (Team 2).
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import type { Block, BranchGraph as Graph, BranchLane, Node, Project } from "../../bindings";
import { FORK_W, isMerged, layoutGraph, RULER_H, TRACK_H, type GraphLayout, type LaneLayout, type NodeLayout } from "../../lib/graphLayout";
import { harnessLabel, isQuarantineBranch, KIND_LABEL, relativeTime, STATUS_LABEL, STATUS_TONE } from "../../lib/format";
import { href, navigate } from "../../lib/router";
import { blockAction, forceUnlock, prAction, pushBranch } from "../../store/app";
import { useSettled } from "../../store/settled";
import { Button, cx, Dot, Menu, Modal, railVar, toneText, type MenuItem } from "../../components/ui";
import { BehindBadge, LeaseBadge, PrBadge, QuarantineBadge } from "../../components/status";
import { IconArrowDown, IconArrowRight, IconArrowUp, IconBranch, IconCheck, IconCode, IconMerge, IconPlus, IconPR, IconRebase, IconUnlock } from "../../components/icons";
import { PrActions, prCandidate } from "../projects/PrActions";
import { ChatComposer } from "./ChatComposer";
import { MergeDialog } from "./MergeDialog";
import { branchNames } from "./NewChatView";

/** Which branch the composer is open on; bump `nonce` to re-focus it. */
export type ComposerState = { branch: string; nonce: number };

/** `color-mix` tint of a rail colour (for pills and soft fills). */
const tint = (color: string, pct: number) => `color-mix(in oklab, ${color} ${pct}%, transparent)`;
const laneColor = (l: LaneLayout) => (isQuarantineBranch(l.lane.branch) ? "var(--color-err)" : railVar(l.rail));

/** Statuses that get a quiet grey dot on the timeline (no green orbs). */
const CALM_STATUS = new Set<Block["status"]>(["completed", "planned", "blocked"]);

/** Sticky header column width (CSS; the canvas coordinates don't depend on it). */
const HEADER_COL = "w-[152px] sm:w-[236px]";
/** Things that should never start a drag-pan. */
const NO_PAN = "a,button,input,textarea,select,label,form,[role=dialog],[data-no-pan]";

export function BranchGraph({
  project,
  graph,
  nodes,
  hideSettled = false,
  collapseDots = false,
  composer: controlled,
  onComposerChange,
  className,
}: {
  project: Project;
  graph: Graph;
  nodes: Node[];
  /** Remove settled chats from the canvas (otherwise they show as quiet dots). */
  hideSettled?: boolean;
  /** Remove unconnected quiet (micro-dot) chats. */
  collapseDots?: boolean;
  /** Controlled composer state (omit to let the graph manage it). */
  composer?: ComposerState | null;
  onComposerChange?: (c: ComposerState | null) => void;
  className?: string;
}) {
  const [inner, setInner] = useState<ComposerState | null>(null);
  const composer = controlled !== undefined ? controlled : inner;
  const setComposer = (c: ComposerState | null) => (onComposerChange ? onComposerChange(c) : setInner(c));
  const [fork, setFork] = useState<string | null>(null);
  const composerBranch = composer?.branch ?? null;
  const { settled, settle, unsettle } = useSettled();
  const [unlocking, setUnlocking] = useState<BranchLane | null>(null);
  const [merging, setMerging] = useState<{ head: string; base: string } | null>(null);

  const layout = useMemo(
    () =>
      layoutGraph(graph, {
        defaultBranch: project.default_branch,
        settled,
        hideSettled,
        collapseDots,
        composer: composerBranch ? { branch: composerBranch, fork } : null,
      }),
    [graph, project.default_branch, settled, hideSettled, collapseDots, composerBranch, fork],
  );
  const nodeName = (id?: string | null) => nodes.find((n) => n.id === id)?.name;
  const branches = useMemo(() => branchNames(graph), [graph]);
  // `branches` is what the repository really has; a lane whose first chat hasn't started yet isn't there.
  const inRepo = useMemo(() => new Set(graph.branches ?? branches), [graph, branches]);
  const mergeCandidate = [...inRepo].find((b) => b !== project.default_branch) ?? "";
  const toggleComposer = (branch: string) =>
    setComposer(composer?.branch === branch ? null : { branch, nonce: (composer?.nonce ?? 0) + 1 });

  const { scrollerRef, atEnd, dragging, toLatest, panHandlers } = useTimelineScroll(layout);
  const { width, height } = layout;

  return (
    <div className={cx("relative min-h-0", className)} data-testid="branch-graph">
      <div
        ref={scrollerRef}
        role="region"
        aria-label="Branch timeline"
        tabIndex={0}
        className={cx(
          "h-full overflow-auto overscroll-x-contain focus-visible:shadow-none",
          dragging ? "cursor-grabbing select-none" : "cursor-grab",
        )}
        {...panHandlers}
      >
        <div className="relative flex min-h-full w-max min-w-full flex-col">
          {/* Time ruler (sticky top) */}
          <div className="sticky top-0 z-30 flex shrink-0" style={{ height: RULER_H }}>
            <div className={cx("glass sticky left-0 z-10 flex shrink-0 items-center gap-1.5 border-r border-b border-line px-3 text-2xs font-medium text-faint", HEADER_COL)}>
              <IconBranch size={12} />
              <span className="truncate">
                {layout.lanes.length} {layout.lanes.length === 1 ? "branch" : "branches"}
              </span>
            </div>
            <Ruler layout={layout} />
          </div>

          {/* Tracks */}
          <div className="flex flex-1" style={{ minHeight: height }}>
            <div className={cx("sticky left-0 z-20 shrink-0 border-r border-line bg-bg/90 backdrop-blur-md", HEADER_COL)}>
              {layout.lanes.map((l) => (
                <LaneHeader
                  key={l.lane.branch}
                  project={project}
                  layout={l}
                  parentBranch={l.parent !== null ? layout.lanes[l.parent].lane.branch : null}
                  isDefault={l.lane.branch === project.default_branch}
                  composing={composerBranch === l.lane.branch}
                  onCompose={() => toggleComposer(l.lane.branch)}
                  onUnlock={() => setUnlocking(l.lane)}
                  onMerge={(head, base) => setMerging({ head, base })}
                  inRepo={inRepo.has(l.lane.branch)}
                  mergeCandidate={mergeCandidate}
                  nodeName={nodeName}
                />
              ))}
              {layout.composer?.ghost ? <GhostHeader name={layout.composer.ghost.name} y={layout.composer.ghost.y} rail={layout.composer.rail} /> : null}
            </div>

            <div className="dot-grid relative shrink-0 grow" style={{ minWidth: width, minHeight: height }}>
              {/* Track bands */}
              {layout.lanes.map((l) => (
                <div
                  key={l.lane.branch}
                  aria-hidden
                  className={cx("absolute inset-x-0 border-b border-line-soft", l.index % 2 === 1 && "bg-white/[0.012]")}
                  style={{ top: l.top, height: TRACK_H }}
                />
              ))}
              <TimelineSvg layout={layout} />

              {layout.nodes.map((n) =>
                n.settled ? (
                  <SettledNode key={n.block.id} n={n} lane={layout.lanes[n.lane]} onUnsettle={() => unsettle(n.block.id)} />
                ) : (
                  <SessionNode key={n.block.id} n={n} lane={layout.lanes[n.lane]} onSettle={() => settle(n.block.id)} />
                ),
              )}

              {/* HEAD tips */}
              {layout.lanes.map((l) =>
                l.tipX === null ? null : (
                  <TipButton
                    key={l.lane.branch}
                    lane={l}
                    active={composerBranch === l.lane.branch}
                    onClick={() => toggleComposer(l.lane.branch)}
                  />
                ),
              )}

              {layout.composer ? (
                <div
                  data-no-pan
                  className="absolute z-30"
                  style={{ left: layout.composer.x, top: layout.composer.top, width: layout.composer.w, height: layout.composer.h }}
                >
                  <ChatComposer
                    variant="inline"
                    project={project}
                    branch={layout.lanes[layout.composer.lane].lane.branch}
                    branches={branches}
                    nodes={nodes}
                    color={railVar(layout.composer.rail)}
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
      </div>

      {!atEnd ? (
        <button
          type="button"
          onClick={toLatest}
          className="glass absolute right-4 bottom-4 z-40 inline-flex h-8 animate-pop-in items-center gap-1.5 rounded-full px-3.5 text-xs font-medium text-fg shadow-pop ring-1 ring-line-strong ring-inset transition-colors hover:bg-white/[0.06]"
        >
          Latest
          <IconArrowRight size={13} />
        </button>
      ) : null}

      {merging ? (
        <MergeDialog project={project} head={merging.head} base={merging.base} branches={[...inRepo]} onClose={() => setMerging(null)} />
      ) : null}
      {unlocking?.lease ? (
        <UnlockModal projectId={project.id} lane={unlocking} nodeName={nodeName} onClose={() => setUnlocking(null)} />
      ) : null}
    </div>
  );
}

/** Lives outside the sticky header column so the fixed dialog isn't trapped by its backdrop filter. */
function UnlockModal({
  projectId,
  lane,
  nodeName,
  onClose,
}: {
  projectId: string;
  lane: BranchLane;
  nodeName: (id?: string | null) => string | undefined;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const lease = lane.lease!;
  return (
    <Modal
      title={`Force unlock ${lane.branch}?`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="danger"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              await forceUnlock(projectId, lane.branch).catch(() => {});
              setBusy(false);
              onClose();
            }}
          >
            Force unlock
          </Button>
        </>
      }
    >
      <p className="text-sm leading-relaxed text-muted">
        {lane.branch} is checked out on <span className="text-fg">{nodeName(lease.holder_node_id) ?? lease.holder_node_id}</span>. Unlocking lets
        another node continue from the last synced state. Use it when that node is gone for good or stuck.
      </p>
      <p className="mt-2 text-sm leading-relaxed text-muted">
        If it comes back with work that was never synced, nothing is lost: that work gets its own branch,{" "}
        <code className="font-mono text-fg">{lane.branch}-offline-&lt;node&gt;</code>, for you to merge.
      </p>
    </Modal>
  );
}

// --- scrolling: drag-to-pan, wheel → horizontal, stick to latest ------------------------

function useTimelineScroll(layout: GraphLayout) {
  const scrollerRef = useRef<HTMLDivElement>(null);
  const [atEnd, setAtEnd] = useState(true);
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ x: number; y: number; left: number; top: number; id: number } | null>(null);
  const stick = useRef(true); // follow the right edge until the user scrolls away

  const measure = () => {
    const el = scrollerRef.current;
    if (!el) return;
    const end = el.scrollLeft + el.clientWidth >= el.scrollWidth - 32;
    stick.current = end;
    setAtEnd(end);
  };

  // Initial load + every relayout: stay pinned to the latest activity if we were there.
  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (el && stick.current) el.scrollLeft = el.scrollWidth;
    measure();
  }, [layout.width, layout.height]);

  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const onScroll = () => measure();
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; // pinch-zoom / native horizontal swipe
      if ((e.target as Element | null)?.closest?.("[data-composer],[role=dialog]")) return;
      const canScrollY = el.scrollHeight > el.clientHeight + 1;
      if (!e.shiftKey && canScrollY) return; // let vertical wheel scroll the tracks
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientWidth : 1;
      el.scrollLeft += e.deltaY * unit;
      e.preventDefault();
    };
    const onResize = () => measure();
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("resize", onResize);
    return () => {
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onWheel);
      window.removeEventListener("resize", onResize);
    };
  }, []);

  const toLatest = () => {
    const el = scrollerRef.current;
    if (el) el.scrollTo({ left: el.scrollWidth, behavior: "smooth" });
  };

  const end = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!drag.current || drag.current.id !== e.pointerId) return;
    drag.current = null;
    setDragging(false);
    e.currentTarget.releasePointerCapture?.(e.pointerId);
  };
  const panHandlers = {
    onPointerDown: (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.pointerType !== "mouse" || e.button !== 0) return; // touch/pen scroll natively
      if ((e.target as Element).closest(NO_PAN)) return;
      const el = e.currentTarget;
      drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop, id: e.pointerId };
      setDragging(true);
      el.setPointerCapture?.(e.pointerId);
    },
    onPointerMove: (e: ReactPointerEvent<HTMLDivElement>) => {
      const d = drag.current;
      if (!d || d.id !== e.pointerId) return;
      e.currentTarget.scrollLeft = d.left - (e.clientX - d.x);
      e.currentTarget.scrollTop = d.top - (e.clientY - d.y);
    },
    onPointerUp: end,
    onPointerCancel: end,
  };

  return { scrollerRef, atEnd, dragging, toLatest, panHandlers };
}

// --- ruler + SVG layer ------------------------------------------------------------------

function Ruler({ layout }: { layout: GraphLayout }) {
  return (
    <div aria-hidden className="glass relative shrink-0 grow border-b border-line" style={{ minWidth: layout.width }}>
      {layout.ticks.map((t) => (
        <span key={`${t.label}-${t.x}`} className="absolute bottom-0 flex flex-col items-center" style={{ left: t.x, transform: "translateX(-50%)" }}>
          <span
            className={cx(
              "font-mono text-[10px] whitespace-nowrap tabular-nums",
              t.now ? "mb-0.5 inline-flex items-center gap-1 rounded-full bg-white/[0.06] px-1.5 py-px font-sans font-medium text-fg ring-1 ring-line-strong ring-inset" : "mb-1.5 text-faint",
            )}
          >
            {t.now ? <span className="size-1 rounded-full bg-accent-soft" /> : null}
            {t.label}
          </span>
          <span className={cx("w-px", t.now ? "h-1.5 bg-fg/50" : "h-1 bg-faint/60")} />
        </span>
      ))}
    </div>
  );
}

function TimelineSvg({ layout }: { layout: GraphLayout }) {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const { width, height, lanes } = layout;
  return (
    <svg className="pointer-events-none absolute top-0 left-0 overflow-visible" width={width} height={height} aria-hidden>
      <defs>
        <linearGradient id={`${uid}-main`} gradientUnits="userSpaceOnUse" x1="0" y1="0" x2={layout.nowX} y2="0">
          <stop offset="0" stopColor={railVar(0)} stopOpacity="0.08" />
          <stop offset="0.18" stopColor={railVar(0)} stopOpacity="0.42" />
          <stop offset="1" stopColor={railVar(0)} stopOpacity="0.5" />
        </linearGradient>
        <marker id={`${uid}-arrow`} viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="5" markerHeight="5" orient="auto">
          <path d="M0,0.5 L7,4 L0,7.5 z" fill="var(--color-muted)" />
        </marker>
        <marker id={`${uid}-gate`} viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="5" markerHeight="5" orient="auto">
          <path d="M0,0.5 L7,4 L0,7.5 z" fill="var(--color-warn)" />
        </marker>
      </defs>

      {/* Time grid */}
      {layout.ticks.map((t) => (
        <line
          key={`g-${t.label}-${t.x}`}
          x1={t.x}
          x2={t.x}
          y1={0}
          y2={height}
          stroke={t.now ? "var(--color-fg)" : "white"}
          strokeOpacity={t.now ? 0.14 : 0.045}
          strokeDasharray={t.now ? "2 4" : undefined}
        />
      ))}

      {/* Rails */}
      {lanes.map((l) => {
        const q = isQuarantineBranch(l.lane.branch);
        const isMain = l.index === 0 && l.parent === null;
        return (
          <line
            key={l.lane.branch}
            data-testid="rail"
            x1={l.spanStart}
            x2={l.spanEnd}
            y1={l.y}
            y2={l.y}
            stroke={isMain ? `url(#${uid}-main)` : laneColor(l)}
            strokeOpacity={q ? 0.6 : isMain ? 1 : 0.7}
            strokeDasharray={q ? "3 4" : undefined}
            strokeWidth={2}
            strokeLinecap="round"
          />
        );
      })}

      {/* Forks out of parent rails, merge-backs into them */}
      {layout.forks.map((f) => {
        const child = lanes[f.to];
        const q = isQuarantineBranch(child.lane.branch);
        return (
          <g key={`f-${f.from}-${f.to}`}>
            <path
              data-testid="fork"
              d={f.path}
              fill="none"
              stroke={laneColor(child)}
              strokeOpacity={q ? 0.6 : 0.7}
              strokeDasharray={q ? "3 4" : undefined}
              strokeWidth={2}
              strokeLinecap="round"
            />
            <circle cx={child.spanStart - FORK_W} cy={lanes[f.from].y} r={3} fill="var(--color-bg)" stroke={laneColor(child)} strokeWidth={1.5} />
          </g>
        );
      })}
      {layout.merges.map((m) => {
        const child = lanes[m.from];
        return (
          <g key={`m-${m.from}-${m.to}`}>
            <path data-testid="merge-edge" d={m.path} fill="none" stroke={laneColor(child)} strokeOpacity={0.55} strokeWidth={2} strokeLinecap="round" />
            <circle cx={child.spanEnd + FORK_W} cy={lanes[m.to].y} r={4} fill="var(--color-bg)" stroke="var(--color-merge)" strokeWidth={2} />
          </g>
        );
      })}

      {/* Live fork preview while naming a new branch */}
      {layout.composer?.forkPath && layout.composer.ghost ? (
        <g className="animate-fade-in">
          <path
            d={layout.composer.forkPath}
            fill="none"
            stroke={railVar(layout.composer.rail)}
            strokeOpacity={0.85}
            strokeDasharray="4 4"
            strokeWidth={2}
            strokeLinecap="round"
          />
          <line
            x1={layout.composer.ghost.x1}
            x2={layout.composer.ghost.x2}
            y1={layout.composer.ghost.y}
            y2={layout.composer.ghost.y}
            stroke={railVar(layout.composer.rail)}
            strokeOpacity={0.85}
            strokeDasharray="4 4"
            strokeWidth={2}
          />
        </g>
      ) : null}
      {layout.composer ? (
        <line
          x1={layout.nowX + 12}
          x2={layout.composer.x}
          y1={layout.composer.ghost?.y ?? lanes[layout.composer.lane].y}
          y2={layout.composer.ghost?.y ?? lanes[layout.composer.lane].y}
          stroke={railVar(layout.composer.rail)}
          strokeOpacity={0.5}
          strokeDasharray="2 3"
          strokeWidth={1.5}
        />
      ) : null}

      {/* Dependency connectors (session → session) */}
      {layout.edges.map((e) => (
        <path
          key={`${e.dep.parent_block_id}-${e.dep.child_block_id}`}
          data-testid="dep-edge"
          d={e.path}
          fill="none"
          stroke={e.dep.require_approval ? "var(--color-warn)" : "var(--color-muted)"}
          strokeOpacity={e.dep.require_approval ? 0.75 : 0.45}
          strokeDasharray={e.dep.require_approval ? "4 3" : "2 3"}
          strokeWidth={1.25}
          markerEnd={`url(#${uid}-${e.dep.require_approval ? "gate" : "arrow"})`}
        />
      ))}
    </svg>
  );
}

// --- nodes on the rails -----------------------------------------------------------------

function SessionNode({ n, lane, onSettle }: { n: NodeLayout; lane: LaneLayout; onSettle: () => void }) {
  const b: Block = n.block;
  const tone = STATUS_TONE[b.status];
  const color = laneColor(lane);
  const waiting = b.status === "needs_approval";
  const card = n.weight === "card";
  const box: CSSProperties = { left: n.x, top: n.y - n.h / 2, width: n.w, height: n.h };
  const ring = waiting
    ? `inset 2px 0 0 0 var(--color-warn), 0 0 0 1px ${tint("var(--color-warn)", 45)}, 0 0 0 4px ${tint("var(--color-warn)", 12)}`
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
          "flex h-full items-center gap-2 rounded-lg pr-2.5 pl-2.5 ring-1 ring-inset transition-[background-color,box-shadow,transform] duration-150",
          "hover:-translate-y-px hover:bg-overlay focus-visible:ring-accent/70",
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
                className="inline-flex h-3.5 shrink-0 items-center rounded-[4px] px-1 text-[9.5px] leading-none font-medium tracking-wide text-muted ring-1 ring-line-strong ring-inset"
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
              <span className="shrink-0 truncate text-muted">{harnessLabel(b.harness)}</span>
            )}
            <span aria-hidden className="text-ghost">·</span>
            <time className="shrink-0 tabular-nums" dateTime={new Date(b.updated_at).toISOString()}>
              {relativeTime(b.updated_at)}
            </time>
          </span>
        </span>
      </a>
      <button
        type="button"
        aria-label="Settle chat"
        title="Settle chat"
        onClick={onSettle}
        className="absolute -top-2 -right-2 grid size-5 place-items-center rounded-full bg-overlay text-muted opacity-0 shadow-pop ring-1 ring-line-strong ring-inset transition-[opacity,color] duration-150 group-hover/node:opacity-100 hover:text-ok focus-visible:opacity-100 [@media(hover:none)]:opacity-70"
      >
        <IconCheck size={11} />
      </button>
    </div>
  );
}

function SettledNode({ n, lane, onUnsettle }: { n: NodeLayout; lane: LaneLayout; onUnsettle: () => void }) {
  const b = n.block;
  const color = laneColor(lane);
  return (
    <div className="group/node absolute z-10 hover:z-20 focus-within:z-20" style={{ left: n.x, top: n.y - n.h / 2, width: n.w, height: n.h }}>
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        aria-label={`${b.title} — Settled`}
        data-weight={n.weight}
        data-settled
        data-testid="session"
        className="grid size-full place-items-center rounded-full bg-bg transition-transform duration-150 hover:scale-125"
        style={{ boxShadow: `0 0 0 3px var(--color-bg), inset 0 0 0 1.5px ${tint(color, 55)}` }}
      >
        <span className="size-1 rounded-full bg-faint" />
      </a>
      <div className="pointer-events-none absolute bottom-full left-1/2 mb-2.5 flex -translate-x-1/2 items-center gap-2 rounded-md bg-overlay py-1 pr-1 pl-2 text-2xs whitespace-nowrap opacity-0 shadow-pop transition-opacity duration-150 group-focus-within/node:pointer-events-auto group-focus-within/node:opacity-100 group-hover/node:pointer-events-auto group-hover/node:opacity-100">
        <span className="max-w-56 truncate text-fg">{b.title}</span>
        <span className="text-faint">{relativeTime(b.updated_at)}</span>
        <button type="button" onClick={onUnsettle} className="rounded px-1.5 py-0.5 text-muted ring-1 ring-line ring-inset hover:text-fg">
          Unsettle
        </button>
      </div>
    </div>
  );
}

function TipButton({ lane: l, active, onClick }: { lane: LaneLayout; active: boolean; onClick: () => void }) {
  const color = laneColor(l);
  return (
    <button
      type="button"
      aria-label={`Add a chat at the tip of ${l.lane.branch}`}
      title={`New chat on ${l.lane.branch}`}
      aria-expanded={active}
      onClick={onClick}
      className="group/tip absolute z-10 grid size-6 place-items-center rounded-full transition-transform duration-150 hover:scale-110"
      style={{
        left: l.tipX! - 12,
        top: l.y - 12,
        color: active ? "var(--color-bg)" : color,
        background: active ? color : "var(--color-bg)",
        boxShadow: `0 0 0 3px var(--color-bg), inset 0 0 0 1.5px ${color}`,
      }}
    >
      <IconPlus size={12} />
    </button>
  );
}

// --- sticky branch headers --------------------------------------------------------------

function GhostHeader({ name, y, rail }: { name: string; y: number; rail: number }) {
  const color = railVar(rail);
  return (
    <div aria-hidden className="absolute inset-x-0 flex animate-fade-in items-center px-3" style={{ top: y - TRACK_H / 2, height: TRACK_H }}>
      <span
        className="inline-flex h-6 min-w-0 items-center gap-1.5 rounded-md px-2 font-mono text-xs text-muted"
        style={{ outline: `1px dashed ${tint(color, 70)}`, outlineOffset: -1 }}
      >
        <IconBranch size={12} className="shrink-0" style={{ color }} />
        <span className="truncate">{name}</span>
      </span>
      <span className="ml-2 hidden shrink-0 text-2xs text-faint sm:inline">new branch</span>
    </div>
  );
}

function LaneHeader({
  project,
  layout: l,
  parentBranch,
  isDefault,
  composing,
  onCompose,
  onUnlock,
  onMerge,
  inRepo,
  mergeCandidate,
  nodeName,
}: {
  project: Project;
  layout: LaneLayout;
  parentBranch: string | null;
  isDefault: boolean;
  composing: boolean;
  onCompose: () => void;
  onUnlock: () => void;
  onMerge: (head: string, base: string) => void;
  /** The branch has commits on the Hub, so it can be merged and pushed. */
  inRepo: boolean;
  /** Branch to suggest when merging *into* this one ("" = none). */
  mergeCandidate: string;
  nodeName: (id?: string | null) => string | undefined;
}) {
  const lane: BranchLane = l.lane;
  const quarantine = isQuarantineBranch(lane.branch);
  const color = laneColor(l);
  const latest = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];
  const running = lane.blocks.filter((b) => b.status === "running").length;
  const waiting = lane.blocks.filter((b) => b.status === "needs_approval").length;
  const merged = isMerged(lane);
  const target = quarantine ? lane.branch.replace(/-offline-[^/]+$/, "") : (lane.parent_branch ?? project.default_branch);
  const canMerge = !isDefault && inRepo && !merged;
  const canPush = inRepo && !!project.origin_url && (!lane.on_origin || lane.ahead_origin > 0);

  const items: MenuItem[] = [];
  if (inRepo) {
    items.push({
      label: "Browse code",
      icon: <IconCode size={14} />,
      onSelect: () => navigate({ name: "code", projectId: project.id, branch: lane.branch }),
    });
  }
  if (!isDefault && inRepo) {
    items.push({ label: `Merge into ${target}…`, icon: <IconMerge size={14} />, onSelect: () => onMerge(lane.branch, target) });
    items.push({ label: `Update from ${target}…`, icon: <IconArrowDown size={14} />, onSelect: () => onMerge(target, lane.branch) });
  } else if (isDefault && inRepo) {
    items.push({ label: "Merge a branch into this…", icon: <IconMerge size={14} />, onSelect: () => onMerge(mergeCandidate, lane.branch), disabled: !mergeCandidate });
  }
  if (project.origin_url && inRepo) {
    items.push({
      label: lane.on_origin ? "Push to origin" : "Publish to origin",
      icon: <IconArrowUp size={14} />,
      disabled: !canPush,
      onSelect: () => void pushBranch(project.id, lane.branch).catch(() => {}),
    });
  }
  const prSource = prCandidate(lane);
  if (project.github_owner && !isDefault && !merged && prSource && (!lane.pr || lane.pr.state === "closed")) {
    items.push({
      label: "Open pull request",
      icon: <IconPR size={14} />,
      onSelect: () => void prAction(project.id, { push_and_open: { block_id: prSource.id, draft: false } }, "Open pull request").catch(() => {}),
    });
  }
  if (lane.behind_origin > 0 && latest) {
    items.push({
      label: "Rebase onto origin",
      icon: <IconRebase size={14} />,
      onSelect: () => void blockAction(latest.id, { action: "rebase" }).catch(() => {}),
    });
  }
  if (lane.lease?.holder_node_id) {
    if (items.length) items.push("separator");
    items.push({ label: "Force unlock…", icon: <IconUnlock size={14} />, onSelect: onUnlock });
  }

  return (
    <div
      className="group/lane absolute inset-x-0 outline-none"
      style={{ top: l.top, height: TRACK_H }}
      data-testid="lane"
      data-branch={lane.branch}
      tabIndex={-1}
    >
      <span aria-hidden className="absolute inset-y-3 left-0 w-[3px] rounded-r-full" style={{ background: color, opacity: quarantine ? 0.7 : 0.85 }} />
      <div className="flex h-full min-w-0 flex-col justify-center gap-1.5 pr-2 pl-3" style={{ paddingLeft: 12 + Math.min(l.depth, 3) * 8 }}>
        {/* Line 1: branch pill + new chat */}
        <div className="flex min-w-0 items-center gap-1.5">
          <span
            className="inline-flex h-6 min-w-0 items-center gap-1.5 rounded-md px-2 font-mono text-xs font-medium"
            style={{ color: quarantine ? "var(--color-err)" : "var(--color-fg)", background: tint(color, 11), boxShadow: `inset 0 0 0 1px ${tint(color, 26)}` }}
            title={parentBranch ? `${lane.branch} — from ${parentBranch}` : lane.branch}
          >
            <IconBranch size={12} className="shrink-0" style={{ color }} />
            <span className="truncate">{lane.branch}</span>
          </span>
          <span className="flex-1" />
          {items.length ? <Menu label={`Actions for ${lane.branch}`} size="xs" items={items} /> : null}
          <button
            type="button"
            aria-label={`New chat on ${lane.branch}`}
            aria-expanded={composing}
            title={`New chat on ${lane.branch}`}
            onClick={onCompose}
            className={cx(
              // Phones: the tip's + does the same, and the name needs the room.
              "grid size-6 shrink-0 place-items-center rounded-md ring-1 ring-inset transition-colors max-sm:hidden",
              composing ? "bg-white/[0.08] text-fg ring-line-strong" : "text-muted ring-line hover:bg-white/[0.05] hover:text-fg hover:ring-line-strong",
            )}
          >
            <IconPlus size={13} />
          </button>
        </div>

        {/* Line 2: state, and the next thing to do with the branch */}
        <div className="flex h-5 min-w-0 items-center gap-2">
          <div className="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
            {running ? (
              <span className="inline-flex shrink-0 items-center gap-1 text-2xs text-info" title={`${running} running`}>
                <Dot tone="info" pulse className="size-1.5" />
                {running}
              </span>
            ) : null}
            {waiting ? (
              <span className="inline-flex shrink-0 items-center gap-1 text-2xs text-warn" title={`${waiting} waiting for approval`}>
                <Dot tone="warn" className="size-1.5" />
                {waiting}
              </span>
            ) : null}
            {merged ? (
              <span className="inline-flex min-w-0 items-center gap-1 text-2xs text-merge" title={lane.merged_into ? `Merged ${relativeTime(lane.merged_into.merged_at)}` : undefined}>
                <IconMerge size={11} className="shrink-0" />
                <span className="truncate">Merged{lane.merged_into ? ` into ${lane.merged_into.base}` : ""}</span>
              </span>
            ) : null}
            {quarantine && !merged ? <QuarantineBadge /> : null}
            {lane.pr ? <PrBadge pr={lane.pr} /> : null}
            <BehindBadge lane={lane} />
            {!merged && lane.lease ? <LeaseBadge lease={lane.lease} nodeName={nodeName(lane.lease.holder_node_id)} /> : null}
            {!merged && !lane.lease && !lane.pr && !quarantine && !running && !waiting ? (
              <span className="truncate text-2xs text-faint">{isDefault ? "Default branch" : parentBranch ? `from ${parentBranch}` : "No chats yet"}</span>
            ) : null}
          </div>
          {lane.pr && lane.pr.state !== "closed" ? <PrActions projectId={project.id} lane={lane} compact className="flex-nowrap! max-sm:hidden" /> : null}
          {canMerge ? (
            <Button size="xs" className="h-5!" icon={<IconMerge size={11} />} aria-label={`Merge ${lane.branch} into ${target}`} title={`Merge into ${target}`} onClick={() => onMerge(lane.branch, target)}>
              Merge
            </Button>
          ) : isDefault && canPush && lane.ahead_origin > 0 ? (
            <Button
              size="xs"
              className="h-5!"
              icon={<IconArrowUp size={11} />}
              title={`Push ${lane.ahead_origin} commits to origin`}
              onClick={() => void pushBranch(project.id, lane.branch).catch(() => {})}
            >
              Push {lane.ahead_origin}
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
