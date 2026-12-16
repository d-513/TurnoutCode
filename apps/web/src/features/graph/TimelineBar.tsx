// Below the timeline: what the pointer or the arrow keys are at, all of the project's time in one strip,
// and the zoom. It always has the same size, so nothing moves when it changes what it says.
import { memo } from "react";
import type { Node } from "../../bindings";
import { layout, placeAt, xOf, type Hit, type Model, type TimelineLayout } from "../../lib/graph";
import { harnessLabel, isQuarantineBranch, relativeTime, STATUS_LABEL } from "../../lib/format";
import { Button, cx, IconButton } from "../../components/ui";
import { StatusMark } from "../../components/status";
import { IconMinus, IconPlus } from "../../components/icons";
import { branchFate, chats } from "./BranchLabel";
import { DiffCount, duration, tookMs } from "./ChatSheet";
import { subagentWords, summarise } from "../../lib/family";
import { laneColor } from "./Rails";
import { BranchCheckMark } from "./BranchCheck";
import type { TimelineView } from "./useTimeline";

export const BAR_H = 40;

export function TimelineBar({
  layout: l,
  view,
  fit,
  hit,
  commit,
  nodes,
  now,
  onJump,
  onZoom,
  onAll,
  onStart,
}: {
  layout: TimelineLayout;
  view: TimelineView;
  fit: number;
  hit: Hit | null;
  /** The commit mark under the pointer, in words. */
  commit?: string | null;
  nodes: Node[];
  now: number;
  onJump: (x: number) => void;
  onZoom: (factor: number) => void;
  onAll: () => void;
  onStart: () => void;
}) {
  const all = l.zoom <= fit * 1.01;
  return (
    <div className="flex shrink-0 items-center gap-3 border-t border-line bg-bg pr-2 pl-4 max-md:pl-2" style={{ height: BAR_H }}>
      <div aria-live="polite" data-testid="readout" className="flex h-full w-[min(30rem,42%)] min-w-0 shrink-0 items-center gap-2 text-2xs whitespace-nowrap text-muted max-md:hidden">
        {commit ? <span className="min-w-0 truncate text-fg">{commit}</span> : hit ? <Readout layout={l} hit={hit} nodes={nodes} now={now} /> : <span className="truncate text-faint">Drag to move through time, pinch or Ctrl + wheel to zoom</span>}
      </div>
      <Strip layout={l} view={view} onJump={onJump} />
      <div role="group" aria-label="Zoom" className="flex shrink-0 items-center gap-0.5">
        <IconButton label="Zoom out" title="Zoom out (−)" tooltip={false} disabled={all} onClick={() => onZoom(1 / 1.6)}>
          <IconMinus size={14} />
        </IconButton>
        <IconButton label="Zoom in" title="Zoom in (+)" tooltip={false} onClick={() => onZoom(1.6)}>
          <IconPlus size={14} />
        </IconButton>
        <Button size="sm" variant="ghost" className="w-[4.5rem] pointer-coarse:px-1" title={all ? "Back to the usual size, at Now (0)" : "The whole project on one screen"} onClick={all ? onStart : onAll}>
          {all ? "Now" : "Show all"}
        </Button>
      </div>
    </div>
  );
}

function Readout({ layout: l, hit, nodes, now }: { layout: TimelineLayout; hit: Hit; nodes: Node[]; now: number }) {
  const lane = l.lanes[hit.lane];
  const name = <span className={cx("min-w-0 truncate font-mono", isQuarantineBranch(lane.lane.branch) ? "text-err" : "text-fg")}>{lane.lane.branch}</span>;
  const chat = hit.chat === null ? undefined : l.chats[hit.chat];
  if (chat) {
    const b = chat.block;
    const subs = summarise(chat.subs);
    const waiting = b.status === "needs_approval" || subs.needsYou > 0;
    return (
      <>
        <StatusMark status={b.status} label={false} />
        <span className="min-w-0 shrink-[0.2] truncate text-sm text-fg">{b.title}</span>
        <span className={cx("shrink-0", waiting && "font-medium text-warn", b.status === "failed" && "text-err")}>{chat.settled && !chat.live ? "Settled" : subs.needsYou && b.status !== "needs_approval" ? "Needs you" : STATUS_LABEL[b.status]}</span>
        {chat.sub ? <span className="shrink-0">Subagent</span> : null}
        {chat.subs.length ? <span className="shrink-0">{subagentWords(subs)}</span> : null}
        <span className="shrink-0 tabular-nums">
          {duration(tookMs(b, now))}
          {chat.live ? "" : `, ${relativeTime(b.updated_at, now)}`}
        </span>
        <DiffCount block={b} />
        <span className="shrink-0">{harnessLabel(b.harness)}</span>
        {name}
      </>
    );
  }
  const node = lane.lane.lease?.holder_node_id;
  const over = lane.state === "idle" || lane.state === "merged";
  return (
    <>
      {name}
      <BranchCheckMark lane={lane.lane} />
      <span className="min-w-0 truncate">
        {[
          over ? branchFate(lane) : null,
          lane.lane.blocks.length ? chats(lane.lane.blocks.length) : null,
          node ? `on ${nodes.find((n) => n.id === node)?.name ?? "a removed node"}` : null,
          lane.lane.tip?.subject ? `last commit “${lane.lane.tip.subject}”` : null,
        ]
          .filter(Boolean)
          .join(", ")}
      </span>
    </>
  );
}

// --- the whole project at a glance --------------------------------------------------------------

/** Drag the window to move through time. The lines don't change with the zoom, only the window does. */
function Strip({ layout: l, view, onJump }: { layout: TimelineLayout; view: TimelineView; onJump: (x: number) => void }) {
  const whole = overviewOf(l.model);
  const left = xOf(whole.scale, placeAt(l.scale, Math.min(view.left, l.nowX))) / whole.width;
  const right = Math.min(1, view.left + view.width >= l.width - 1 ? 1 : xOf(whole.scale, placeAt(l.scale, Math.min(l.nowX, view.left + view.width))) / whole.width);
  const jump = (e: React.PointerEvent<SVGSVGElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    onJump(xOf(l.scale, placeAt(whole.scale, ((e.clientX - r.left) / r.width) * whole.width)));
  };
  return (
    <svg
      aria-hidden
      data-testid="overview"
      viewBox="0 0 1000 24"
      preserveAspectRatio="none"
      className="h-6 min-w-0 flex-1 cursor-ew-resize touch-none"
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture?.(e.pointerId);
        jump(e);
      }}
      onPointerMove={(e) => e.buttons & 1 && jump(e)}
    >
      <StripLines layout={whole} />
      <rect x={left * 1000} y={0} width={Math.max(6, (right - left) * 1000)} height={24} fill="var(--color-fg)" fillOpacity={0.08} stroke="var(--color-line-strong)" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

const overviews = new WeakMap<Model, TimelineLayout>();
function overviewOf(m: Model): TimelineLayout {
  let o = overviews.get(m);
  if (!o) overviews.set(m, (o = layout(m)));
  return o;
}

const StripLines = memo(function StripLines({ layout: l }: { layout: TimelineLayout }) {
  const step = Math.min(3, 18 / Math.max(1, l.model.tracks));
  const k = 1000 / l.width;
  return (
    <>
      {l.lanes.map((x) => (
        <line
          key={x.lane.branch}
          x1={x.spanStart * k}
          x2={Math.max(x.spanStart * k + 1, x.spanEnd * k)}
          y1={4 + x.track * step}
          y2={4 + x.track * step}
          stroke={laneColor(x)}
          strokeOpacity={x.state === "idle" || x.state === "merged" ? 0.5 : 0.9}
          strokeWidth={Math.min(1.5, step)}
          vectorEffect="non-scaling-stroke"
        />
      ))}
    </>
  );
});
