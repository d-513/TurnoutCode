// Presentation helpers shared across features. OWNER: W5.
import type { BlockStatus, Effort, HarnessKind, NodeStatus } from "../bindings";

export const HARNESSES: { kind: HarnessKind; label: string }[] = [
  { kind: "claude_code", label: "Claude Code" },
  { kind: "codex", label: "Codex" },
  { kind: "antigravity", label: "Antigravity" },
  { kind: "opencode", label: "OpenCode" },
  { kind: "kimi", label: "Kimi Code" },
  { kind: "copilot", label: "GitHub Copilot" },
  { kind: "grok", label: "Grok Build" },
  { kind: "qwen", label: "Qwen Code" },
];

export function harnessLabel(h: HarnessKind): string {
  return HARNESSES.find((x) => x.kind === h)?.label ?? h;
}

export const ALL_EFFORTS: Effort[] = ["low", "medium", "high", "xhigh", "max"];
export const DEFAULT_EFFORT: Effort = "high";
export const EFFORT_LABEL: Record<Effort, string> = { low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max" };

/** Effort steps each agent has, weakest first. Its model may have fewer: the daemon then takes the nearest one and says so. */
export const EFFORTS: Record<HarnessKind, Effort[]> = {
  claude_code: ["low", "medium", "high", "xhigh", "max"],
  codex: ["low", "medium", "high", "xhigh"],
  antigravity: ["low", "medium", "high", "xhigh"],
  opencode: ["low", "medium", "high", "max"],
  // Kimi, Copilot and Qwen offer no effort setting over ACP (Copilot's is fixed when it starts).
  kimi: [],
  copilot: [],
  grok: ["low", "medium", "high", "xhigh"],
  qwen: [],
};

/** Resolve an effort for `h`: exact match, else nearest step (below first, then above), else `DEFAULT_EFFORT`. */
export function resolveEffort(h: HarnessKind, effort?: Effort | null): Effort {
  const want: Effort = effort && ALL_EFFORTS.includes(effort) ? effort : DEFAULT_EFFORT;
  const allowed = EFFORTS[h];
  if (!allowed.length || allowed.includes(want)) return want;
  const at = ALL_EFFORTS.indexOf(want);
  for (let i = at - 1; i >= 0; i--) {
    if (allowed.includes(ALL_EFFORTS[i])) return ALL_EFFORTS[i];
  }
  for (let i = at + 1; i < ALL_EFFORTS.length; i++) {
    if (allowed.includes(ALL_EFFORTS[i])) return ALL_EFFORTS[i];
  }
  return DEFAULT_EFFORT;
}


export const STATUS_LABEL: Record<BlockStatus, string> = {
  planned: "Planned",
  blocked: "Blocked",
  queued_for_lease: "Queued",
  running: "Running",
  needs_approval: "Needs you",
  completed: "Answered",
  failed: "Failed",
  stopped: "Stopped",
};

/**
 * The state as a word on screen. Answered says nothing (only the grey dot): it is what most chats are, so the word
 * told nobody anything (the user's call, 2026-12-20). `STATUS_LABEL` still names it for screen readers.
 */
export const statusWord = (s: BlockStatus): string | null => (s === "completed" ? null : STATUS_LABEL[s]);

/**
 * A chat in ink or in grey. What goes on or wants something (working, queued, needs you, failed) is ink; what is answered,
 * stopped or not begun is grey, so that on a list or the timeline the chats to look at stand out without any colour.
 */
export const inInk = (s: BlockStatus) => s === "running" || s === "queued_for_lease" || s === "needs_approval" || s === "failed";

/** Tailwind text/bg tone per status (see `@theme` tokens in index.css). */
export const STATUS_TONE: Record<BlockStatus, Tone> = {
  planned: "muted",
  blocked: "muted",
  queued_for_lease: "info",
  running: "info",
  needs_approval: "warn",
  completed: "muted",
  failed: "err",
  stopped: "muted",
};

export const NODE_TONE: Record<NodeStatus, Tone> = {
  online: "ok",
  offline: "muted",
  provisioning: "info",
  destroying: "warn",
  draining: "warn",
};

export type Tone = "muted" | "info" | "ok" | "warn" | "err" | "merge" | "accent";

export function relativeTime(ms: number, now = Date.now()): string {
  if (!ms) return "never";
  const d = Math.round((now - ms) / 1000);
  if (d < 0) return "just now";
  if (d < 10) return "just now";
  if (d < 60) return `${d}s ago`;
  if (d < 3600) return `${Math.floor(d / 60)}m ago`;
  if (d < 86400) return `${Math.floor(d / 3600)}h ago`;
  return `${Math.floor(d / 86400)}d ago`;
}

export function shortId(id: string | null | undefined, n = 8): string {
  if (!id) return "—";
  return id.length > n ? id.slice(-n) : id;
}

/** Quarantine lanes created by offline reconciliation: `<branch>-offline-<node>`. */
export function isQuarantineBranch(branch: string): boolean {
  return /-offline-[^/]+$/.test(branch);
}

/** How long something has gone on: "59s", "1m 24s", "1h 2m". */
export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  if (m < 1) return `${s}s`;
  return m < 60 ? `${m}m ${s % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}
