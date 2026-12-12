// Project page: Branch Graph (desktop) / branch list (mobile) + new-block entry. OWNER: W5.
import { useEffect, useState } from "react";
import { errorMessage } from "../../api/client";
import { loadGraph, loadNodes, loadProjects, useApp } from "../../store/app";
import { PageHeader } from "../../components/Layout";
import { Badge, Button, cx, Empty, ErrorLine, Spinner } from "../../components/ui";
import { BehindBadge } from "../../components/status";
import { IconGraph, IconMenu, IconPlus, IconRefresh } from "../../components/icons";
import { BranchGraph, BranchList } from "./BranchGraph";
import { NewBlockModal } from "./NewBlockModal";

type ViewMode = "graph" | "list";
const narrow = () => typeof window !== "undefined" && window.matchMedia?.("(max-width: 640px)").matches;

export function ProjectView({ projectId }: { projectId: string }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const nodes = useApp((s) => s.nodes);
  const [mode, setMode] = useState<ViewMode>(() => (narrow() ? "list" : "graph"));
  const [collapse, setCollapse] = useState(false);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = () => {
    setBusy(true);
    setError(null);
    loadGraph(projectId)
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
  };
  useEffect(() => {
    if (!projectsLoaded) loadProjects().catch(() => {});
    if (!nodes) loadNodes().catch(() => {});
    refresh();
  }, [projectId]);

  if (projectsLoaded && !project) {
    return (
      <div className="p-6">
        <Empty title="Project not found">
          <a href="#/projects" className="text-accent">
            Back to projects
          </a>
        </Empty>
      </div>
    );
  }

  const main = graph?.lanes.find((l) => l.branch === project?.default_branch);
  const blockCount = graph?.lanes.reduce((n, l) => n + l.blocks.length, 0) ?? 0;

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        back="#/projects"
        title={project?.name ?? "…"}
        subtitle={
          project ? (
            <span className="flex flex-wrap items-center gap-1.5">
              <span className="font-mono">{project.origin_url ?? "local repository"}</span>
              {main ? <BehindBadge lane={main} /> : null}
              {graph ? (
                <Badge>
                  {graph.lanes.length} branches · {blockCount} blocks
                </Badge>
              ) : null}
            </span>
          ) : null
        }
        actions={
          <>
            <div className="flex rounded-md border border-line-strong p-0.5" role="group" aria-label="View">
              {(["graph", "list"] as const).map((m) => (
                <button
                  key={m}
                  type="button"
                  aria-pressed={mode === m}
                  onClick={() => setMode(m)}
                  className={cx("flex h-6 items-center gap-1 rounded px-2 text-xs", mode === m ? "bg-hover text-fg" : "text-muted")}
                >
                  {m === "graph" ? <IconGraph size={13} /> : <IconMenu size={13} />}
                  {m === "graph" ? "Graph" : "List"}
                </button>
              ))}
            </div>
            {mode === "graph" ? (
              <Button size="sm" variant="ghost" aria-pressed={collapse} onClick={() => setCollapse((c) => !c)}>
                {collapse ? "Show chats" : "Collapse chats"}
              </Button>
            ) : null}
            <Button size="sm" variant="ghost" aria-label="Refresh" onClick={refresh} busy={busy}>
              {busy ? null : <IconRefresh size={14} />}
            </Button>
            <Button variant="primary" onClick={() => setCreating(true)} disabled={!project}>
              <IconPlus size={14} /> New block
            </Button>
          </>
        }
      />
      <div className="min-h-0 flex-1 overflow-auto">
        <div className={error ? "p-4" : ""}>
          <ErrorLine error={error} />
        </div>
        {!graph && !error ? (
          <div className="flex items-center gap-2 p-6 text-muted">
            <Spinner /> Loading branch graph…
          </div>
        ) : graph && project ? (
          graph.lanes.length === 0 ? (
            <div className="p-6">
              <Empty
                title="No blocks yet"
                action={
                  <Button variant="primary" onClick={() => setCreating(true)}>
                    <IconPlus size={14} /> New block
                  </Button>
                }
              >
                Start a chat, task or plan. Each block runs on a branch lease on one of your nodes.
              </Empty>
            </div>
          ) : mode === "graph" ? (
            <BranchGraph project={project} graph={graph} nodes={nodes ?? []} collapseDots={collapse} />
          ) : (
            <BranchList project={project} graph={graph} />
          )
        ) : null}
      </div>
      {creating && project ? (
        <NewBlockModal project={project} graph={graph} nodes={nodes ?? []} onClose={() => setCreating(false)} />
      ) : null}
    </div>
  );
}
