// A branch's name on the canvas. It sits above the rail at the fork and, as you scroll, stays at the edge of
// the view until the branch's own stretch of time is over (CSS `sticky` inside the span). Its size never
// depends on the pointer: what shows up on hover has its place kept free.
import { Fragment, memo, type ReactNode } from "react";
import type { BranchLane, Node, Project } from "../../bindings";
import { isDeleted, lastActivity, reconciling, type LaneLayout } from "../../lib/graph";
import { isQuarantineBranch, relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, cx, Menu } from "../../components/ui";
import { PrBadge, QuarantineBadge, StatusMark } from "../../components/status";
import { CommitWidget } from "../commit/Commit";
import { SyncNote, useBranchSync } from "../../components/SyncNote";
import type { BranchActions } from "./branchActions";
import { UnfinishedNote } from "./UnfinishedNote";
import { BranchCheckMark } from "./BranchCheck";
import { incomingText } from "./BringIn";
import { laneColor } from "./Rails";
import { BranchName } from "../../components/BranchName";
import { IconArrowDown, IconArrowUp } from "../../components/icons";

export const chats = (n: number) => `${n} chat${n === 1 ? "" : "s"}`;

/** What became of a branch that is no longer worked on. */
export function branchFate(l: { state: LaneLayout["state"]; lane: BranchLane }): string {
  if (isDeleted(l.lane)) return "deleted";
  const last = relativeTime(lastActivity(l.lane));
  // Merged is information, not an end: the branch can be written to and merged again.
  const m = l.lane.merged_into;
  if (m) return `merged into ${m.base} ${relativeTime(m.merged_at)}`;
  return l.lane.blocks.length ? `last active ${last}` : `last commit ${last}`;
}

/** Room for the menu button. */
const MENU_W = 28;
/** The branch glyph before the name, with its gap. */
const GLYPH = 17;

export const BranchLabel = memo(function BranchLabel({
  project,
  lane: l,
  nameH,
  right,
  end,
  maxRoom,
  nodes,
  lit,
  selected,
  actions,
  onSelect,
}: {
  project: Project;
  lane: LaneLayout;
  nameH: number;
  /** Where the room for it ends. */
  right: number;
  /** Set when the name stands at the end of the line instead: where, and how much room there is. */
  end: { x: number; width: number; above: boolean } | null;
  /** What can be seen of that at once, so that the name can stay in view. */
  maxRoom: number;
  nodes: Node[];
  lit: boolean;
  selected: boolean;
  actions: BranchActions;
  onSelect: (lane: number) => void;
}) {
  const lane = l.lane;
  const spine = l.state === "spine";
  const over = l.state === "idle";
  const room = end ? end.width : Math.min(right - l.spanStart, maxRoom);
  const small = nameH < 19;
  const merging = reconciling(lane);
  const running = lane.blocks.filter((b) => b.status === "running" && b !== merging?.chat).length;
  const waiting = lane.blocks.filter((b) => b.status === "needs_approval" && b !== merging?.chat);
  const stuck = lane.follow?.conflicts.length ? lane.follow : null;
  const fate = over ? branchFate(l) : "";

  // The name comes first, then what fits after it: worked out, not measured, so it never depends on anything else.
  // `GLYPH`: the branch glyph and its gap before the name.
  let width = room - 14 - GLYPH - (room > 90 ? MENU_W + 6 : 0);
  const textW = (s: string) => s.length * 6.9;
  const items = actions.items(lane);
  const short = lane.branch.slice(lane.branch.lastIndexOf("/") + 1);
  const name = textW(lane.branch) <= width || room > 220 ? lane.branch : short;
  const sync = useBranchSync(project.id, lane.branch).summary;
  if (textW(name) > width && width < 64 && !end) return null;
  width -= Math.min(width, textW(name));

  /** Widths are upper bounds. Most important first. */
  const facts: [number, ReactNode][] = [];
  if (merging) {
    facts.push([
      120,
      <a
        href={merging.chat ? href({ name: "block", blockId: merging.chat.id, tab: "session" }) : undefined}
        className={cx("inline-flex shrink-0 items-center gap-1 rounded text-2xs underline-offset-2 hover:underline", merging.needsYou ? "font-medium text-warn" : "text-muted")}
        data-peek={`Bringing ${merging.source} in: both changed the same lines. It is finished in a chat on ${lane.branch}, by its agent or by you on the Code page.`}
      >
        <StatusMark status={merging.needsYou ? "needs_approval" : "running"} label={false} />
        {merging.needsYou ? "Merge needs you" : "Reconciling"}
      </a>,
    ]);
  } else if (stuck) {
    facts.push([
      84,
      <button
        type="button"
        onClick={() => actions.merge([stuck.base], lane.branch)}
        className="relative inline-flex shrink-0 items-center gap-1 rounded text-2xs font-medium text-warn underline-offset-2 hover:underline pointer-coarse:after:absolute pointer-coarse:after:-inset-2.5"
        data-peek={`${lane.branch} can't keep up with ${stuck.base} by itself: both changed ${stuck.conflicts.join(", ")}. Bring it in with a Reconcile step.`}
      >
        <StatusMark status="needs_approval" label={false} />
        Needs you
      </button>,
    ]);
  }
  if (waiting.length) {
    facts.push([
      84,
      <a
        href={href({ name: "block", blockId: waiting[0].id, tab: "session" })}
        className="relative inline-flex shrink-0 items-center gap-1 rounded text-2xs font-medium text-warn underline-offset-2 hover:underline pointer-coarse:after:absolute pointer-coarse:after:-inset-2.5"
        data-peek={`Open ${waiting[0].title}`}
      >
        <StatusMark status="needs_approval" label={false} />
        {waiting.length > 1 ? `${waiting.length} need you` : "Needs you"}
      </a>,
    ]);
  }
  if (lane.check && !over) facts.push([lane.check.running_since != null ? 70 : 94, <BranchCheckMark lane={lane} />]);
  if (lane.dirty?.files) {
    const roomy = width - facts.reduce((n, [w]) => n + w, 0) > 190;
    facts.push([
      roomy ? 170 : 50,
      <CommitWidget project={project} lane={lane} dirty={lane.dirty} projectId={project.id} branch={lane.branch} size={roomy ? "label" : "count"} align="start" />,
    ]);
  }
  if (isQuarantineBranch(lane.branch) && !over) facts.push([86, <QuarantineBadge />]);
  if (lane.origin_rewritten && !over && !small) {
    const r = lane.origin_rewritten;
    const text = r.here ? "Rewritten here, origin moved" : "History was rewritten on origin";
    facts.push([
      r.here ? 170 : 190,
      <span
        className="shrink-0 text-2xs text-warn"
        data-peek={`${text}: origin has ${r.theirs} commits this branch doesn't, ${r.mine} of yours were never there. Choose in the branch's menu.`}
      >
        {text}
      </span>,
    ]);
  }
  if (lane.behind_origin > 0 && !over && !small) {
    const roomy = width - facts.reduce((n, [w]) => n + w, 0) > 260;
    const text = incomingText(lane, !roomy);
    facts.push([
      roomy ? textW(text) + 30 : 74,
      <Button
        size="xs"
        variant="ghost"
        icon={<IconArrowDown size={12} />}
        className="h-5! shrink-0"
        aria-label={`Bring ${incomingText(lane)} into ${lane.branch}`}
        data-peek={`${incomingText(lane)} on origin. Bring them in.`}
        onClick={() => actions.pull(lane)}
      >
        {text}
      </Button>,
    ]);
  }
  if (lane.restack && !over && !small) {
    const text = `Move onto ${lane.restack.onto}`;
    facts.push([
      textW(text) + 16,
      <Button
        size="xs"
        variant="ghost"
        className="h-5! shrink-0"
        data-peek={`${lane.restack.parent} went into ${lane.restack.onto} as other commits. Move this branch's own commits there.`}
        onClick={() => actions.restack(lane)}
      >
        {text}
      </Button>,
    ]);
  }
  if (running) {
    facts.push([
      68,
      <span className="shrink-0 text-2xs text-muted">
        {running} running
      </span>,
    ]);
  }
  if (lane.pr && !isDeleted(lane)) facts.push([120, <PrBadge pr={lane.pr} />]);
  if (spine && !small && lane.ahead_origin > 0 && actions.canPush(lane)) {
    facts.push([
      86,
      <Button size="xs" variant="ghost" icon={<IconArrowUp size={12} />} className="h-5! shrink-0" data-peek={`Push ${lane.ahead_origin} commits to origin`} onClick={() => actions.push(lane)}>
        Push {lane.ahead_origin}
      </Button>,
    ]);
  }
  if (over) facts.push([textW(fate), <span className="shrink-0 text-2xs text-faint">{fate}</span>]);
  if (spine && !lane.blocks.length && !lane.tip) facts.push([80, <span className="shrink-0 text-2xs text-faint">no chats yet</span>]);
  // Last, so that it never takes the room of anything else; only there when something needs looking at.
  if (sync.short && !over) facts.push([textW(sync.short), <SyncNote projectId={project.id} branch={lane.branch} size="short" className="shrink-0" />]);
  let fits = 0;
  while (fits < facts.length && facts[fits][0] + 6 <= width) width -= facts[fits++][0] + 6;

  return (
    <div className="pointer-events-none absolute z-20" style={end ? { left: end.x, width: end.width, top: end.above ? l.railY - nameH - 5 : l.railY - nameH / 2 } : { left: l.spanStart, width: right - l.spanStart, top: l.top }}>
      <div
        data-testid="lane"
        data-branch={lane.branch}
        data-lane={l.index}
        data-no-pan
        className={cx("group/label pointer-events-auto sticky left-2 flex w-max flex-col", end?.above && "ml-auto")}
        style={{ maxWidth: room }}
      >
        <div className="flex w-max max-w-full items-center" style={{ height: nameH }}>
          <div className="flex h-full min-w-0 items-center gap-1.5 rounded-md bg-bg px-1.5">
          <button
            type="button"
            aria-pressed={spine ? undefined : selected}
            aria-label={`Branch ${lane.branch}${over ? `, ${fate}` : ""}`}
            onClick={() => onSelect(l.index)}
            className={cx(
              "flex min-w-0 shrink rounded-md text-xs leading-5 font-medium",
              isQuarantineBranch(lane.branch) ? "text-err" : lit || selected ? "text-fg" : over ? "text-faint" : "text-fg",
              selected && "[&_.truncate]:underline [&_.truncate]:decoration-2 [&_.truncate]:underline-offset-4",
            )}
            style={{ lineHeight: `${Math.min(20, nameH)}px` }}
          >
            {/* The glyph takes the lane's colour: colour says which branch. Faded with the branch once it is over. */}
            <BranchName name={lane.branch} size={13} color={isDeleted(lane) ? "var(--color-ghost)" : laneColor(l)} className={cx("gap-1", over && !lit && !selected && "[&>svg]:opacity-60")}>
              {name}
            </BranchName>
          </button>
          {facts.slice(0, fits).map(([, node], i) => (
            <Fragment key={i}>{node}</Fragment>
          ))}
          </div>
          {room > 90 && items.length ? (
            <span
              className={cx(
                "flex shrink-0 items-center justify-center [&_button]:max-h-full group-hover/label:opacity-100 focus-within:opacity-100 has-aria-expanded:opacity-100 [@media(hover:none)]:opacity-100",
                lit || selected ? "opacity-100" : "opacity-0",
              )}
              style={{ width: MENU_W, height: nameH }}
            >
              <Menu label={`Actions for ${lane.branch}`} size="xs" align="start" items={items} />
            </span>
          ) : null}
        </div>
        {l.noteH > 18 ? (
          <div className="flex w-max max-w-full items-center bg-bg pr-1 pl-1.5" style={{ height: l.noteH }}>
            <UnfinishedNote project={project} lane={lane} nodes={nodes} />
          </div>
        ) : null}
      </div>
    </div>
  );
});
