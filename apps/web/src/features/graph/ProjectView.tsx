// Project page: the branch timeline, the All branches panel, and refreshing from origin.
// OWNER: W5 (Team 2).
import { useCallback, useEffect, useRef, useState } from "react";
import { errorMessage } from "../../api/client";
import { href } from "../../lib/router";
import { loadGraph, loadNodes, loadProjects, notify, syncProject, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { PageHeader } from "../../components/Layout";
import { Button, ButtonLink, EmptyState, ErrorLine, IconButton, Skeleton, railVar } from "../../components/ui";
import { relativeTime } from "../../lib/format";
import { IconBranch, IconEye, IconEyeOff, IconPlus, IconRefresh } from "../../components/icons";
import { BranchGraph, type ComposerState } from "./BranchGraph";

export function ProjectView({ projectId, branch }: { projectId: string; branch?: string }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const nodes = useApp((s) => s.nodes);
  const [hideSettled, setHideSettled] = useState(false);
  const { settled } = useSettled();
  const [composer, setComposer] = useState<ComposerState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [panel, setPanel] = useState(false);
  const synced = useApp((s) => s.synced[projectId]);
  const autoOpened = useRef(false);

  const refresh = () => {
    setBusy(true);
    setError(null);
    loadGraph(projectId)
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
  };
  const sync = async () => {
    setBusy(true);
    setError(null);
    try {
      await syncProject(projectId);
      setBusy(false);
    } catch (e) {
      notify("error", `Refresh: ${errorMessage(e)}`);
      refresh();
    }
  };
  useEffect(() => {
    if (!projectsLoaded) loadProjects().catch(() => {});
    if (!nodes) loadNodes().catch(() => {});
    autoOpened.current = false;
    setComposer(null);
    refresh();
  }, [projectId]);

  const defaultBranch = project?.default_branch;
  const openComposer = useCallback(
    (branch?: string) => {
      if (!defaultBranch) return;
      setComposer((c) => ({ branch: branch ?? defaultBranch, nonce: (c?.nonce ?? 0) + 1 }));
    },
    [defaultBranch],
  );

  const chatCount = graph?.lanes.reduce((n, l) => n + l.blocks.length, 0) ?? 0;
  const settledCount = graph?.lanes.reduce((n, l) => n + l.blocks.filter((b) => settled.has(b.id)).length, 0) ?? 0;
  const branchCount = graph ? Math.max(graph.lanes.length, 1) : 0;

  // Nothing but a default branch: the composer is already open on it, just start typing.
  useEffect(() => {
    if (graph && project && chatCount === 0 && branchCount === 1 && !autoOpened.current) {
      autoOpened.current = true;
      openComposer();
    }
  }, [graph, project, chatCount, branchCount, openComposer]);

  if (projectsLoaded && !project) {
    return (
      <div className="p-6 md:p-8">
        <EmptyState
          title="Project not found"
          description="It may have been deleted, or the link is out of date."
          action={
            <ButtonLink href="#/projects" size="sm">
              Back to projects
            </ButtonLink>
          }
        />
      </div>
    );
  }

  const origin = project?.origin_url;

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={project?.name ?? "…"}
        actions={
          <>
            {settledCount ? (
              <IconButton
                label={hideSettled ? "Show settled chats" : "Hide settled chats"}
                tooltip={false}
                title={hideSettled ? "Show settled chats" : "Hide settled chats"}
                aria-pressed={hideSettled}
                onClick={() => setHideSettled((c) => !c)}
              >
                {hideSettled ? <IconEyeOff size={15} /> : <IconEye size={15} />}
              </IconButton>
            ) : null}
            <Button
              size="sm"
              variant="ghost"
              icon={<IconRefresh size={14} className={busy ? "animate-spin" : undefined} />}
              aria-label={origin ? "Refresh from origin" : "Refresh"}
              title={origin ? `Get the latest branches from ${origin}${synced ? `. Last synced ${relativeTime(synced)}.` : ". Opening the project does this by itself."}` : "Refresh"}
              onClick={() => void (origin ? sync() : refresh())}
              disabled={busy}
            >
              <span className="max-md:hidden">
                {busy ? "Refreshing" : "Refresh"}
                {origin && synced && !busy ? <span className="ml-1.5 font-normal text-faint">synced {relativeTime(synced)}</span> : null}
              </span>
            </Button>
            <Button size="sm" icon={<IconBranch size={13} />} aria-pressed={panel} aria-label={`All branches (${branchCount})`} onClick={() => setPanel((p) => !p)} className={panel ? "bg-active!" : undefined}>
              <span className="max-sm:hidden">Branches</span>
              <span className="text-faint tabular-nums">{branchCount}</span>
            </Button>
            <ButtonLink href={href({ name: "new-chat", projectId })} size="sm" variant="primary" className="max-md:hidden">
              <IconPlus size={13} />
              New chat
            </ButtonLink>
          </>
        }
      />

      <div className="relative min-h-0 flex-1">
        {error ? <ErrorLine error={error} className="absolute top-3 right-4 left-4 z-50" /> : null}
        {!graph && !error ? (
          <TimelineSkeleton />
        ) : graph && project ? (
          <>
            <BranchGraph
              className="h-full"
              project={project}
              graph={graph}
              nodes={nodes ?? []}
              hideSettled={hideSettled}
              composer={composer}
              onComposerChange={setComposer}
              branch={branch}
              panel={panel}
              onPanelChange={setPanel}
            />
            {chatCount === 0 && !composer ? (
              <div className="pointer-events-none absolute inset-0 z-30 grid place-items-center p-6">
                <EmptyState
                  compact
                  className="pointer-events-auto max-w-md bg-surface/90 shadow-pop backdrop-blur"
                  icon={<IconBranch size={18} />}
                  title="No chats yet"
                  description={
                    <>
                      Start one on <span className="font-mono text-fg">{project.default_branch}</span>, or give the change its own branch in the
                      message bar.
                    </>
                  }
                  action={
                    <Button variant="primary" size="sm" icon={<IconPlus size={13} />} onClick={() => openComposer()}>
                      New chat
                    </Button>
                  }
                />
              </div>
            ) : null}
          </>
        ) : null}
      </div>
    </div>
  );
}

/** Loading state shaped like the timeline: the spine, and branches that start and end along it. */
function TimelineSkeleton() {
  return (
    <div className="h-full overflow-hidden" aria-busy="true" aria-label="Loading branches">
      <div className="h-9 border-b border-line" />
      {[
        [0, 100],
        [12, 38],
        [34, 100],
        [58, 100],
      ].map(([from, to], i) => (
        <div key={i} className="relative h-[82px]">
          <Skeleton className="absolute top-3 h-4 w-28" style={{ left: `calc(${from}% + 12px)` }} />
          <span aria-hidden className="absolute top-[52px] h-0.5 rounded-full opacity-25" style={{ left: `${from}%`, right: `${100 - to}%`, background: railVar(i) }} />
          <Skeleton className="absolute top-8 h-10 w-44 rounded-lg" style={{ left: `${from + 10}%` }} />
        </div>
      ))}
    </div>
  );
}
