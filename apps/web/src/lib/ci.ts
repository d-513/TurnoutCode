// Pure helpers for commit-level CI/CD status on the timeline.
import type { CommitCi, CommitCiState, GraphCommit } from "../bindings";

const RANK: Record<CommitCiState, number> = {
  failed: 0,
  running: 1,
  pending: 2,
  cancelled: 3,
  passed: 4,
  neutral: 5,
};

export const CHECK_STATE_LABEL: Record<CommitCiState, string> = {
  passed: "Passed",
  failed: "Failed",
  running: "Running",
  pending: "Pending",
  cancelled: "Cancelled",
  neutral: "Skipped",
};

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/**
 * Concise summary of a commit's CI checks, using commas (per DESIGN.md):
 * e.g. "3/4 checks passed, build failed", "2/2 checks passed", "test running".
 */
export function ciSummaryText(ci: CommitCi): string {
  const checks = ci.checks;
  if (!checks.length) return CHECK_STATE_LABEL[ci.state];

  const counted = checks.filter((c) => c.state !== "neutral");
  if (!counted.length) return `${plural(checks.length, "check")} skipped`;

  const total = counted.length;
  const passed = counted.filter((c) => c.state === "passed").length;
  const failed = counted.filter((c) => c.state === "failed");
  const running = counted.filter((c) => c.state === "running");
  const pending = counted.filter((c) => c.state === "pending");
  const cancelled = counted.filter((c) => c.state === "cancelled");

  if (ci.state === "passed") {
    return total === 1 ? "1 check passed" : `${passed}/${total} checks passed`;
  }

  const parts: string[] = [];
  if (total > 1 && passed > 0) {
    parts.push(`${passed}/${total} checks passed`);
  }

  const describe = (list: typeof counted, verb: string) => {
    if (!list.length) return;
    if (list.length === 1) parts.push(`${list[0].name} ${verb}`);
    else if (total === list.length) parts.push(`${plural(list.length, "check")} ${verb}`);
    else parts.push(`${list.length} ${verb}`);
  };

  describe(failed, "failed");
  describe(running, "running");
  describe(pending, "pending");
  describe(cancelled, "cancelled");

  return parts.join(", ") || CHECK_STATE_LABEL[ci.state];
}

/** Worst CI state across a gathering of commits, or null when none have CI. */
export function aggregateCommitsCi(commits: readonly Pick<GraphCommit, "ci">[]): CommitCiState | null {
  let best: CommitCiState | null = null;
  for (const c of commits) {
    const s = c.ci?.state;
    if (!s) continue;
    if (best === null || RANK[s] < RANK[best]) best = s;
  }
  return best;
}

/** Allow only `http:` / `https:` URLs for external forge links (blocks `javascript:` / `data:`). */
export function safeHttpUrl(url?: string | null): string | null {
  if (!url) return null;
  const trimmed = url.trim();
  return /^https?:\/\//i.test(trimmed) ? trimmed : null;
}

/** Elapsed duration between two RFC 3339 timestamps, e.g. "42s" or "2m 15s". */
export function formatCheckDuration(startedAt?: string | null, finishedAt?: string | null): string | null {
  if (!startedAt || !finishedAt) return null;
  const s = Date.parse(startedAt);
  const e = Date.parse(finishedAt);
  if (!Number.isFinite(s) || !Number.isFinite(e) || e < s) return null;
  const secs = Math.round((e - s) / 1000);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  if (mins < 60) return rem ? `${mins}m ${rem}s` : `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const rmins = mins % 60;
  return rmins ? `${hrs}h ${rmins}m` : `${hrs}h`;
}

/** Overlay fresher live `commit_ci_updated` snapshots onto a lane's commits. */
export function overlayCommitCi(
  commits: GraphCommit[],
  live: Record<string, CommitCi> | undefined,
): GraphCommit[] {
  if (!live || !commits.length) return commits;
  let changed = false;
  const next = commits.map((c) => {
    const fresh = live[c.sha];
    if (!fresh) return c;
    if (c.ci && c.ci.updated_at > fresh.updated_at) return c;
    if (c.ci === fresh) return c;
    changed = true;
    return { ...c, ci: fresh };
  });
  return changed ? next : commits;
}
