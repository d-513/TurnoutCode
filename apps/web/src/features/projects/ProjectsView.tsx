// Projects dashboard: list, create, sync status, behind-origin and PR quick actions. OWNER: W5.
import { useEffect, useState } from "react";
import type { Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { loadGraph, loadProjects, useApp } from "../../store/app";
import { href } from "../../lib/router";
import { isQuarantineBranch, relativeTime } from "../../lib/format";
import { PageHeader } from "../../components/Layout";
import { Badge, Button, Empty, ErrorLine, Spinner } from "../../components/ui";
import { BehindBadge, PrBadge, QuarantineBadge, StatusBadge } from "../../components/status";
import { IconChevron, IconPlus, IconRefresh } from "../../components/icons";
import { CreateProjectModal } from "./CreateProjectModal";
import { PrActions } from "./PrActions";

export function ProjectsView() {
  const projects = useApp((s) => s.projects);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const refresh = () => {
    setRefreshing(true);
    setError(null);
    loadProjects()
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setRefreshing(false));
  };
  useEffect(refresh, []);

  return (
    <>
      <PageHeader
        title="Projects"
        subtitle={projects ? `${projects.length} project${projects.length === 1 ? "" : "s"}` : undefined}
        actions={
          <>
            <Button variant="ghost" size="sm" aria-label="Refresh" onClick={refresh} busy={refreshing}>
              {refreshing ? null : <IconRefresh size={14} />}
            </Button>
            <Button variant="primary" onClick={() => setCreating(true)}>
              <IconPlus size={14} />
              New project
            </Button>
          </>
        }
      />
      <div className="p-4 md:p-6">
        <ErrorLine error={error} />
        {projects === null && !error ? (
          <div className="flex items-center gap-2 text-muted">
            <Spinner /> Loading projects…
          </div>
        ) : projects?.length === 0 ? (
          <Empty
            title="No projects yet"
            action={
              <Button variant="primary" onClick={() => setCreating(true)}>
                <IconPlus size={14} /> New project
              </Button>
            }
          >
            Mirror a GitHub repository into the Hub to start running blocks on any of your machines.
          </Empty>
        ) : (
          <div className="grid gap-3 xl:grid-cols-2">
            {projects?.map((p) => <ProjectCard key={p.id} project={p} />)}
          </div>
        )}
      </div>
      {creating ? <CreateProjectModal onClose={() => setCreating(false)} /> : null}
    </>
  );
}

function ProjectCard({ project }: { project: Project }) {
  const graph = useApp((s) => s.graphs[project.id]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    loadGraph(project.id).catch((e) => setError(errorMessage(e)));
  }, [project.id]);

  const lanes = graph?.lanes ?? [];
  const main = lanes.find((l) => l.branch === project.default_branch);
  const branches = lanes.filter((l) => l.branch !== project.default_branch);
  const running = lanes.flatMap((l) => l.blocks).filter((b) => b.status === "running").length;
  const waiting = lanes.flatMap((l) => l.blocks).filter((b) => b.status === "needs_approval").length;
  const repo = project.github_owner && project.github_repo ? `${project.github_owner}/${project.github_repo}` : project.origin_url;

  return (
    <section className="rounded-lg border border-line bg-surface">
      <a
        href={href({ name: "project", projectId: project.id })}
        className="flex items-start justify-between gap-3 rounded-t-lg px-4 py-3 hover:bg-hover/50"
      >
        <div className="min-w-0">
          <h2 className="truncate text-sm font-semibold">{project.name}</h2>
          <p className="truncate font-mono text-[11px] text-muted">{repo ?? "local repository"}</p>
        </div>
        <IconChevron className="mt-1 shrink-0 text-faint" />
      </a>
      <div className="flex flex-wrap items-center gap-1.5 border-t border-line px-4 py-2 text-[11px] text-muted">
        <Badge>{project.default_branch}</Badge>
        {!project.origin_url ? (
          <Badge>No origin</Badge>
        ) : main && main.behind_origin > 0 ? (
          <BehindBadge lane={main} />
        ) : graph ? (
          <Badge tone="ok">In sync</Badge>
        ) : null}
        {running ? <Badge tone="info">{running} running</Badge> : null}
        {waiting ? <Badge tone="warn">{waiting} awaiting approval</Badge> : null}
        <span className="ml-auto">created {relativeTime(project.created_at)}</span>
      </div>
      {error ? (
        <p className="border-t border-line px-4 py-2 text-xs text-err">{error}</p>
      ) : branches.length ? (
        <ul className="divide-y divide-line border-t border-line">
          {branches.slice(0, 6).map((lane) => {
            const last = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];
            return (
              <li key={lane.branch} className="flex flex-wrap items-center gap-2 px-4 py-2">
                <a
                  href={href({ name: "project", projectId: project.id })}
                  className="min-w-0 flex-1 truncate font-mono text-xs hover:text-accent"
                >
                  {lane.branch}
                </a>
                {isQuarantineBranch(lane.branch) ? <QuarantineBadge /> : null}
                <BehindBadge lane={lane} />
                {lane.pr ? <PrBadge pr={lane.pr} /> : null}
                {last ? <StatusBadge status={last.status} /> : null}
                <PrActions projectId={project.id} lane={lane} compact />
              </li>
            );
          })}
          {branches.length > 6 ? (
            <li className="px-4 py-2 text-xs text-muted">+{branches.length - 6} more branches</li>
          ) : null}
        </ul>
      ) : null}
    </section>
  );
}
