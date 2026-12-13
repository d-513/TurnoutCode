// Presentation helpers shared across features. OWNER: W5.
import type { Block, BlockDependency, BlockKind, BlockStatus, HarnessKind, NodeStatus } from "../bindings";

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
