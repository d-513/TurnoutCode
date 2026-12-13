// Status indicators shared by the dashboard, graph and session views. OWNER: W5 (design system).
// All badges are quiet tinted chips (see `Badge`); color always comes from a `Tone`.
import type { BlockStatus, BranchLane, BranchLease, GithubPr, NodeStatus } from "../bindings";
import type { ConnectionStatus } from "../api/ws";
import { STATUS_LABEL, STATUS_TONE, shortId, type Tone } from "../lib/format";
import { Badge, cx, Dot, toneText } from "./ui";
import { IconArrowDown, IconArrowUp, IconLock, IconPR, IconQuarantine } from "./icons";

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

/** Dot + plain label, no chip — for dense rows and the sidebar. */
export function StatusDot({ status, showLabel }: { status: BlockStatus; showLabel?: boolean }) {
  const quiet = QUIET_STATUS[status];
  return (
    <span className={cx("inline-flex items-center gap-1.5 text-xs", quiet ? "text-faint" : toneText(STATUS_TONE[status]))}>
      <Dot
        tone={dotTone(status)}
        pulse={status === "running"}
        label={showLabel ? undefined : STATUS_LABEL[status]}
        className={cx("size-1.5", quiet && "opacity-60")}
      />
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

export function LeaseBadge({ lease, nodeName }: { lease: BranchLease; nodeName?: string }) {
  if (!lease.holder_node_id) return null;
  return (
    <Badge tone="info" title={`Branch locked by this node · epoch ${lease.lease_epoch}, seq ${lease.latest_seq}, ${lease.active_count} active`}>
      <IconLock size={11} />
      {nodeName ?? shortId(lease.holder_node_id, 6)}
      {lease.active_count > 1 ? ` ×${lease.active_count}` : ""}
      <span className="font-mono text-[10px] opacity-60">e{lease.lease_epoch}</span>
    </Badge>
  );
}

export function QuarantineBadge() {
  return (
    <Badge tone="err" title="Offline commits were quarantined after a force-unlock. Bring them back with an agent-managed merge session.">
      <IconQuarantine size={11} />
      Quarantine
    </Badge>
  );
}
