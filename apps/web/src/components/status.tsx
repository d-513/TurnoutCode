// Small status indicators shared by the dashboard, graph and block views. OWNER: W5.
import type { BlockStatus, BranchLane, BranchLease, GithubPr } from "../bindings";
import { STATUS_LABEL, STATUS_TONE, shortId, type Tone } from "../lib/format";
import { Badge, Dot } from "./ui";
import { IconArrowDown, IconLock, IconPR, IconQuarantine } from "./icons";

const CI_TONE: Record<string, Tone> = { pending: "warn", success: "ok", failure: "err" };
const PR_TONE: Record<GithubPr["state"], Tone> = { draft: "muted", open: "ok", merged: "merge", closed: "err" };

export function StatusBadge({ status }: { status: BlockStatus }) {
  return (
    <Badge tone={STATUS_TONE[status]}>
      <Dot tone={STATUS_TONE[status]} pulse={status === "running"} className="size-1.5" />
      {STATUS_LABEL[status]}
    </Badge>
  );
}

export function CiDot({ pr }: { pr: GithubPr }) {
  if (!pr.ci_status) return null;
  return <Dot tone={CI_TONE[pr.ci_status]} pulse={pr.ci_status === "pending"} label={`CI ${pr.ci_status}`} />;
}

export function PrBadge({ pr }: { pr: GithubPr }) {
  return (
    <Badge tone={PR_TONE[pr.state]} title={`${pr.title} — ${pr.state}${pr.ci_status ? `, CI ${pr.ci_status}` : ""}`}>
      <IconPR size={11} />#{pr.pr_number}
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

export function LeaseBadge({ lease, nodeName }: { lease: BranchLease; nodeName?: string }) {
  if (!lease.holder_node_id) return null;
  return (
    <Badge tone="info" title={`Lease epoch ${lease.lease_epoch}, seq ${lease.latest_seq}, ${lease.active_count} active`}>
      <IconLock size={11} />
      {nodeName ?? shortId(lease.holder_node_id, 6)}
      {lease.active_count > 1 ? ` ×${lease.active_count}` : ""}
      <span className="text-faint">e{lease.lease_epoch}</span>
    </Badge>
  );
}

export function QuarantineBadge() {
  return (
    <Badge tone="err" title="Offline commits quarantined after a force-unlock. Merge them back with an Agent-Managed Merge block.">
      <IconQuarantine size={11} />
      Quarantine
    </Badge>
  );
}
