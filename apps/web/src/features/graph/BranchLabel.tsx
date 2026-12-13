// A branch's name on the canvas. It sits above the rail at the fork and, as you scroll, stays at the
// edge of the view until the branch's own stretch of time is over (CSS `sticky` inside the span).
import type { BranchLane, Project } from "../../bindings";
import { reconciling, type LaneLayout, type Level } from "../../lib/graphLayout";
import { isQuarantineBranch, relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, cx, Dot, IconButton, Menu } from "../../components/ui";
import { PrBadge, QuarantineBadge, Uncommitted } from "../../components/status";
import { IconArrowDown, IconArrowUp, IconMerge, IconPlus } from "../../components/icons";
import type { BranchActions } from "./branchActions";

const chats = (n: number) => `${n} chat${n === 1 ? "" : "s"}`;

/** What became of a branch that is no longer worked on. */
export function branchFate(l: LaneLayout, lastActivity: number): string {
  if (l.state === "merged") {
    const m = l.lane.merged_into;
    return m ? `merged into ${m.base} ${relativeTime(m.merged_at)}` : "merged";
  }
  return l.lane.blocks.length ? `last active ${relativeTime(lastActivity)}` : `last commit ${relativeTime(lastActivity)}`;
}

export function BranchLabel({
  project,
  layout: l,
  level,
  color,
  top,
  width,
  viewWidth,
  fate,
  selected,
  composing,
  hovered,
  actions,
  nodeName,
  onHover,
  onSelect,
  onCompose,
}: {
  project: Project;
  layout: LaneLayout;
  level: Level;
  color: string;
  top: number;
  /** Length of the branch's stretch on the canvas. */
  width: number;
  viewWidth: number;
  fate: string;
  selected: boolean;
  composing: boolean;
  hovered: boolean;
  actions: BranchActions;
  nodeName: (id?: string | null) => string | undefined;
  onHover: (on: boolean) => void;
  onSelect: () => void;
  onCompose: () => void;
}) {
  const lane: BranchLane = l.lane;
  const quiet = level === "quiet";
  const spine = l.state === "spine";
  const over = l.state === "merged" || l.state === "idle";
  const recovered = isQuarantineBranch(lane.branch);
  const merging = reconciling(lane);
  const running = lane.blocks.filter((b) => b.status === "running" && b !== merging).length;
  const waiting = lane.blocks.filter((b) => b.status === "needs_approval" && b !== merging).length;
  const target = actions.mergeTarget(lane);
  const reading = hovered || selected;

  const menu = <Menu label={`Actions for ${lane.branch}`} size="xs" align="start" items={actions.items(lane)} />;
  const name = (
    <button
      type="button"
      aria-pressed={spine ? undefined : selected}
      aria-label={`Branch ${lane.branch}${over ? `, ${fate}` : ""}`}
      title={lane.branch}
      onClick={onSelect}
      className={cx(
        "min-w-0 truncate rounded font-mono transition-colors duration-150",
        quiet ? "text-2xs leading-4" : "text-xs leading-5 font-medium",
        recovered ? "text-err" : quiet && !reading ? "text-faint" : over && !reading ? "text-muted" : "text-fg",
      )}
    >
      {lane.branch}
    </button>
  );

  return (
    <div className={cx("pointer-events-none absolute", reading ? "z-30" : "z-20")} style={{ left: l.spanStart, width, top }}>
      <div
        data-testid="lane"
        data-branch={lane.branch}
        data-level={level}
        data-no-pan
        onMouseEnter={() => onHover(true)}
        onMouseLeave={() => onHover(false)}
        onFocus={() => onHover(true)}
        onBlur={(e) => !e.currentTarget.contains(e.relatedTarget) && onHover(false)}
        className={cx(
          "pointer-events-auto sticky left-2 flex w-max items-center rounded-md bg-bg",
          quiet ? "h-[18px] gap-1 pr-1 pl-1" : "h-6 gap-1.5 pl-1.5",
          selected && "ring-1 ring-line-strong ring-inset",
        )}
        // While it is read, the name may run past the branch's own stretch.
        style={{ maxWidth: Math.min(quiet && !reading ? width - 8 : Math.max(width, 420), (viewWidth || 4000) - 16) }}
      >
        <span aria-hidden className={cx("shrink-0 rounded-full", quiet ? "size-1.5" : "size-2")} style={{ background: color, opacity: over && !reading ? 0.6 : 1 }} />
        {name}
        {quiet ? (
          <>
            {lane.dirty ? <Uncommitted dirty={lane.dirty} projectId={project.id} branch={lane.branch} size="count" /> : null}
            {l.state === "merged" && !reading ? <IconMerge size={10} className="shrink-0 text-faint" /> : null}
            {reading ? (
              <span className="shrink-0 text-2xs text-muted">
                {fate}
                {lane.blocks.length ? ` · ${chats(lane.blocks.length)}` : ""}
              </span>
            ) : null}
            <span className={cx("-my-1 shrink-0", !reading && "w-0 overflow-hidden [@media(hover:none)]:w-auto")}>{menu}</span>
          </>
        ) : (
          <>
            {merging ? (
              <a
                href={href({ name: "block", blockId: merging.id, tab: "session" })}
                className={cx("inline-flex shrink-0 items-center gap-1 rounded text-2xs underline-offset-2 hover:underline", merging.status === "needs_approval" ? "text-warn" : "text-info")}
                title="An agent is combining changes that touch the same lines. Open its chat."
              >
                <Dot tone={merging.status === "needs_approval" ? "warn" : "info"} pulse={merging.status === "running"} className="size-1.5" />
                {merging.status === "needs_approval" ? "Reconciled, needs approval" : "Reconciling"}
              </a>
            ) : null}
            {running ? (
              <span className="inline-flex shrink-0 items-center gap-1 text-2xs text-info" title={`${chats(running)} running`}>
                <Dot tone="info" pulse className="size-1.5" />
                {running} running
              </span>
            ) : null}
            {waiting ? (
              <span className="inline-flex shrink-0 items-center gap-1 text-2xs text-warn" title={`${chats(waiting)} waiting for approval`}>
                <Dot tone="warn" className="size-1.5" />
                {waiting} waiting
              </span>
            ) : null}
            {recovered && !over ? <QuarantineBadge /> : null}
            {lane.pr ? <PrBadge pr={lane.pr} /> : null}
            <Uncommitted dirty={lane.dirty} projectId={project.id} branch={lane.branch} />
            {over ? <span className="min-w-0 truncate text-2xs text-faint">{fate}</span> : null}
            {spine && !lane.blocks.length && !lane.tip ? <span className="text-2xs text-faint">no chats yet</span> : null}
            <span className="flex shrink-0 items-center gap-0.5">
              {lane.behind_origin > 0 && (!over || reading) ? (
                <Button
                  size="xs"
                  variant="ghost"
                  icon={<IconArrowDown size={11} />}
                  aria-label={`Pull ${lane.behind_origin} commits from origin into ${lane.branch}`}
                  title={lane.ahead_origin > 0 ? `Origin has ${lane.behind_origin} commits this branch doesn't, and the other way round ${lane.ahead_origin}` : `${lane.behind_origin} commits behind origin`}
                  onClick={() => actions.pull(lane)}
                >
                  Pull {lane.behind_origin}
                </Button>
              ) : null}
              {spine && actions.canPush(lane) && lane.ahead_origin > 0 ? (
                <Button size="xs" variant="ghost" icon={<IconArrowUp size={11} />} title={`Push ${lane.ahead_origin} commits to origin`} onClick={() => actions.push(lane)}>
                  Push {lane.ahead_origin}
                </Button>
              ) : null}
              {target && !merging ? (
                <IconButton label={`Merge ${lane.branch} into ${target}`} title={`Merge into ${target}`} tooltip={false} size="xs" onClick={() => actions.merge(lane.branch, target)}>
                  <IconMerge size={13} />
                </IconButton>
              ) : null}
              <IconButton label={`New chat on ${lane.branch}`} title={`New chat on ${lane.branch}`} tooltip={false} size="xs" aria-expanded={composing} onClick={onCompose}>
                <IconPlus size={13} />
              </IconButton>
              {menu}
            </span>
            {reading && lane.lease?.holder_node_id ? (
              <span className="shrink-0 pr-2 text-2xs text-faint" title="This branch's files are checked out there; its chats run there">
                on {nodeName(lane.lease.holder_node_id) ?? "a removed node"}
              </span>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
}
