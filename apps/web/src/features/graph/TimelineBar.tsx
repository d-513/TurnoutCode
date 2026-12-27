// Below the timeline: what the pointer or the arrow keys are at, all of the project's time in one strip,
// and the zoom. It always has the same size, so nothing moves when it changes what it says.
import { memo } from "react";
import type { Node } from "../../bindings";
import { layout, placeAt, stripLines, xOf, type Hit, type Model, type TimelineLayout } from "../../lib/graph";
import { isQuarantineBranch } from "../../lib/format";
import { Button, IconButton, Tooltip } from "../../components/ui";
import { IconMinus, IconPlus } from "../../components/icons";
import { branchFate, chats } from "./BranchLabel";
import { laneColor } from "./Rails";
import { BranchName } from "../../components/BranchName";
import { BranchCheckMark } from "./BranchCheck";
import type { TimelineView } from "./useTimeline";

export function TimelineBar({
  layout: l,
  view,
  fit,
  hit,
  nodes,
  onJump,
  onZoom,
  onAll,
  onStart,
}: {
  layout: TimelineLayout;
  view: TimelineView;
  fit: number;
  hit: Hit | null;
  nodes: Node[];
  onJump: (x: number) => void;
  onZoom: (factor: number) => void;
  onAll: () => void;
  onStart: () => void;
}) {
  const all = l.zoom <= fit * 1.01;
  return (
    // Touch: as high as its 44px buttons and the line above them.
    <div className="flex h-10 shrink-0 items-center gap-3 border-t border-line-soft bg-bg pr-2 pl-4 max-md:pl-2 pointer-coarse:h-[calc(2.75rem+1px)]">
      <div aria-live="polite" data-testid="readout" className="flex h-full w-[min(30rem,42%)] min-w-0 shrink-0 items-center gap-2 text-2xs whitespace-nowrap text-muted max-md:hidden">
        {hit ? <Readout layout={l} hit={hit} nodes={nodes} /> : <span className="truncate text-faint">
            <span className="pointer-coarse:hidden">Drag to move through time, Ctrl + wheel or pinch to zoom, End for Now</span>
            <span className="hidden pointer-coarse:inline">Swipe through time, pinch to zoom, hold a chat for more</span>
          </span>}
      </div>
      <Strip layout={l} view={view} onJump={onJump} />
      <div role="group" aria-label="Zoom" className="flex shrink-0 items-center gap-0.5">
        <Tooltip content="Zoom out" shortcut="−">
          <IconButton label="Zoom out" tooltip={false} disabled={all} onClick={() => onZoom(1 / 1.6)}>
            <IconMinus size={14} />
          </IconButton>
        </Tooltip>
        <Tooltip content="Zoom in" shortcut="+">
          <IconButton label="Zoom in" tooltip={false} onClick={() => onZoom(1.6)}>
            <IconPlus size={14} />
          </IconButton>
        </Tooltip>
        <Tooltip content={all ? "Back to the usual size, at Now" : "The whole project on one screen"} shortcut={all ? "0" : undefined} side="left">
          <Button size="sm" variant="ghost" className="w-[4.5rem] pointer-coarse:px-1" onClick={all ? onStart : onAll}>
            {all ? "Now" : "Show all"}
          </Button>
        </Tooltip>
      </div>
    </div>
  );
}

/** The branch under the pointer; what is on it says the read-out next to it (Peek.tsx). */
function Readout({ layout: l, hit, nodes }: { layout: TimelineLayout; hit: Hit; nodes: Node[] }) {
  const lane = l.lanes[hit.lane];
  const name = <BranchName name={lane.lane.branch} size={12} color={laneColor(lane)} className={isQuarantineBranch(lane.lane.branch) ? "text-err" : "text-fg"} />;
  const node = lane.lane.lease?.holder_node_id;
  const over = lane.state === "idle";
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
  const jump = (e: React.PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    onJump(xOf(l.scale, placeAt(whole.scale, ((e.clientX - r.left) / r.width) * whole.width)));
  };
  const winLeft = Math.max(0, Math.min(1, left)) * 100;
  const winWidth = Math.max(0.8, (Math.max(left, right) - left) * 100);
  return (
    <div
      aria-hidden
      data-testid="overview"
      className="relative h-6 min-w-0 flex-1 cursor-ew-resize touch-none overflow-hidden rounded-lg bg-fg/[0.035]"
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture?.(e.pointerId);
        jump(e);
      }}
      onPointerMove={(e) => e.buttons & 1 && jump(e)}
    >
      <svg viewBox="0 0 1000 24" preserveAspectRatio="none" className="h-full w-full">
        <StripLines layout={whole} />
      </svg>
      <span
        className="pointer-events-none absolute inset-y-0.5 rounded-md bg-fg/[0.08] outline -outline-offset-1 outline-line-strong"
        style={{ left: `${winLeft}%`, width: `${Math.min(100 - winLeft, winWidth)}%` }}
      />
    </div>
  );
}

const overviews = new WeakMap<Model, TimelineLayout>();
function overviewOf(m: Model): TimelineLayout {
  let o = overviews.get(m);
  if (!o) overviews.set(m, (o = layout(m)));
  return o;
}

const StripLines = memo(function StripLines({ layout: l }: { layout: TimelineLayout }) {
  return (
    <>
      {stripLines(l).map((s) => (
        <line
          key={s.key}
          x1={s.x1}
          x2={s.x2}
          y1={s.y}
          y2={s.y}
          stroke={s.lane === null ? "var(--color-muted)" : laneColor(l.lanes[s.lane])}
          strokeOpacity={(s.over ? 0.5 : 0.9) * (s.lane === null ? 0.6 : 1)}
          strokeWidth={s.width}
          vectorEffect="non-scaling-stroke"
        />
      ))}
    </>
  );
});
