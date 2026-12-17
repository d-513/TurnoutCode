// What of a branch's folder the Hub does not have yet, in words (`lib/sync.ts`). Synced is plain
// text; what needs the user is amber, a failed sync red; a running one has the shunting bar.
import { useEffect, useState } from "react";
import type { ProjectId } from "../bindings";
import { summarize } from "../lib/sync";
import { useApp } from "../store/app";
import { cx, Spinner, useHint } from "./ui";

export function useBranchSync(projectId: ProjectId, branch: string) {
  const view = useApp((s) => s.sync[projectId]?.[branch]);
  const mode = useApp((s) => s.syncMode);
  const node = useApp((s) => (view ? s.nodes?.find((n) => n.id === view.node_id) : undefined));
  const online = node ? node.status === "online" || node.status === "draining" : (view?.node_online ?? false);
  // "12s ago" has to move on by itself.
  const [, tick] = useState(0);
  useEffect(() => {
    if (!view?.sync.synced_at) return;
    const t = setInterval(() => tick((n) => n + 1), 10_000);
    return () => clearInterval(t);
  }, [view?.sync.synced_at]);
  const summary = summarize(view, { online, mode });
  const files = (view?.sync.files ?? []).slice(0, 20).map((f) => `${f.kind === "added" ? "+" : f.kind === "deleted" ? "−" : "~"} ${f.path}`);
  const more = view && view.sync.files_total > files.length ? `\n… and ${view.sync.files_total - files.length} more` : "";
  return { view, summary, mode, online, title: files.length ? files.join("\n") + more : undefined };
}

export const toneClass = (tone: "quiet" | "warn" | "err") => (tone === "err" ? "text-err" : tone === "warn" ? "text-warn" : "text-muted");

/**
 * `line`: always says how it is (also "Synced 12s ago"). `short`: only when something needs
 * looking at, in few words, for lanes and lists.
 */
export function SyncNote({ projectId, branch, size = "line", className }: { projectId: ProjectId; branch: string; size?: "line" | "short"; className?: string }) {
  const { view, summary, title } = useBranchSync(projectId, branch);
  const hint = useHint();
  if (!view) return null;
  const text = size === "short" ? summary.short : summary.text;
  if (!text) return null;
  return (
    <span className={cx("inline-flex min-w-0 items-center gap-1.5", toneClass(summary.tone), className)} {...hint(title)} role="status" data-testid="sync-note">
      {summary.running ? <Spinner /> : null}
      <span className="truncate">{text}</span>
    </span>
  );
}
