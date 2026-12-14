// Status indicators shared by the dashboard, graph and session views. OWNER: W5 (design system).
// All badges are quiet tinted chips (see `Badge`); color always comes from a `Tone`.
import type { BlockStatus, BranchLane, BranchLease, GithubPr, NodeStatus, ProjectId, UncommittedInfo } from "../bindings";
import type { ConnectionStatus } from "../api/ws";
import { relativeTime, STATUS_LABEL, STATUS_TONE, shortId, type Tone } from "../lib/format";
import { href } from "../lib/router";
import { useApp } from "../store/app";
import { Badge, cx, Dot, Spinner, toneText } from "./ui";
import { IconAlert, IconArrowDown, IconArrowUp, IconMerge, IconPR, IconQuarantine, IconServer, IconUncommitted, IconX } from "./icons";

const CI_TONE: Record<string, Tone> = { pending: "warn", success: "ok", failure: "err" };
const PR_TONE: Record<GithubPr["state"], Tone> = { draft: "muted", open: "info", merged: "merge", closed: "err" };

/**
 * Settled outcomes (Completed / Merged) are quiet: neutral chip + text, so colour is reserved for
 * states that want attention (running, needs approval, failed). Merged keeps a faint violet hint.
 */
const QUIET_STATUS: Partial<Record<BlockStatus, true>> = { completed: true, merged: true };
const chipTone = (s: BlockStatus): Tone => (QUIET_STATUS[s] ? "muted" : STATUS_TONE[s]);
const dotTone = (s: BlockStatus): Tone => (s === "completed" ? "muted" : STATUS_TONE[s]);

/** Chip with a status dot + label (Running pulses softly). */
export function StatusBadge({ status }: { status: BlockStatus }) {
  return (
    <Badge tone={chipTone(status)}>
      <Dot tone={dotTone(status)} pulse={status === "running"} className={cx("size-1.5", QUIET_STATUS[status] && "opacity-60")} />
      {STATUS_LABEL[status]}
    </Badge>
  );
}

/**
 * What a chat is doing, as a shape: the marks of the track in a chat. Not a coloured dot, which reads
 * as "online". Colour is left to what needs the user.
 *   moving bar = working · filled square = waits for you · open square = hasn't started · dash = done
 */
export function StatusMark({ status, label = true, className }: { status: BlockStatus; label?: boolean; className?: string }) {
  const mark =
    status === "running" ? (
      <Spinner size={12} className="text-fg" />
    ) : status === "needs_approval" ? (
      <span className="size-2 bg-warn" />
    ) : status === "failed" ? (
      <IconX size={12} className="text-err" />
    ) : status === "merged" ? (
      <IconMerge size={12} className="text-faint" />
    ) : status === "completed" ? (
      <span className="h-px w-2 bg-faint" />
    ) : (
      <span className="size-2 ring-1 ring-faint ring-inset" />
    );
  return (
    <span
      role={label ? "img" : undefined}
      aria-label={label ? STATUS_LABEL[status] : undefined}
      title={label ? STATUS_LABEL[status] : undefined}
      className={cx("inline-flex size-3 shrink-0 items-center justify-center", className)}
    >
      {mark}
    </span>
  );
}

/** Mark + plain label, no chip — for dense rows. */
export function StatusDot({ status, showLabel }: { status: BlockStatus; showLabel?: boolean }) {
  const loud = status === "needs_approval" || status === "failed";
  return (
    <span className={cx("inline-flex items-center gap-1.5 text-xs", loud ? toneText(STATUS_TONE[status]) : "text-muted")}>
      <StatusMark status={status} label={!showLabel} />
      {showLabel ? STATUS_LABEL[status] : null}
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

/** Node status chips: healthy is the default, so only anomalies get a coloured dot. */
const NODE_CHIP: Record<NodeStatus, { chip: Tone; dot: Tone | null }> = {
  online: { chip: "muted", dot: null },
  offline: { chip: "muted", dot: "err" },
  provisioning: { chip: "info", dot: "info" },
  destroying: { chip: "warn", dot: "warn" },
  draining: { chip: "warn", dot: "warn" },
};

/** Node status chip. `online` is a plain hairline label; other states carry a tinted dot. */
export function NodeStatusBadge({ status }: { status: NodeStatus }) {
  const { chip, dot } = NODE_CHIP[status];
  return (
    <Badge tone={chip}>
      {dot ? <Dot tone={dot} pulse={status === "provisioning"} className={cx("size-1.5", status === "offline" && "opacity-70")} /> : null}
      {NODE_LABEL[status]}
    </Badge>
  );
}

const CONN: Record<ConnectionStatus, { tone: Tone; label: string }> = {
  open: { tone: "muted", label: "Connected" },
  connecting: { tone: "warn", label: "Connecting…" },
  closed: { tone: "err", label: "Offline" },
};

/** Hub realtime connection indicator: a quiet hollow ring when healthy, amber/rose when not. */
export function ConnectionDot({ status, showLabel, version }: { status: ConnectionStatus; showLabel?: boolean; version?: string | null }) {
  const c = CONN[status];
  const title = `Hub ${c.label.toLowerCase().replace("…", "")}${version ? ` · v${version}` : ""}`;
  const healthy = status === "open";
  return (
    <span className={cx("inline-flex items-center gap-1.5 text-2xs", healthy ? "text-faint" : toneText(c.tone))} title={title}>
      {healthy ? (
        <span
          role={showLabel ? undefined : "img"}
          aria-label={showLabel ? undefined : title}
          className="inline-block size-1.5 shrink-0 rounded-full ring-1 ring-current ring-inset opacity-70"
        />
      ) : (
        <Dot tone={c.tone} pulse={status === "connecting"} className="size-1.5" label={showLabel ? undefined : title} />
      )}
      {showLabel ? c.label : null}
    </span>
  );
}

export function CiDot({ pr }: { pr: GithubPr }) {
  if (!pr.ci_status) return null;
  return <Dot tone={CI_TONE[pr.ci_status]} pulse={pr.ci_status === "pending"} label={`CI ${pr.ci_status}`} className="size-1.5" />;
}

export function PrBadge({ pr }: { pr: GithubPr }) {
  return (
    <Badge tone={PR_TONE[pr.state]} title={`${pr.title} — ${pr.state}${pr.ci_status ? `, CI ${pr.ci_status}` : ""}`}>
      <IconPR size={11} />
      <span className="tabular-nums">#{pr.pr_number}</span>
      <CiDot pr={pr} />
      {pr.unresolved_cnt > 0 ? <span className="text-warn">· {pr.unresolved_cnt}</span> : null}
    </Badge>
  );
}

export function BehindBadge({ lane }: { lane: Pick<BranchLane, "behind_origin" | "ahead_origin"> }) {
  if (lane.behind_origin <= 0) return null;
  return (
    <Badge tone="warn" title={`${lane.behind_origin} commits behind origin, ${lane.ahead_origin} ahead`}>
      <IconArrowDown size={11} />
      {lane.behind_origin} behind
    </Badge>
  );
}

/** Ahead / behind counter in git style (`↑2 ↓5`); renders nothing when in sync. */
export function AheadBehind({ ahead, behind, className }: { ahead: number; behind: number; className?: string }) {
  if (!ahead && !behind) return null;
  return (
    <span className={cx("inline-flex items-center gap-1.5 font-mono text-2xs tabular-nums text-faint", className)} title={`${ahead} ahead, ${behind} behind origin`}>
      {ahead ? (
        <span className="inline-flex items-center">
          <IconArrowUp size={10} />
          {ahead}
        </span>
      ) : null}
      {behind ? (
        <span className="inline-flex items-center text-warn">
          <IconArrowDown size={10} />
          {behind}
        </span>
      ) : null}
    </span>
  );
}

/** Node a branch lives on. */
export function LeaseBadge({ lease, nodeName }: { lease: BranchLease; nodeName?: string }) {
  if (!lease.holder_node_id) return null;
  const name = nodeName ?? shortId(lease.holder_node_id, 6);
  return (
    <span className="inline-flex min-w-0 items-center gap-1 text-2xs text-faint" title={`This branch's files are checked out on ${name}; its chats run there`}>
      <IconServer size={11} className="shrink-0" />
      <span className="truncate">{name}</span>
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
  if (!d || d.files <= 0) return null;
  const node = d.node_name ? nodes?.find((n) => n.name === d.node_name) : undefined;
  const online = node ? node.status === "online" || node.status === "draining" : d.node_online;
  const name = d.node_name ?? "its node";
  const title = `${files(d.files)} on ${name}, synced ${relativeTime(d.synced_at)}.${online ? "" : ` ${name} is offline, so anything newer is not here yet.`}`;
  const body = (
    <>
      <IconUncommitted size={12} className="shrink-0" />
      {size === "count" ? (
        <span className="tabular-nums">{d.files}</span>
      ) : size === "label" ? (
        <span className="whitespace-nowrap">{d.files} uncommitted</span>
      ) : (
        <span className="min-w-0 truncate">
          {files(d.files)} <span className="text-muted">on {name}, {relativeTime(d.synced_at)}</span>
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
      <span data-testid="uncommitted" role="img" aria-label={title} title={title} className={cls}>
        {body}
      </span>
    );
  }
  return (
    <a
      data-testid="uncommitted"
      href={href({ name: "code", projectId, branch, view: "changes" })}
      aria-label={`${title} See the changes`}
      title={title}
      className={cx(cls, "rounded underline-offset-2 hover:underline")}
    >
      {body}
    </a>
  );
}
