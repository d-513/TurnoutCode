import { describe, expect, it } from "vitest";
import type { CommitCi, CommitCiCheck, CommitCiState, GraphCommit } from "../bindings";
import { aggregateCommitsCi, ciSummaryText, formatCheckDuration, overlayCommitCi, safeHttpUrl } from "./ci";

const check = (name: string, state: CommitCiState): CommitCiCheck => ({
  name,
  state,
  result: state,
  url: null,
  title: null,
  started_at: null,
  finished_at: null,
});

const ci = (state: CommitCiState, checks: CommitCiCheck[], updated_at = 100): CommitCi => ({
  state,
  checks,
  updated_at,
});

describe("ciSummaryText", () => {
  it("formats passed, failed, running, pending, cancelled and neutral summaries with commas", () => {
    expect(ciSummaryText(ci("passed", [check("test", "passed")]))).toBe("1 check passed");
    expect(ciSummaryText(ci("passed", [check("test", "passed"), check("lint", "passed")]))).toBe("2/2 checks passed");
    expect(
      ciSummaryText(
        ci("failed", [
          check("build", "failed"),
          check("test", "passed"),
          check("lint", "passed"),
          check("docs", "passed"),
        ]),
      ),
    ).toBe("3/4 checks passed, build failed");
    expect(
      ciSummaryText(ci("failed", [check("build", "failed"), check("test", "failed"), check("lint", "passed")])),
    ).toBe("1/3 checks passed, 2 failed");
    expect(ciSummaryText(ci("running", [check("test", "running"), check("lint", "passed")]))).toBe(
      "1/2 checks passed, test running",
    );
    expect(ciSummaryText(ci("pending", [check("ci", "pending"), check("deploy", "pending")]))).toBe("2 checks pending");
    expect(ciSummaryText(ci("cancelled", [check("build", "cancelled")]))).toBe("build cancelled");
    expect(ciSummaryText(ci("neutral", [check("a", "neutral"), check("b", "neutral")]))).toBe("2 checks skipped");
  });
});

describe("aggregateCommitsCi", () => {
  it("returns the highest-priority CI state across gathered commits", () => {
    expect(aggregateCommitsCi([{ ci: null }, { ci: undefined }])).toBeNull();
    expect(aggregateCommitsCi([{ ci: ci("passed", []) }, { ci: ci("running", []) }])).toBe("running");
    expect(aggregateCommitsCi([{ ci: ci("passed", []) }, { ci: ci("failed", []) }, { ci: ci("running", []) }])).toBe(
      "failed",
    );
    expect(aggregateCommitsCi([{ ci: ci("passed", []) }, { ci: ci("cancelled", []) }])).toBe("cancelled");
  });
});

describe("formatCheckDuration", () => {
  it("formats elapsed duration cleanly", () => {
    expect(formatCheckDuration("2026-12-01T10:00:00Z", "2026-12-01T10:00:45Z")).toBe("45s");
    expect(formatCheckDuration("2026-12-01T10:00:00Z", "2026-12-01T10:02:15Z")).toBe("2m 15s");
    expect(formatCheckDuration("2026-12-01T10:00:00Z", "2026-12-01T11:05:00Z")).toBe("1h 5m");
    expect(formatCheckDuration("2026-12-01T10:00:00Z", null)).toBeNull();
    expect(formatCheckDuration("bad", "2026-12-01T10:00:00Z")).toBeNull();
  });
});

describe("safeHttpUrl", () => {
  it("allows http/https URLs and rejects javascript/data/empty URLs", () => {
    expect(safeHttpUrl("https://github.com/o/r/actions/runs/1")).toBe("https://github.com/o/r/actions/runs/1");
    expect(safeHttpUrl("http://localhost:3000/ci")).toBe("http://localhost:3000/ci");
    expect(safeHttpUrl("javascript:alert(1)")).toBeNull();
    expect(safeHttpUrl("data:text/html,hi")).toBeNull();
    expect(safeHttpUrl("   ")).toBeNull();
    expect(safeHttpUrl(null)).toBeNull();
  });
});

describe("overlayCommitCi", () => {
  const base: GraphCommit = { sha: "abc", parents: [], author: "Ann", subject: "s", at: 1, ci: null };
  it("overlays fresher snapshots and preserves referential equality when unchanged", () => {
    expect(overlayCommitCi([base], undefined)).toEqual([base]);
    const fresh = ci("passed", [check("test", "passed")], 200);
    const updated = overlayCommitCi([base], { abc: fresh });
    expect(updated[0].ci).toBe(fresh);
    const older = ci("running", [check("test", "running")], 150);
    const kept = overlayCommitCi(updated, { abc: older });
    expect(kept).toBe(updated);
  });
});
