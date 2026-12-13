// Project page: a full-bleed horizontal branch timeline with branch-anchored chat creation.
// OWNER: W5 (Team 2).
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../../api/client";
import { href } from "../../lib/router";
import { loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { PageHeader } from "../../components/Layout";
import { Button, ButtonLink, EmptyState, ErrorLine, IconButton, Skeleton, railVar } from "../../components/ui";
import { IconBranch, IconEye, IconEyeOff, IconPlus, IconRefresh } from "../../components/icons";
import { BranchGraph, type ComposerState } from "./BranchGraph";

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

export function ProjectView({ projectId }: { projectId: string }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const nodes = useApp((s) => s.nodes);
  const [hideSettled, setHideSettled] = useState(false);
  const { settled } = useSettled();
  const [composer, setComposer] = useState<ComposerState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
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
      await api.syncProject(projectId);
    } catch (e) {
      notify("error", `Sync: ${errorMessage(e)}`);
    }
    refresh();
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

  // Empty project: the composer is already open on the default branch — just start typing.
  useEffect(() => {
    if (graph && project && chatCount === 0 && !autoOpened.current) {
      autoOpened.current = true;
      openComposer();
    }
  }, [graph, project, chatCount, openComposer]);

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
        subtitle={graph ? `${plural(branchCount, "branch", "branches")} · ${plural(chatCount, "chat", "chats")}` : undefined}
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
            <IconButton
              label={origin ? "Sync with origin" : "Refresh"}
              tooltip={false}
              title={origin ? `Fetch from ${origin}` : "Refresh"}
              onClick={() => void (origin ? sync() : refresh())}
              disabled={busy}
            >
              <IconRefresh size={15} className={busy ? "animate-spin" : undefined} />
            </IconButton>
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

/** Loading state shaped like the timeline: a few horizontal tracks with node placeholders. */
function TimelineSkeleton() {
  return (
    <div className="dot-grid h-full overflow-hidden" aria-busy="true" aria-label="Loading branches">
      <div className="h-[34px] border-b border-line" />
      {[0, 1, 2].map((i) => (
        <div key={i} className="relative flex h-[76px] items-center border-b border-line-soft">
          <div className="flex h-full w-[152px] shrink-0 items-center border-r border-line px-3 sm:w-[236px]">
            <Skeleton className="h-6" style={{ width: `${70 - i * 14}%` }} />
          </div>
          <span aria-hidden className="absolute right-0 h-0.5 rounded-full opacity-25" style={{ left: 180 + i * 120, background: railVar(i === 0 ? 0 : i) }} />
          {[0, 1, 2].slice(0, 3 - i).map((j) => (
            <Skeleton key={j} className="relative ml-10 h-10 w-40 rounded-lg first:ml-16" style={{ marginLeft: j === 0 ? 64 + i * 120 : 40 }} />
          ))}
        </div>
      ))}
    </div>
  );
}
