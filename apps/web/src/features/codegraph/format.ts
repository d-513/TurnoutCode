// Pure formatting and presentation helpers for Turnout's Code Graph page.
import type { CodeGraphState, CodeGraphStatus } from "../../bindings";

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || ms < 0) return "";
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return `${mins}m ${secs}s`;
}

export function stateLabel(s: CodeGraphStatus): string {
  switch (s.state) {
    case "disabled":
      return "Disabled";
    case "idle":
      return s.last_indexed_at ? "Indexed" : "Ready";
    case "indexing": {
      const phase = s.phase ?? "indexing";
      if (s.files_total > 0) {
        return `Indexing (${phase}, ${s.files_done} of ${s.files_total} files)`;
      }
      return `Indexing (${phase})`;
    }
    case "error":
      return "Indexing failed";
  }
}

export function stateTone(state: CodeGraphState): string {
  switch (state) {
    case "error":
      return "text-err";
    case "indexing":
      return "text-fg";
    case "idle":
      return "text-fg";
    case "disabled":
      return "text-muted";
  }
}

export function parseExcludes(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function formatExcludes(globs: readonly string[]): string {
  return globs.join(", ");
}

export function sortedLanguages(languages: Record<string, number>): Array<[string, number]> {
  return Object.entries(languages).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}
