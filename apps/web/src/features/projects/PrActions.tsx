// Quick PR actions for a branch: Push & Open PR, Address Reviews, Fix CI. OWNER: W5 (Team C).
import { useState } from "react";
import type { Block, BranchLane, ForgeKind, PrAction, ProjectId } from "../../bindings";
import { prWords } from "../../lib/forge";
import { prAction } from "../../store/app";
import { navigate } from "../../lib/router";
import { Button, cx } from "../../components/ui";

/** Latest session on the branch with committed work that a PR could be drafted from. */
export function prCandidate(lane: BranchLane): Block | null {
  const done = lane.blocks
    .filter((b) => (b.status === "completed" || b.status === "stopped" || b.status === "needs_approval") && b.files_changed > 0)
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

type Key = "push" | "reviews" | "ci";

/**
 * Compact toolbar of the PR follow-ups that make sense for this branch right now.
 * `compact` keeps labels short for dense rows; the accessible name stays the full action.
 */
export function PrActions({
  projectId,
  forge,
  lane,
  compact,
  className,
}: {
  projectId: ProjectId;
  /** The Git host of the project's origin; nothing to offer without one. */
  forge: ForgeKind | null;
  lane: BranchLane;
  compact?: boolean;
  className?: string;
}) {
  const [busy, setBusy] = useState<Key | null>(null);
  const actions = forge ? availablePrActions(lane) : [];
  if (!actions.length) return null;
  const { short } = prWords(forge);
  const open = `Push & Open ${short}`;

  const run = async (key: Key, action: PrAction, label: string) => {
    setBusy(key);
    try {
      const session = await prAction(projectId, action, label);
      if (key !== "push") navigate({ name: "block", blockId: session.id, tab: "session" });
    } catch {
      /* toast already shown */
    } finally {
      setBusy(null);
    }
  };

  const size = compact ? "xs" : "sm";
  const locked = busy !== null;
  const reviews = lane.pr?.unresolved_cnt ?? 0;
  const reviewsLabel = `Address ${reviews} comment${reviews === 1 ? "" : "s"}`;

  return (
    <div role="group" aria-label={`${prWords(forge).long} actions`} className={cx("inline-flex flex-wrap items-center gap-1", className)}>
      {actions.includes("push") ? (
        <Button
          size={size}
          variant="secondary"
          busy={busy === "push"}
          disabled={locked && busy !== "push"}
          aria-label={open}
          onClick={() => run("push", { push_and_open: { block_id: prCandidate(lane)!.id, draft: false } }, open)}
        >
          {compact ? `Open ${short}` : open}
        </Button>
      ) : null}
      {actions.includes("reviews") && lane.pr ? (
        <Button
          size={size}
          variant="secondary"
          busy={busy === "reviews"}
          disabled={locked && busy !== "reviews"}
          aria-label={reviewsLabel}
          onClick={() => run("reviews", { address_reviews: { number: lane.pr!.number } }, "Address reviews")}
        >
          {reviewsLabel}
        </Button>
      ) : null}
      {actions.includes("ci") && lane.pr ? (
        <Button
          size={size}
          variant="secondary"
          busy={busy === "ci"}
          disabled={locked && busy !== "ci"}
          aria-label="Fix CI"
          onClick={() => run("ci", { fix_ci: { number: lane.pr!.number } }, "Fix CI")}
        >
          Fix CI
        </Button>
      ) : null}
    </div>
  );
}
