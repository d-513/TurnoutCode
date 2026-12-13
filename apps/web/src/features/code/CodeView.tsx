// Code browser (`#/projects/:id/code`): a branch's files, commits and uncommitted changes, either as
// the agents have them (Local) or as they are on origin. The position lives in the URL.
import { useEffect, useRef, useState } from "react";
import type { CodeTree, Project } from "../../bindings";
import { api, errorMessage, type CodeRef } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { href, navigate, type CodeLocation } from "../../lib/router";
import { loadGraph, loadProjects, notify, useApp } from "../../store/app";
import { isTyping, PageHeader } from "../../components/Layout";
import { Picker } from "../../components/Popover";
import { Badge, Button, ButtonLink, cx, EmptyState, Segmented, Skeleton, TabBar } from "../../components/ui";
import { IconBranch, IconCommit, IconDiff, IconFile, IconGlobe, IconRefresh } from "../../components/icons";
import { branchNames } from "../graph/NewChatView";
import { ChangesView, CommitList, CommitView } from "./CommitsView";
import { CommitBar, FilesView } from "./FilesView";
import { LoadError, plural, useLoad } from "./parts";

export function CodeView({ projectId, loc }: { projectId: string; loc: CodeLocation }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const branch = loc.branch ?? project?.default_branch;

  useEffect(() => {
    if (!projectsLoaded) loadProjects().catch((e) => notify("error", `Projects: ${errorMessage(e)}`));
    if (!graph) loadGraph(projectId).catch(() => {});
  }, [projectId]);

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
  if (!project || !branch) {
    return (
      <div className="flex flex-col gap-3 p-4" aria-busy="true" aria-label="Loading project">
        <Skeleton className="h-7 w-72" />
        <Skeleton className="h-64" />
      </div>
    );
  }
  return <Browser project={project} branch={branch} branches={graph ? branchNames(graph) : []} loc={loc} />;
}

/** Goes up when the branch gets new work or origin moves, so what is on screen follows the agents. */
function useBranchRev(projectId: string, branch: string): [number, () => void] {
  const [rev, setRev] = useState(0);
  const state = useApp((s) => {
    const lane = s.graphs[projectId]?.lanes.find((l) => l.branch === branch);
    if (!lane) return undefined;
    const work = lane.blocks.map((b) => `${b.status},${b.files_changed},${b.lines_added},${b.lines_deleted}`);
    return [lane.ahead_origin, lane.behind_origin, ...work].join(";");
  });
  const seen = useRef({ branch, state });
  useEffect(() => {
    const was = seen.current;
    seen.current = { branch, state };
    if (was.branch === branch && was.state !== undefined && was.state !== state) setRev((r) => r + 1);
  }, [branch, state]);
  return [rev, () => setRev((r) => r + 1)];
}

function Browser({ project, branch, branches, loc }: { project: Project; branch: string; branches: string[]; loc: CodeLocation }) {
  const { commit, path } = loc;
  const version = loc.version ?? "local";
  // Uncommitted work only exists locally.
  const view = loc.view === "changes" && version === "origin" ? "files" : (loc.view ?? "files");
  const at = (to: CodeLocation) => ({ name: "code" as const, projectId: project.id, branch, version, ...to });
  const link = (to: CodeLocation) => href(at(to));
  const go = (to: CodeLocation) => navigate(at(to));

  const [rev, reload] = useBranchRev(project.id, branch);
  const codeRef: CodeRef = { branch, version };
  const key = `${branch}\n${version}`;
  const tip = useLoad(key, rev, () => api.codeTree(project.id, codeRef));
  const atCommit = view === "files" ? commit : undefined;
  const past = useLoad(atCommit ? `${branch}\n${atCommit}` : null, rev, () => api.codeTree(project.id, { ...codeRef, commit: atCommit }));
  const diff = useLoad(view === "changes" ? branch : null, rev, () => api.codeDiff(project.id, { branch }));
  const shown = atCommit ? past : tip;
  const uncommitted = tip.data?.uncommitted?.files ?? 0;

  // `t`: go to file, from any tab.
  const [focusFilter, setFocusFilter] = useState(false);
  const toFiles = useRef(() => {});
  toFiles.current = () => {
    if (view !== "files") go({ view: "files" });
    setFocusFilter(true);
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "t" || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || isTyping(e)) return;
      e.preventDefault();
      toFiles.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const noOrigin = !project.origin_url
    ? "This project has no origin"
    : tip.data && !tip.data.has_origin
      ? "This branch hasn't been pushed to origin yet"
      : undefined;
  const names = branches.includes(branch) ? branches : [branch, ...branches];
  const readingOnPhone = view === "files" && !!path;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader title={`Code on ${branch}`} />
      <div className={cx("shrink-0", readingOnPhone && "max-md:hidden")}>
        <div className="flex min-h-11 flex-wrap items-center gap-x-3 gap-y-1.5 px-3 py-1.5 md:px-4">
          <Picker
            label="Branch"
            mono
            searchable={names.length > 8}
            icon={<IconBranch size={13} />}
            value={branch}
            options={names.map((b) => ({ value: b, label: b }))}
            onChange={(b) => go({ branch: b, view, path })}
            className="-ml-2 max-w-64"
          />
          <Segmented
            label="Version"
            value={version}
            onChange={(v) => go({ version: v, view: view === "changes" && v === "origin" ? "files" : view, path })}
            options={[
              { value: "local", label: "Local", title: "What the agents have, including work they haven't committed" },
              {
                value: "origin",
                label: "Origin",
                disabled: !!noOrigin && version !== "origin",
                title: noOrigin ?? `What is on ${project.origin_url}`,
              },
            ]}
          />
          <StatusLine project={project} branch={branch} version={version} tree={tip.data} loading={!tip.data && !tip.error} onSynced={reload} />
        </div>
        <TabBar
          className="px-1.5 md:px-2"
          tabs={[
            { href: link({ view: "files" }), label: "Files", icon: <IconFile size={13} />, active: view === "files" },
            { href: link({ view: "commits" }), label: "Commits", icon: <IconCommit size={13} />, active: view === "commits" },
            ...(version === "local"
              ? [
                  {
                    href: link({ view: "changes" }),
                    label: "Changes",
                    icon: <IconDiff size={13} />,
                    active: view === "changes",
                    badge: uncommitted ? (
                      <Badge tone="warn" size="xs">
                        {uncommitted}
                      </Badge>
                    ) : undefined,
                  },
                ]
              : []),
          ]}
        />
      </div>

      {atCommit ? <CommitBar tree={past.data} sha={atCommit} diffHref={link({ view: "commits", commit: atCommit })} latestHref={link({ view: "files", path })} /> : null}

      {view === "files" ? (
        <div className="min-h-0 flex-1">
          {shown.error && !shown.data ? (
            <LoadError title="Couldn't load the files" error={shown.error} onRetry={reload} />
          ) : !shown.data ? (
            <FilesSkeleton />
          ) : !shown.data.commit && version === "origin" ? (
            <NotPushed href={link({ version: "local", view, path })} />
          ) : (
            <FilesView
              projectId={project.id}
              codeRef={{ ...codeRef, commit: atCommit }}
              tree={shown.data}
              rev={rev}
              onRetry={reload}
              path={path}
              hrefOf={(p) => link({ view, commit, path: p })}
              onOpen={(p) => go({ view, commit, path: p })}
              onClose={() => go({ view, commit })}
              focusFilter={focusFilter}
              onFilterFocused={() => setFocusFilter(false)}
            />
          )}
        </div>
      ) : null}

      {view === "commits" ? (
        <>
          {/* Stays mounted under an open commit, so going back keeps the place in the list. */}
          <div className={cx("min-h-0 flex-1 overflow-y-auto", commit && "hidden")}>
            {version === "origin" && tip.data && !tip.data.commit ? (
              <NotPushed href={link({ version: "local", view })} />
            ) : (
              <CommitList
                projectId={project.id}
                codeRef={codeRef}
                tree={tip.data}
                rev={rev}
                onRetry={reload}
                commitHref={(sha) => link({ view, commit: sha })}
                filesHref={(sha) => link({ view: "files", commit: sha })}
                changesHref={link({ view: "changes" })}
              />
            )}
          </div>
          {commit ? (
            <div className="min-h-0 flex-1 overflow-y-auto">
              <CommitView
                key={commit}
                projectId={project.id}
                codeRef={codeRef}
                sha={commit}
                hasOrigin={!!tip.data?.has_origin}
                backHref={link({ view })}
                filesHref={link({ view: "files", commit })}
                fileHref={(p) => link({ view: "files", commit, path: p })}
              />
            </div>
          ) : null}
        </>
      ) : null}

      {view === "changes" ? (
        <div className="min-h-0 flex-1 overflow-y-auto">
          <ChangesView diff={diff} onRetry={reload} fileHref={(f) => link({ view: "files", path: f.path })} />
        </div>
      ) : null}
    </div>
  );
}

/** One quiet sentence: how fresh this is, and how the two versions differ. */
function StatusLine({
  project,
  branch,
  version,
  tree,
  loading,
  onSynced,
}: {
  project: Project;
  branch: string;
  version: "local" | "origin";
  tree?: CodeTree;
  loading: boolean;
  onSynced: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const local = version === "local";
  const sync = async () => {
    setBusy(true);
    try {
      await (local ? api.refreshCode(project.id, branch) : api.syncProject(project.id));
    } catch (e) {
      notify("error", `${local ? "Sync" : "Fetch"}: ${errorMessage(e)}`);
    }
    setBusy(false);
    onSynced();
  };

  const parts: string[] = [];
  const work = tree?.uncommitted;
  if (tree && local) {
    parts.push(
      work
        ? `${work.files ? plural(work.files, "uncommitted file") : "Nothing uncommitted"}, synced${work.node_name ? ` from ${work.node_name}` : ""} ${relativeTime(work.synced_at)}`
        : "Nothing uncommitted",
    );
    if (work && !work.node_online) parts.push(`${work.node_name ?? "that node"} is offline`);
    if (!tree.has_origin) parts.push(...(project.origin_url ? ["not on origin yet"] : []));
    else if (tree.ahead) parts.push(`${plural(tree.ahead, "commit")} not on origin`);
    if (tree.behind) parts.push(`${plural(tree.behind, "commit")} behind origin`);
    if (tree.has_origin && !tree.ahead && !tree.behind) parts.push("commits match origin");
  } else if (tree?.has_origin) {
    parts.push("As of the last fetch");
    if (tree.ahead) parts.push(`missing ${plural(tree.ahead, "local commit")}`);
    if (tree.behind) parts.push(`${plural(tree.behind, "commit")} newer than local`);
    if (!tree.ahead && !tree.behind) parts.push("commits match local");
  }

  return (
    <div className="flex min-w-0 items-center gap-2 text-xs text-faint max-md:w-full max-md:justify-between md:ml-auto">
      {loading ? <Skeleton className="h-3 w-48" /> : null}
      <p className="min-w-0 leading-4" data-testid="code-status">
        {parts.join(" · ")}
      </p>
      {local || project.origin_url ? (
        <Button
          size="xs"
          variant="ghost"
          busy={busy}
          icon={<IconRefresh size={12} />}
          title={local ? "Get the latest work from the node now" : `Fetch from ${project.origin_url}`}
          onClick={() => void sync()}
        >
          {local ? "Sync now" : "Fetch now"}
        </Button>
      ) : null}
    </div>
  );
}

function NotPushed({ href }: { href: string }) {
  return (
    <div className="p-4 md:p-6">
      <EmptyState
        icon={<IconGlobe size={18} />}
        title="Not on origin yet"
        description="This branch only exists here so far. You can push it from the timeline."
        action={
          <ButtonLink href={href} size="sm">
            Show the local version
          </ButtonLink>
        }
      />
    </div>
  );
}

function FilesSkeleton() {
  return (
    <div className="flex h-full" aria-busy="true" aria-label="Loading files">
      <div className="flex w-full flex-col gap-2.5 border-line p-3 md:w-72 md:border-r">
        <Skeleton className="h-8" />
        {[60, 45, 70, 52, 64, 38].map((w, i) => (
          <Skeleton key={i} className="h-4" style={{ width: `${w}%` }} />
        ))}
      </div>
    </div>
  );
}
