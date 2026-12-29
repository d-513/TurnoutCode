// Status indicators shared by the dashboard, graph and session views. OWNER: W5 (design system).
// A state is a word or a shape, never a coloured dot. Colour is for what needs the user: amber = waits for you
// or is not committed, red = failed. Everything that is fine is ink or grey.
import type { BlockStatus, BranchLane, CommitCiState, NodeStatus, ProjectId, PullRequest, UncommittedInfo } from "../bindings";
import { CHECK_STATE_LABEL } from "../lib/ci";
import { prNumber, prWords } from "../lib/forge";
import { relativeTime, STATUS_LABEL, STATUS_TONE, statusWord, type Tone } from "../lib/format";
import { href } from "../lib/router";
import { useApp } from "../store/app";
import { lineAt, strokeWidth, usePixelRatio } from "../lib/pixels";
import { Badge, cx, Spinner, toneText, useHint } from "./ui";
import { IconAlert, IconArrowDown, IconArrowUp, IconQuarantine, IconReview, IconUncommitted } from "./icons";

/**
 * A check (CI passed) or a cross (failed: a chat, CI), as lines on whole screen pixels like the squares beside them.
 * 12px box, 8 and 7px wide. A chat never gets the check: answered is not "passed".
 */
export function EndMark({ kind, className }: { kind: "check" | "cross"; className?: string }) {
  const r = usePixelRatio();
  const w = strokeWidth(1.5, r);
  const at = (v: number) => lineAt(v, w, r);
  const d =
    kind === "check"
      ? `M${at(1.5)} ${at(5.5)}L${at(4.5)} ${at(8.5)}L${at(9.5)} ${at(3.5)}`
      : `M${at(2.5)} ${at(2.5)}L${at(9.5)} ${at(9.5)}M${at(9.5)} ${at(2.5)}L${at(2.5)} ${at(9.5)}`;
  return (
    <svg aria-hidden width={12} height={12} viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth={w} strokeLinecap="round" strokeLinejoin="round" className={cx("shrink-0", className)}>
      <path d={d} />
    </svg>
  );
}

/** Whether a chat's state has a mark at all: only what works, waits for you or failed. */
export const marked = (s: BlockStatus) => s === "running" || s === "needs_approval" || s === "failed";

/**
 * What a chat is doing, as a shape: the moving bar (working), the amber square (waits for you), the red cross
 * (failed). Every other state (answered, stopped, queued, not started) is a small grey dot: at rest, round so it is
 * never the needs-you square even without colour; where there is room a word says which quiet state it is.
 * Never a check, dash or open square: they read as passed, minus or a checkbox. An empty slot felt like something missing.
 */
export function StatusMark({ status, label = true, className }: { status: BlockStatus; label?: boolean; className?: string }) {
  const hint = useHint();
  const mark =
    status === "running" ? (
      <Spinner size={12} className="text-fg" />
    ) : status === "needs_approval" ? (
      <span className="size-2 rounded-[2.5px] bg-warn" />
    ) : status === "failed" ? (
      <EndMark kind="cross" className="text-err" />
    ) : (
      <span className="size-1.5 rounded-full bg-faint" />
    );
  return (
    <span
      role={label ? "img" : undefined}
      aria-label={label ? STATUS_LABEL[status] : undefined}
      {...hint(label ? (statusWord(status) ?? undefined) : undefined)}
      className={cx("inline-flex size-3 shrink-0 items-center justify-center", className)}
    >
      {mark}
    </span>
  );
}

/** Mark + plain label — soft tinted pill for loud states with a word, clean inline for quiet states. */
export function StatusDot({ status, showLabel }: { status: BlockStatus; showLabel?: boolean }) {
  const loud = status === "needs_approval" || status === "failed";
  const word = showLabel ? statusWord(status) : null;
  const pill =
    word && status === "needs_approval"
      ? "rounded-full bg-warn/10 px-2 py-0.5 font-medium"
      : word && status === "failed"
        ? "rounded-full bg-err/10 px-2 py-0.5 font-medium"
        : "";
  return (
    <span className={cx("inline-flex items-center gap-1.5 text-xs", loud ? toneText(STATUS_TONE[status]) : "text-muted", pill)}>
      {word && !marked(status) ? null : <StatusMark status={status} label={!word} />}
      {word}
    </span>
  );
}

const NODE_LABEL: Record<NodeStatus, string> = {
  online: "Online",
  offline: "Offline",
  provisioning: "Provisioning",
  destroying: "Destroying",
  draining: "Draining",
};

/** Node status in words. `online` is the normal state and stays quiet. */
export function NodeStatusBadge({ status }: { status: NodeStatus }) {
  const tone: Tone = status === "draining" || status === "destroying" ? "warn" : "muted";
  return (
    <Badge tone={tone}>
      {status === "provisioning" ? <Spinner /> : null}
      {NODE_LABEL[status]}
    </Badge>
  );
}

const CI_TEXT: Record<string, string> = { pending: "checks running", success: "checks passed", failure: "checks failed" };

/**
 * Commit-level CI/CD state as a crisp, non-spinning shape (DESIGN.md):
 * passed = green check, failed = red cross, running = amber shunting bar,
 * pending = amber queued square, cancelled = faint slash, neutral = quiet grey dot.
 */
export function CommitCiMark({
  state,
  label = false,
  className,
}: {
  state: CommitCiState;
  label?: boolean;
  className?: string;
}) {
  const r = usePixelRatio();
  const w = strokeWidth(1.5, r);
  const at = (v: number) => lineAt(v, w, r);
  const mark =
    state === "passed" ? (
      <EndMark kind="check" className="text-ok" />
    ) : state === "failed" ? (
      <EndMark kind="cross" className="text-err" />
    ) : state === "running" ? (
      <Spinner size={11} className="text-warn" />
    ) : state === "pending" ? (
      <span className="size-[7px] rounded-[2px] border-[1.5px] border-warn bg-bg" />
    ) : state === "cancelled" ? (
      <svg
        aria-hidden
        width={12}
        height={12}
        viewBox="0 0 12 12"
        fill="none"
        stroke="currentColor"
        strokeWidth={w}
        strokeLinecap="round"
        className="shrink-0 text-faint"
      >
        <path d={`M${at(3)} ${at(9)}L${at(9)} ${at(3)}`} />
      </svg>
    ) : (
      <span className="size-1.5 rounded-full bg-faint" />
    );
  return (
    <span
      role={label ? "img" : undefined}
      aria-label={label ? CHECK_STATE_LABEL[state] : undefined}
      data-ci-state={state}
      className={cx("inline-flex size-3 shrink-0 items-center justify-center", className)}
    >
      {mark}
    </span>
  );
}

/** Result of the pull request's checks, as a shape. */
export function CiMark({ pr }: { pr: PullRequest }) {
  const hint = useHint();
  if (!pr.ci_status) return null;
  return (
    <span role="img" aria-label={CI_TEXT[pr.ci_status]} {...hint(CI_TEXT[pr.ci_status])} className="inline-flex shrink-0">
      {pr.ci_status === "success" ? (
        <EndMark kind="check" className="text-ok" />
      ) : pr.ci_status === "failure" ? (
        <EndMark kind="cross" className="text-err" />
      ) : (
        <Spinner className="text-muted" />
      )}
    </span>
  );
}

/** Pull request (merge request on GitLab) of a branch: number, checks, unanswered comments. */
export function PrBadge({ pr }: { pr: PullRequest }) {
  const hint = useHint();
  const n = pr.unresolved_cnt;
  return (
    <Badge title={`${pr.title}: ${pr.state} ${prWords(pr.forge).long}${pr.ci_status ? `, ${CI_TEXT[pr.ci_status]}` : ""}`} className="gap-1.5">
      <span>
        {pr.state === "open" ? prWords(pr.forge).short : pr.state === "draft" ? "Draft" : pr.state === "merged" ? "Merged" : "Closed"} {prNumber(pr)}
      </span>
      <CiMark pr={pr} />
      {n > 0 ? (
        <span className="inline-flex items-center gap-0.5" role="img" aria-label={`${n} unresolved comment${n === 1 ? "" : "s"}`} {...hint(`${n} unresolved comment${n === 1 ? "" : "s"}`)}>
          <IconReview size={12} />
          {n}
        </span>
      ) : null}
    </Badge>
  );
}

export function BehindBadge({ lane }: { lane: Pick<BranchLane, "behind_origin" | "ahead_origin"> }) {
  if (lane.behind_origin <= 0) return null;
  return (
    <Badge title={`${lane.behind_origin} commits behind origin, ${lane.ahead_origin} ahead`}>
      <IconArrowDown size={11} />
      {lane.behind_origin} behind
    </Badge>
  );
}

/** Ahead / behind counter in git style (`↑2 ↓5`); renders nothing when in sync. */
export function AheadBehind({ ahead, behind, className }: { ahead: number; behind: number; className?: string }) {
  const hint = useHint();
  if (!ahead && !behind) return null;
  return (
    <span className={cx("inline-flex items-center gap-1.5 font-mono text-2xs tabular-nums text-faint", className)} {...hint(`${ahead} ahead, ${behind} behind origin`)}>
      {ahead ? (
        <span className="inline-flex items-center">
          <IconArrowUp size={10} />
          {ahead}
        </span>
      ) : null}
      {behind ? (
        <span className="inline-flex items-center">
          <IconArrowDown size={10} />
          {behind}
        </span>
      ) : null}
    </span>
  );
}

export function QuarantineBadge() {
  return (
    <Badge tone="err" title="Work that came back from a node after its branch had moved on. Merge it to keep it.">
      <IconQuarantine size={11} />
      Recovered
    </Badge>
  );
}

// --- uncommitted work -------------------------------------------------------------------

const files = (n: number) => `${n} uncommitted file${n === 1 ? "" : "s"}`;

/** One line about uncommitted work, for places that only take text (picker hints). */
export function uncommittedText(d: UncommittedInfo, now = Date.now()): string {
  const where = d.node_name ? ` on ${d.node_name}${d.node_online ? "" : " (offline)"}` : "";
  return `${files(d.files)}${where}, ${relativeTime(d.synced_at, now)}`;
}

/**
 * The one signal for work that is not committed yet: a dashed, open circle (the same mark the timeline
 * draws at the tip) and the number of files. Links to the changes, unless it sits in another link.
 * `count`: just the number, for dense lists. `label`: plus the word. `line`: plus the node and how fresh it is.
 */
export function Uncommitted({
  dirty: d,
  projectId,
  branch,
  size = "label",
  link = true,
  className,
}: {
  dirty: UncommittedInfo | null | undefined;
  projectId: ProjectId;
  branch: string;
  size?: "count" | "label" | "line";
  link?: boolean;
  className?: string;
}) {
  const nodes = useApp((s) => s.nodes);
  const hint = useHint();
  if (!d || d.files <= 0) return null;
  const node = d.node_name ? nodes?.find((n) => n.name === d.node_name) : undefined;
  // Without a node its folder is gone, and the Hub keeps the work for the next one.
  const online = !d.node_name || (node ? node.status === "online" || node.status === "draining" : d.node_online);
  const name = d.node_name;
  const where = name ? `on ${name}` : "kept in Turnout";
  const title = `${files(d.files)} ${where}, synced ${relativeTime(d.synced_at)}.${online ? "" : ` ${name} is offline, so anything newer is not here yet.`}`;
  const body = (
    <>
      <IconUncommitted size={12} className="shrink-0" />
      {size === "count" ? (
        <span className="tabular-nums">{d.files}</span>
      ) : size === "label" ? (
        <span className="whitespace-nowrap">{d.files} uncommitted</span>
      ) : (
        <span className="min-w-0 truncate">
          {files(d.files)} <span className="text-muted">{where}, {relativeTime(d.synced_at)}</span>
        </span>
      )}
      {online ? null : (
        <span className="inline-flex shrink-0 items-center gap-1">
          <IconAlert size={11} />
          {size === "count" ? null : "offline"}
        </span>
      )}
    </>
  );
  const cls = cx("inline-flex min-w-0 items-center gap-1 text-2xs font-medium text-warn", size !== "line" && "shrink-0", className);
  if (!link) {
    return (
      <span data-testid="uncommitted" role="img" aria-label={title} {...hint(title)} className={cls}>
        {body}
      </span>
    );
  }
  return (
    <a
      data-testid="uncommitted"
      href={href({ name: "code", projectId, branch, view: "changes" })}
      aria-label={`${title} See the changes`}
      {...hint(title)}
      className={cx(cls, "rounded underline-offset-2 hover:underline")}
    >
      {body}
    </a>
  );
}
