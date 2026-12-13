// Projects command center: repositories, sync state, active sessions, PRs + CI, and branch
// quick actions. OWNER: W5 (Team C).
import { useEffect, useState } from "react";
import type { BranchLane, Project } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { loadGraph, loadProjects, notify, useApp } from "../../store/app";
import { href } from "../../lib/router";
import { isQuarantineBranch, relativeTime } from "../../lib/format";
import { PageHeader } from "../../components/Layout";
import { Button, cx, Dot, EmptyState, ErrorLine, IconButton, Monogram, Skeleton } from "../../components/ui";
import { BehindBadge, CiDot, PrBadge, QuarantineBadge, StatusDot } from "../../components/status";
import { IconBranch, IconCheck, IconChevron, IconPlus, IconPR, IconProjects, IconRefresh } from "../../components/icons";
import { CreateProjectModal } from "./CreateProjectModal";
import { PrActions } from "./PrActions";

const MAX_BRANCHES = 5;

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

  const newProject = (
    <Button variant="primary" icon={<IconPlus size={14} />} onClick={() => setCreating(true)}>
      New project
    </Button>
  );

  return (
    <>
      <PageHeader
        title="Projects"
        subtitle={projects ? `${projects.length} ${projects.length === 1 ? "repository" : "repositories"}` : undefined}
        actions={
          <>
            <IconButton label="Refresh" size="md" onClick={refresh} disabled={refreshing}>
              <IconRefresh size={15} className={refreshing ? "animate-spin" : undefined} />
            </IconButton>
            {newProject}
          </>
        }
      />
      <div className="mx-auto w-full max-w-6xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error} />
        {projects === null && !error ? (
          <div className="grid gap-3 xl:grid-cols-2" aria-busy="true" aria-label="Loading projects">
            {[0, 1].map((i) => (
              <Skeleton key={i} className="h-36 rounded-xl" />
            ))}
          </div>
        ) : projects?.length === 0 ? (
          <EmptyState
            icon={<IconProjects size={18} />}
            title="No projects yet"
            description="Mirror a Git repository into the Hub, then start chats and sessions on any of your nodes."
            action={newProject}
          />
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
  const [syncing, setSyncing] = useState(false);
  useEffect(() => {
    loadGraph(project.id).catch((e) => setError(errorMessage(e)));
  }, [project.id]);

  const sync = async () => {
    setSyncing(true);
    try {
      const r = await api.syncProject(project.id);
      await loadGraph(project.id);
      const moved = r.updated_branches.length;
      notify("info", moved ? `${project.name}: ${moved} branch${moved === 1 ? "" : "es"} updated from origin` : `${project.name} is up to date`);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setSyncing(false);
    }
  };

  const lanes = graph?.lanes ?? [];
  const main = lanes.find((l) => l.branch === project.default_branch);
  const branches = lanes.filter((l) => l.branch !== project.default_branch).sort((a, b) => lastTouched(b) - lastTouched(a));
  const sessions = lanes.flatMap((l) => l.blocks);
  const running = sessions.filter((b) => b.status === "running").length;
  const waiting = sessions.filter((b) => b.status === "needs_approval").length;
  const prs = lanes.flatMap((l) => (l.pr && (l.pr.state === "open" || l.pr.state === "draft") ? [l.pr] : []));
  const repo = project.github_owner && project.github_repo ? `${project.github_owner}/${project.github_repo}` : project.origin_url;
  const projectHref = href({ name: "project", projectId: project.id });

  return (
    <section className="group/card flex flex-col overflow-hidden rounded-xl border border-line bg-surface shadow-card transition-colors duration-150 hover:border-line-strong">
      {/* Identity */}
      <div className="flex items-center gap-3 px-4 pt-3.5 pb-3">
        <Monogram name={project.name} size={32} />
        <a href={projectHref} className="group/title min-w-0 flex-1">
          <h2 className="flex items-center gap-1 truncate text-sm font-semibold text-fg">
            <span className="truncate">{project.name}</span>
            <IconChevron size={13} className="shrink-0 text-ghost transition-transform duration-150 group-hover/title:translate-x-0.5 group-hover/title:text-muted" />
          </h2>
          <p className="truncate font-mono text-2xs text-faint">{repo ?? "local repository"}</p>
        </a>
        {project.origin_url ? (
          <IconButton label="Sync with origin" onClick={sync} disabled={syncing}>
            <IconRefresh size={14} className={syncing ? "animate-spin" : undefined} />
          </IconButton>
        ) : null}
      </div>

      {/* Vital signs */}
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 px-4 pb-3 text-2xs text-muted">
        <span className="inline-flex items-center gap-1 font-mono text-fg/80" title="Default branch">
          <IconBranch size={11} className="text-faint" />
          {project.default_branch}
        </span>
        <OriginState project={project} main={main} loaded={!!graph} />
        <Sep />
        <span className={cx("inline-flex items-center gap-1.5", running ? "text-fg" : "text-faint")} title={`${running} running, ${waiting} awaiting approval`}>
          <Dot tone={running ? "info" : "muted"} pulse={running > 0} className={cx("size-1.5", !running && "opacity-50")} />
          <span className="tabular-nums">{running}</span> running
        </span>
        {waiting ? (
          <span className="inline-flex items-center gap-1.5 text-warn">
            <Dot tone="warn" className="size-1.5" />
            <span className="tabular-nums">{waiting}</span> awaiting approval
          </span>
        ) : null}
        <Sep />
        <span className={cx("inline-flex items-center gap-1.5", prs.length ? "text-muted" : "text-faint")}>
          <IconPR size={11} />
          <span className="tabular-nums">{prs.length}</span> open PR{prs.length === 1 ? "" : "s"}
          {prs.length ? (
            <span className="inline-flex items-center gap-0.5">
              {prs.slice(0, 6).map((pr) => (
                <CiDot key={pr.pr_number} pr={pr} />
              ))}
            </span>
          ) : null}
        </span>
        <span className="ml-auto text-faint">Created {relativeTime(project.created_at)}</span>
      </div>

      {/* Branches */}
      {error ? (
        <p className="border-t border-line px-4 py-2.5 text-xs text-err">{error}</p>
      ) : branches.length ? (
        <ul className="border-t border-line py-1">
          {branches.slice(0, MAX_BRANCHES).map((lane) => (
            <BranchRow key={lane.branch} projectId={project.id} projectHref={projectHref} lane={lane} />
          ))}
          {branches.length > MAX_BRANCHES ? (
            <li>
              <a href={projectHref} className="block px-4 py-1.5 text-2xs text-faint transition-colors hover:text-fg">
                +{branches.length - MAX_BRANCHES} more branches
              </a>
            </li>
          ) : null}
        </ul>
      ) : graph ? (
        <p className="border-t border-line px-4 py-2.5 text-2xs text-faint">No branches besides {project.default_branch} yet.</p>
      ) : (
        <div className="border-t border-line px-4 py-3">
          <Skeleton className="h-3 w-2/3" />
        </div>
      )}
    </section>
  );
}

function BranchRow({ projectId, projectHref, lane }: { projectId: string; projectHref: string; lane: BranchLane }) {
  const last = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];
  return (
    <li className="group/row flex min-h-9 flex-wrap items-center gap-x-2 gap-y-1 px-4 py-1 transition-colors hover:bg-white/[0.025]">
      {last ? <StatusDot status={last.status} /> : <Dot tone="muted" className="size-1.5 opacity-50" />}
      <a href={projectHref} className="min-w-0 flex-1 truncate font-mono text-xs text-muted transition-colors hover:text-fg">
        {lane.branch}
      </a>
      {isQuarantineBranch(lane.branch) ? <QuarantineBadge /> : null}
      <BehindBadge lane={lane} />
      {lane.pr ? <PrBadge pr={lane.pr} /> : null}
      <PrActions projectId={projectId} lane={lane} compact />
    </li>
  );
}

function OriginState({ project, main, loaded }: { project: Project; main?: BranchLane; loaded: boolean }) {
  if (!project.origin_url) return <span className="text-faint">No origin</span>;
  if (main && main.behind_origin > 0) return <BehindBadge lane={main} />;
  if (!loaded) return null;
  return (
    <span className="inline-flex items-center gap-1 text-faint" title="Default branch matches origin">
      <IconCheck size={10} className="text-ok/60" />
      In sync
    </span>
  );
}

function Sep() {
  return <span aria-hidden className="h-3 w-px bg-line-strong" />;
}

function lastTouched(lane: BranchLane): number {
  return lane.blocks.reduce((m, b) => Math.max(m, b.updated_at), 0);
}
