// Quick PR actions for a branch lane: Push & Open PR, Address Reviews, Fix CI. OWNER: W5.
import { useState } from "react";
import type { Block, BranchLane, PrAction, ProjectId } from "../../bindings";
import { prAction } from "../../store/app";
import { navigate } from "../../lib/router";
import { Button } from "../../components/ui";
import { IconPR, IconReview, IconWrench } from "../../components/icons";

/** Latest block on the lane with committed work that a PR could be drafted from. */
export function prCandidate(lane: BranchLane): Block | null {
  const done = lane.blocks
    .filter((b) => (b.status === "completed" || b.status === "needs_approval") && b.files_changed > 0)
    .sort((a, b) => b.updated_at - a.updated_at);
  return done[0] ?? null;
}

export function availablePrActions(lane: BranchLane): ("push" | "reviews" | "ci")[] {
  const out: ("push" | "reviews" | "ci")[] = [];
  const pr = lane.pr;
  if (!pr || pr.state === "closed") {
    if (prCandidate(lane)) out.push("push");
    return out;
  }
  if (pr.state === "merged") return out;
  if (pr.unresolved_cnt > 0) out.push("reviews");
  if (pr.ci_status === "failure") out.push("ci");
  return out;
}

export function PrActions({ projectId, lane, compact }: { projectId: ProjectId; lane: BranchLane; compact?: boolean }) {
  const [busy, setBusy] = useState<string | null>(null);
  const actions = availablePrActions(lane);
  if (!actions.length) return null;

  const run = async (key: string, action: PrAction, label: string) => {
    setBusy(key);
    try {
      const block = await prAction(projectId, action, label);
      if (key !== "push") navigate({ name: "block", blockId: block.id, tab: "session" });
    } catch {
      /* toast already shown */
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="flex flex-wrap gap-1.5">
      {actions.includes("push") ? (
        <Button
          size="sm"
          busy={busy === "push"}
          onClick={() => run("push", { push_and_open: { block_id: prCandidate(lane)!.id, draft: false } }, "Push & Open PR")}
        >
          <IconPR size={13} />
          {compact ? "PR" : "Push & Open PR"}
        </Button>
      ) : null}
      {actions.includes("reviews") && lane.pr ? (
        <Button
          size="sm"
          busy={busy === "reviews"}
          onClick={() => run("reviews", { address_reviews: { pr_number: lane.pr!.pr_number } }, "Address reviews")}
        >
          <IconReview size={13} />
          {compact ? lane.pr.unresolved_cnt : `Address ${lane.pr.unresolved_cnt} reviews`}
        </Button>
      ) : null}
      {actions.includes("ci") && lane.pr ? (
        <Button
          size="sm"
          variant="danger"
          busy={busy === "ci"}
          onClick={() => run("ci", { fix_ci: { pr_number: lane.pr!.pr_number } }, "Fix CI")}
        >
          <IconWrench size={13} />
          Fix CI
        </Button>
      ) : null}
    </div>
  );
}
