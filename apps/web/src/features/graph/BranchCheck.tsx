// How the repo's check went on a branch the last time it ran (`BranchLane.check`): a mark and a word next to its
// name, which opens the chat it followed. Green and red only for exactly this (DESIGN.md, Signals).
import type { BranchLane } from "../../bindings";
import { relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { cx, Spinner } from "../../components/ui";
import { IconCheck, IconX } from "../../components/icons";
import { took } from "../blocks/CheckRun";

/** The result is about other code than the branch has now. */
export function isOutdated(lane: BranchLane): boolean {
  const last = lane.check?.last;
  if (!last) return false;
  return (!!lane.tip && lane.tip.sha !== last.commit) || (!!lane.dirty && lane.dirty.synced_at > last.finished_at);
}

/** In words, for titles and the read-out. */
export function checkSummary(lane: BranchLane, now = Date.now()): string | null {
  const c = lane.check;
  if (!c) return null;
  if (c.running_since != null) return `check running since ${relativeTime(c.running_since, now)}`;
  const last = c.last;
  if (!last) return null;
  const how = last.state === "passed" ? "passed" : last.state === "timed_out" ? `took longer than ${took(last.duration_ms)}` : "failed";
  return `check ${how} ${relativeTime(last.finished_at, now)}${isOutdated(lane) ? " on an earlier version" : ""}`;
}

export function BranchCheckMark({ lane }: { lane: BranchLane }) {
  const c = lane.check;
  const last = c?.last;
  if (!c || (!last && c.running_since == null)) return null;
  const running = c.running_since != null;
  const passed = last?.state === "passed";
  const old = isOutdated(lane);
  const title = `${checkSummary(lane)}${last ? `: ${last.command}` : ""}. Open the chat it followed.`;
  const word = running ? "checking" : passed ? "passed" : "failed";
  // Next to the name, a bare "failed" could be the chat.
  const said = running ? "checking" : `check ${word}`;
  const inner = (
    <>
      {running ? (
        <Spinner size={11} className="text-muted" />
      ) : passed ? (
        <IconCheck size={12} className={old ? "text-faint" : "text-ok"} />
      ) : (
        <IconX size={12} className={old ? "text-faint" : "text-err"} />
      )}
      {said}
    </>
  );
  const className = cx(
    "relative inline-flex shrink-0 items-center gap-1 rounded text-2xs underline-offset-2 pointer-coarse:after:absolute pointer-coarse:after:-inset-2.5",
    running || old ? "text-muted" : passed ? "text-ok" : "text-err",
  );
  // A check that never finished has no chat of its own yet.
  if (!last) {
    return (
      <span className={className} data-peek={title}>
        {inner}
      </span>
    );
  }
  return (
    <a href={href({ name: "block", blockId: last.block_id, tab: "session" })} className={cx(className, "hover:underline")} data-peek={title} aria-label={`Check ${word}`}>
      {inner}
    </a>
  );
}
