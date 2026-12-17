import { describe, expect, it } from "vitest";
import type { BranchSyncView, SyncProgress } from "../bindings";
import { bytesText, progressFraction, progressText, summarize, unsyncedPaths } from "./sync";

const NOW = 1_000_000_000;
const view = (sync: Partial<BranchSyncView["sync"]> = {}): BranchSyncView => ({
  node_id: "n1",
  node_name: "laptop",
  node_online: true,
  node_last_seen: NOW,
  sync: { project_id: "p", branch: "main", files: [], files_total: 0, unpushed_commits: 0, waiting: false, recorded_offline: false, progress: null, synced_at: NOW - 12_000, ...sync },
});
const progress = (p: Partial<SyncProgress>): SyncProgress => ({ phase: "uploading", blobs_done: 0, blobs_total: 0, bytes_done: 0, bytes_total: 0, error: null, ...p });
const on = { online: true, mode: "automatic" as const, now: NOW };

describe("summarize", () => {
  it("says nothing is wrong when synced", () => {
    const s = summarize(view(), on);
    expect(s).toMatchObject({ attention: false, tone: "quiet", text: "Synced 12s ago", short: "" });
  });

  it("is amber for unsynced work in manual mode, quiet in automatic", () => {
    const v = view({ files_total: 3, unpushed_commits: 1 });
    const manual = summarize(v, { ...on, mode: "manual" });
    expect(manual).toMatchObject({ tone: "warn", text: "3 files and 1 commit not synced yet", short: "4 not synced" });
    const auto = summarize(v, on);
    expect(auto).toMatchObject({ attention: true, tone: "quiet", short: "" });
  });

  it("names the offline node and when it last synced", () => {
    const s = summarize(view({ files_total: 1 }), { ...on, online: false });
    expect(s.tone).toBe("warn");
    expect(s.text).toBe("laptop is offline: 1 file not synced yet, last synced 12s ago");
    expect(summarize(view(), { ...on, online: false }).tone).toBe("quiet");
  });

  it("shows progress while sending and the reason when it failed", () => {
    const sending = summarize(view({ files_total: 5, progress: progress({ blobs_done: 2, blobs_total: 5, bytes_done: 1_200_000, bytes_total: 4_000_000 }) }), on);
    expect(sending).toMatchObject({ running: true, text: "Sending files: 2 of 5 (1.1 MB of 3.8 MB)" });
    const failed = summarize(view({ files_total: 5, progress: progress({ phase: "failed", error: "hub rejected blob." }) }), on);
    expect(failed).toMatchObject({ tone: "err", text: "Sync failed: hub rejected blob" });
  });

  it("knows work recorded while the Hub was away", () => {
    const s = summarize(view({ recorded_offline: true, files_total: 2 }), on);
    expect(s.tone).toBe("warn");
    expect(s.text).toContain("could not be reached");
  });

  it("has nothing to say without a report", () => {
    expect(summarize(undefined, on).text).toBe("");
  });
});

describe("pieces", () => {
  it("formats bytes and fractions", () => {
    expect(bytesText(512)).toBe("512 B");
    expect(bytesText(2048)).toBe("2.0 KB");
    expect(progressFraction(progress({ bytes_done: 1, bytes_total: 4 }))).toBe(0.25);
    expect(progressFraction(progress({ phase: "pushing" }))).toBeNull();
    expect(progressText(progress({ phase: "pushing" }))).toBe("Pushing commits…");
  });

  it("maps unsynced paths", () => {
    const m = unsyncedPaths(view({ files: [{ path: "a.txt", kind: "added" }] }));
    expect(m.get("a.txt")).toBe("added");
    expect(unsyncedPaths(null).size).toBe(0);
  });
});
