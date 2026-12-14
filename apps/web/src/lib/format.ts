// Presentation helpers shared across features. OWNER: W5.
import type { Block, BlockDependency, BlockKind, BlockStatus, Effort, HarnessKind, NodeStatus } from "../bindings";

export const HARNESSES: { kind: HarnessKind; label: string; local: boolean }[] = [
  { kind: "claude_code", label: "Claude Code", local: false },
  { kind: "codex", label: "Codex", local: false },
  { kind: "gemini", label: "Gemini", local: false },
  { kind: "antigravity", label: "Antigravity", local: false },
  { kind: "ollama", label: "Ollama", local: true },
  { kind: "llama_cpp", label: "llama.cpp", local: true },
  { kind: "lm_studio", label: "LM Studio", local: true },
];

export function harnessLabel(h: HarnessKind): string {
  return HARNESSES.find((x) => x.kind === h)?.label ?? h;
}

export const EFFORT_LABEL: Record<Effort, string> = { low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max" };

/** Effort steps each agent has, weakest first. Its model may have fewer: the daemon then takes the nearest one and says so. */
export const EFFORTS: Record<HarnessKind, Effort[]> = {
  claude_code: ["low", "medium", "high", "xhigh", "max"],
  codex: ["low", "medium", "high", "xhigh"],
  gemini: [],
  antigravity: ["low", "medium", "high", "xhigh"],
  ollama: ["low", "medium", "high", "max"],
  llama_cpp: ["low", "medium", "high", "max"],
  lm_studio: ["low", "medium", "high", "max"],
};

/** Choices for an effort picker; `""` = the agent's default. */
export function effortOptions(h: HarnessKind, current?: Effort | null): { value: Effort | ""; label: string; hint?: string }[] {
  // Kept from another agent: still shown, since it is still what is asked for.
  const steps = current && EFFORTS[h].length && !EFFORTS[h].includes(current) ? [...EFFORTS[h], current] : EFFORTS[h];
  return [{ value: "", label: "Default effort", hint: `What ${harnessLabel(h)} is set to` }, ...steps.map((e) => ({ value: e, label: EFFORT_LABEL[e] }))];
}

export const KIND_LABEL: Record<BlockKind, string> = { chat: "Chat", task: "Task", plan: "Plan", merge: "Merge" };

export const STATUS_LABEL: Record<BlockStatus, string> = {
  planned: "Planned",
  blocked: "Blocked",
  queued_for_lease: "Queued",
  running: "Running",
  needs_approval: "Needs approval",
  completed: "Completed",
  failed: "Failed",
  merged: "Merged",
};

/** Tailwind text/bg tone per status (see `@theme` tokens in index.css). */
export const STATUS_TONE: Record<BlockStatus, Tone> = {
  planned: "muted",
  blocked: "muted",
  queued_for_lease: "info",
  running: "info",
  needs_approval: "warn",
  completed: "ok",
  failed: "err",
  merged: "merge",
};

export const NODE_TONE: Record<NodeStatus, Tone> = {
  online: "ok",
  offline: "muted",
  provisioning: "info",
  destroying: "warn",
  draining: "warn",
};

export type Tone = "muted" | "info" | "ok" | "warn" | "err" | "merge" | "accent";

export type VisualWeight = "micro_dot" | "pill" | "card";

/** Mirror of `Block::visual_weight` in crates/protocol/src/model.rs. */
export function baseWeight(b: Pick<Block, "files_changed" | "kind" | "lines_added" | "lines_deleted">): VisualWeight {
  if (b.files_changed === 0 && b.kind !== "plan") return "micro_dot";
  if (b.files_changed >= 5 || b.lines_added + b.lines_deleted >= 200) return "card";
  return "pill";
}

/** Blueprint §6: dependency parents and approval gates are promoted to full cards. */
export function visualWeight(b: Block, deps: BlockDependency[]): VisualWeight {
  if (b.status === "needs_approval") return "card";
  if (deps.some((d) => d.parent_block_id === b.id || (d.child_block_id === b.id && d.require_approval))) return "card";
  return baseWeight(b);
}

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

/** `feat/auth-api` → `feat-auth-api` (preview host label). */
export function slug(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}
