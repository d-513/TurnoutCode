// Pure: what to say about a branch folder that the Hub may not have yet (the node's report,
// `BranchSyncView`). Amber is for what needs the user: manual mode with work waiting, a failed
// sync, an offline node. An automatic sync that is just about to happen is quiet text.
import type { BranchSyncView, SyncMode, SyncProgress } from "../bindings";
import { relativeTime } from "./format";

export type SyncTone = "quiet" | "warn" | "err";

export interface SyncSummary {
  /** Something is not on the Hub, a sync is running, or the last one failed. */
  attention: boolean;
  /** A sync is running right now. */
  running: boolean;
  tone: SyncTone;
  /** "3 files not synced yet", "Syncing: sending 2 of 5 files", "Synced 12 s ago". */
  text: string;
  /** Short form for dense places (a lane): "3 not synced". Empty when there is nothing to say. */
  short: string;
}

const n = (count: number, one: string) => `${count.toLocaleString()} ${one}${count === 1 ? "" : "s"}`;

export function bytesText(b: number): string {
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(b < 10240 ? 1 : 0)} KB`;
  return `${(b / 1024 / 1024).toFixed(b < 10 * 1024 * 1024 ? 1 : 0)} MB`;
}

const PHASES: Record<SyncProgress["phase"], string> = {
  snapshot: "Looking at what changed",
  pushing: "Pushing commits",
  uploading: "Sending files",
  committing: "Telling the Hub",
  done: "Done",
  failed: "Failed",
};

/** One line for a sync in progress: the phase and, while sending, how far it is. */
export function progressText(p: SyncProgress): string {
  if (p.phase === "failed") return `Sync failed: ${(p.error ?? "unknown error").replace(/\.$/, "")}`;
  if (p.phase === "uploading" && p.blobs_total > 0) {
    return `Sending files: ${p.blobs_done} of ${p.blobs_total} (${bytesText(p.bytes_done)} of ${bytesText(p.bytes_total)})`;
  }
  return p.phase === "done" ? "Synced" : `${PHASES[p.phase]}…`;
}

/** 0..1 of the bytes sent, or null when that isn't known. */
export function progressFraction(p: SyncProgress | null | undefined): number | null {
  if (!p || p.phase !== "uploading" || p.bytes_total <= 0) return null;
  return Math.min(1, p.bytes_done / p.bytes_total);
}

export function whatIsMissing(v: BranchSyncView): string {
  const s = v.sync;
  const parts: string[] = [];
  if (s.files_total > 0) parts.push(`${n(s.files_total, "file")}`);
  if (s.unpushed_commits > 0) parts.push(`${n(s.unpushed_commits, "commit")}`);
  return parts.join(" and ");
}

/**
 * `online`: whether the node is connected now (from the node list, which changes before the
 * view does). `mode`: the Hub setting.
 */
export function summarize(v: BranchSyncView | null | undefined, o: { online: boolean; mode: SyncMode; now?: number }): SyncSummary {
  const none: SyncSummary = { attention: false, running: false, tone: "quiet", text: "", short: "" };
  if (!v) return none;
  const s = v.sync;
  const now = o.now ?? Date.now();
  const missing = whatIsMissing(v);
  const unsynced = s.files_total > 0 || s.unpushed_commits > 0 || s.recorded_offline;
  const since = s.synced_at ? `last synced ${relativeTime(s.synced_at, now)}` : "never synced";
  const total = s.files_total + s.unpushed_commits;
  const short = total > 0 ? `${total} not synced` : s.recorded_offline ? "not synced" : "";

  if (!o.online) {
    return {
      attention: unsynced,
      running: false,
      tone: unsynced ? "warn" : "quiet",
      text: unsynced
        ? `${v.node_name} is offline: ${missing || "its work"} not synced yet, ${since}`
        : `${v.node_name} is offline, ${since}`,
      short: unsynced ? short || "offline" : "",
    };
  }
  const p = s.progress;
  if (p && p.phase === "failed") {
    return { attention: true, running: false, tone: "err", text: progressText(p), short: short || "sync failed" };
  }
  if (p && p.phase !== "done") {
    return { attention: true, running: true, tone: "quiet", text: progressText(p!), short: "syncing" };
  }
  if (s.recorded_offline) {
    return { attention: true, running: false, tone: "warn", text: `Not synced yet: the Hub could not be reached. The work is safe on ${v.node_name}`, short };
  }
  if (unsynced || s.waiting) {
    const manual = o.mode === "manual";
    return {
      attention: true,
      running: false,
      tone: manual ? "warn" : "quiet",
      text: unsynced ? `${missing} not synced yet` : "Changes to sync",
      short: manual ? short || "not synced" : "",
    };
  }
  return { attention: false, running: false, tone: "quiet", text: s.synced_at ? `Synced ${relativeTime(s.synced_at, now)}` : "Synced", short: "" };
}

/** Change of each path the Hub doesn't have: the Explorer and the Changes list mark these. */
export function unsyncedPaths(v: BranchSyncView | null | undefined): Map<string, "added" | "modified" | "deleted"> {
  return new Map((v?.sync.files ?? []).map((f) => [f.path, f.kind]));
}
