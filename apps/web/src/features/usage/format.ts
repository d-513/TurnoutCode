// Pure formatting helpers for the Usage page (quota bars, reset countdowns, token & currency counts).
import type { HarnessUsage, UsageCredits, UsageStatus, UsageWindow } from "../../bindings";
import type { Tone } from "../../lib/format";

/** Format how long until a quota window resets: "in 1h 27m", "in 5d 23h", "soon". */
export function formatReset(resetsAt: number | null | undefined, now = Date.now()): string | null {
  if (resetsAt == null || !Number.isFinite(resetsAt)) return null;
  const diffSec = Math.round((resetsAt - now) / 1000);
  if (diffSec <= 60) return "resets soon";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `resets in ${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) return remMins > 0 ? `resets in ${hours}h ${remMins}m` : `resets in ${hours}h`;
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours > 0 ? `resets in ${days}d ${remHours}h` : `resets in ${days}d`;
}

/** Exact local timestamp for a reset tooltip. */
export function formatExactReset(resetsAt: number | null | undefined): string | undefined {
  if (resetsAt == null || !Number.isFinite(resetsAt)) return undefined;
  try {
    return new Date(resetsAt).toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    });
  } catch {
    return undefined;
  }
}

/** Convert a `used_percent` (0–100) into remaining quota percentage (100–0), rounded to 1 decimal. */
export function remainingPercent(usedPercent: number | null | undefined): number | null {
  if (usedPercent == null || !Number.isFinite(usedPercent)) return null;
  const clamped = Math.max(0, Math.min(100, usedPercent));
  return Math.round((100 - clamped) * 10) / 10;
}

/** Colour signal for a remaining-quota bar (DESIGN.md: ink normally, amber when low, red when almost empty). */
export function barTone(remainingPct: number | null | undefined): "ink" | "warn" | "err" {
  if (remainingPct == null) return "ink";
  if (remainingPct <= 5) return "err";
  if (remainingPct <= 20) return "warn";
  return "ink";
}

export function formatPercent(pct: number): string {
  const clamped = Math.max(0, Math.min(100, pct));
  return Number.isInteger(clamped) ? `${clamped}%` : `${clamped.toFixed(1)}%`;
}

export function formatCompactNumber(n: number): string {
  const abs = Math.abs(n);
  if (abs >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}B`;
  if (abs >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (abs >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(Math.round(n));
}

export function formatUsd(amount: number): string {
  return `$${amount.toFixed(2)}`;
}

/** Concise remaining-count summary for a window, e.g. "1,420 / 1,500 requests". */
export function formatWindowCounts(w: UsageWindow): string | null {
  if (w.unlimited) return "Unlimited";
  if (w.used != null && w.limit != null) {
    const rem = Math.max(0, w.limit - w.used);
    const remaining = Number.isInteger(rem) ? rem.toLocaleString() : rem.toFixed(1);
    const limit = Number.isInteger(w.limit) ? w.limit.toLocaleString() : w.limit.toFixed(1);
    return w.unit ? `${remaining} / ${limit} ${w.unit}` : `${remaining} / ${limit}`;
  }
  return null;
}

/** Concise one-line description of extra usage / credits. */
export function formatCredits(c: UsageCredits): string | null {
  if (c.unlimited) return "Unlimited credits";
  const fmtVal = (v: number) =>
    c.currency?.toUpperCase() === "USD"
      ? formatUsd(v)
      : c.currency
        ? `${Number.isInteger(v) ? v : v.toFixed(2)} ${c.currency}`
        : String(v);
  if (c.used != null && c.limit != null) {
    return `${fmtVal(c.used)} of ${fmtVal(c.limit)}`;
  }
  if (c.balance != null) {
    return `${fmtVal(c.balance)} balance`;
  }
  if (c.used != null && c.used > 0) {
    return `${fmtVal(c.used)} overage`;
  }
  if (c.note) return c.note;
  return c.enabled ? "Enabled" : null;
}

export function statusMeta(status: UsageStatus): { label: string; tone: Tone } {
  switch (status) {
    case "ok":
      return { label: "Active", tone: "muted" };
    case "not_signed_in":
      return { label: "Not signed in", tone: "warn" };
    case "error":
      return { label: "Failed", tone: "err" };
    case "unsupported":
      return { label: "No quota API", tone: "muted" };
    case "not_installed":
      return { label: "Not installed", tone: "muted" };
  }
}

/** Group windows by their optional `group` label, preserving server order. */
export function groupWindows(windows: UsageWindow[]): { group: string | null; detail: string | null; items: UsageWindow[] }[] {
  const groups: { group: string | null; detail: string | null; items: UsageWindow[] }[] = [];
  for (const w of windows) {
    const key = w.group ?? null;
    const existing = groups.find((g) => g.group === key);
    if (existing) {
      if (!existing.detail && w.detail) existing.detail = w.detail;
      existing.items.push(w);
    } else {
      groups.push({ group: key, detail: w.detail ?? null, items: [w] });
    }
  }
  return groups;
}

/** Split harnesses into active (reported usage), installed with status notes, and not installed. */
export function partitionUsage(harnesses: HarnessUsage[]) {
  const active: HarnessUsage[] = [];
  const otherInstalled: HarnessUsage[] = [];
  const notInstalled: HarnessUsage[] = [];
  for (const h of harnesses) {
    if (h.status === "ok") active.push(h);
    else if (h.status === "not_installed") notInstalled.push(h);
    else otherInstalled.push(h);
  }
  return { active, otherInstalled, notInstalled };
}
