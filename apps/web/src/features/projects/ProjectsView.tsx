// Projects command center: repositories, sync state, active sessions, PRs + CI, and branch
// quick actions. OWNER: W5 (Team C).
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { useEffect, useState, type FormEvent } from "react";
import type { BranchLane, ForgeKind, Project } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { deleteProject, loadGraph, loadProjects, notify, renameProject, setProjectOrigin, updateProjectCapabilities, useApp } from "../../store/app";
import { href, navigate } from "../../lib/router";
import { isQuarantineBranch } from "../../lib/format";
import { unarchived } from "../../lib/graph";
import { PageHeader } from "../../components/Layout";
import { Button, EmptyState, ErrorLine, IconButton, Menu, Modal, ProjectLogo, Skeleton, Spinner } from "../../components/ui";
import { Field, PathInput, TextField } from "../../components/form";
import { BehindBadge, PrBadge, QuarantineBadge, StatusMark } from "../../components/status";
import { IconCodeGraph, IconPlus, IconRefresh, IconSettings, IconTool, IconTrash } from "../../components/icons";
import { getProjectFolders, isTauri, pickFolder, setProjectFolder } from "../../lib/tauri";
import { CapabilityList } from "../blocks/Capabilities";
import { projectCapabilityDefaults, type CapabilityValues } from "../../lib/capabilities";
import { CreateProjectModal } from "./CreateProjectModal";
import { PrActions } from "./PrActions";
import { BranchName } from "../../components/BranchName";

const MAX_BRANCHES = 5;

export function ProjectsView() {
  const projects = useApp((s) => s.projects);
  const desktop = isTauri();
  const [folders, setFolders] = useState<Record<string, string>>({});
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const loadFolders = () => {
    if (!desktop) return;
    getProjectFolders()
      .then(setFolders)
      .catch(() => {});
  };

  const refresh = () => {
    setRefreshing(true);
    setError(null);
    loadFolders();
    loadProjects()
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setRefreshing(false));
  };
  useEffect(refresh, []);

  const onFolderChange = (projectId: string, path: string | null) => {
    setFolders((prev) => {
      const next = { ...prev };
      if (path) next[projectId] = path;
      else delete next[projectId];
      return next;
    });
  };

  const offline = useHubLink().state === "offline";
  const newProject = (
    <Button size="sm" variant="primary" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setCreating(true)}>
      New project
    </Button>
  );

  return (
    <>
      <PageHeader
        title="Projects"
        actions={
          <>
            <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={refreshing}>
              {refreshing ? <Spinner /> : <IconRefresh size={15} />}
            </IconButton>
            {newProject}
          </>
        }
      />
      <div className="mx-auto w-full max-w-4xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error} />
        {projects === null && !error ? (
          <div className="flex flex-col gap-6" aria-busy="true" aria-label="Loading projects">
            {[0, 1].map((i) => (
              <Skeleton key={i} className="h-36 rounded-xl" />
            ))}
          </div>
        ) : projects?.length === 0 ? (
          <EmptyState
            title="No projects yet"
            description="Add a Git repository, from a URL or a folder on this computer, then start chats on its branches."
            action={newProject}
          />
        ) : (
          <div className="divide-y divide-line-strong">
            {projects?.map((p) => (
              <ProjectCard
                key={p.id}
                project={p}
                folder={desktop ? (folders[p.id] ?? null) : null}
                onFolderChange={desktop ? (path) => onFolderChange(p.id, path) : undefined}
              />
            ))}
          </div>
        )}
      </div>
      {creating ? <CreateProjectModal onClose={() => setCreating(false)} /> : null}
    </>
  );
}

function ProjectCard({
  project,
  folder,
  onFolderChange,
}: {
  project: Project;
  folder: string | null;
  onFolderChange?: (path: string | null) => void;
}) {
  const graph = useApp((s) => s.graphs[project.id]);
  const [error, setError] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [dialog, setDialog] = useState<"rename" | "origin" | "folder" | "capabilities" | "delete" | null>(null);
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
  const branches = unarchived(lanes).filter((l) => l.branch !== project.default_branch).sort((a, b) => lastTouched(b) - lastTouched(a));
  const sessions = lanes.flatMap((l) => l.blocks);
  const waiting = sessions.filter((b) => b.status === "needs_approval");
  const running = sessions.filter((b) => b.status === "running").length;
  const repo = project.forge && project.repo ? project.repo : project.origin_url;
  const projectHref = href({ name: "project", projectId: project.id });

  return (
    <section className="py-6 first:pt-0">
      <div className="flex items-start gap-3">
        <ProjectLogo name={project.name} size={36} className="mt-1" />
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-lg font-semibold text-fg">
            <a href={projectHref} className="underline-offset-4 hover:underline">
              {project.name}
            </a>
          </h2>
          <p className="truncate font-mono text-2xs text-faint">
            {repo ?? "Only on the Hub, no origin"}
            {folder ? <> · {folder}</> : null}
            {project.default_use_desktop ? <> · virtual screen on by default</> : null}
          </p>
        </div>
        {project.origin_url ? (
          <Button size="sm" variant="ghost" aria-label="Sync with origin" title="Get the latest branches from origin" busy={syncing} onClick={sync}>
            Sync
          </Button>
        ) : null}
        <Menu
          label={`Actions for ${project.name}`}
          items={[
            { label: "New chat", icon: <IconPlus size={14} />, onSelect: () => navigate({ name: "new-chat", projectId: project.id }) },
            { label: "Default capabilities…", icon: <IconSettings size={14} />, onSelect: () => setDialog("capabilities") },
            { label: "Code Graph…", icon: <IconCodeGraph size={14} />, onSelect: () => navigate({ name: "codegraph", projectId: project.id }) },
            { label: "Rename…", icon: <IconTool size={14} />, onSelect: () => setDialog("rename") },
            { label: project.origin_url ? "Change origin…" : "Set origin…", icon: <IconTool size={14} />, onSelect: () => setDialog("origin") },
            ...(onFolderChange
              ? [{ label: "Folder on this computer…", icon: <IconTool size={14} />, onSelect: () => setDialog("folder") }]
              : []),
            "separator",
            { label: "Delete…", icon: <IconTrash size={14} />, danger: true, onSelect: () => setDialog("delete") },
          ]}
        />
      </div>

      {/* What needs you, then what is going on */}
      {waiting.length ? (
        <ul className="mt-3" aria-label="Needs you">
          {waiting.map((b) => (
            <li key={b.id}>
              <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="flex min-h-10 items-center gap-2.5 rounded-md bg-warn/10 px-3 text-sm hover:bg-warn/15">
                <StatusMark status={b.status} />
                <span className="min-w-0 flex-1 truncate font-medium text-fg">{b.title}</span>
                <span className="shrink-0 text-xs text-warn">Needs you</span>
              </a>
            </li>
          ))}
        </ul>
      ) : null}
      {running || (main && main.behind_origin > 0) ? (
        <p className="mt-2 flex flex-wrap items-center gap-x-4 text-sm text-muted">
          {running ? <span>{running === 1 ? "1 chat running" : `${running} chats running`}</span> : null}
          {main && main.behind_origin > 0 ? (
            <span>
              {project.default_branch} is {main.behind_origin} behind origin
            </span>
          ) : null}
        </p>
      ) : null}

      {/* Branches */}
      {error ? (
        <ErrorLine error={error} className="mt-3 mb-0" />
      ) : branches.length ? (
        <ul className="mt-3 divide-y divide-line-soft border-y border-line">
          {branches.slice(0, MAX_BRANCHES).map((lane) => (
            <BranchRow key={lane.branch} projectId={project.id} forge={project.forge ?? null} lane={lane} />
          ))}
          {branches.length > MAX_BRANCHES ? (
            <li>
              <a href={projectHref} className="block px-1 py-2.5 text-sm text-muted hover:text-fg">
                +{branches.length - MAX_BRANCHES} more branches
              </a>
            </li>
          ) : null}
        </ul>
      ) : graph ? (
        <p className="mt-3 text-sm text-muted">No branches besides {project.default_branch} yet.</p>
      ) : (
        <div className="mt-4">
          <Skeleton className="h-3 w-2/3" />
        </div>
      )}
      {dialog === "capabilities" ? <CapabilitiesModal project={project} onClose={() => setDialog(null)} /> : null}
      {dialog === "rename" ? <RenameModal project={project} onClose={() => setDialog(null)} /> : null}
      {dialog === "origin" ? <OriginModal project={project} onClose={() => setDialog(null)} /> : null}
      {dialog === "folder" && onFolderChange ? (
        <FolderModal project={project} folder={folder} onChange={onFolderChange} onClose={() => setDialog(null)} />
      ) : null}
      {dialog === "delete" ? <DeleteModal project={project} chats={sessions.length} onClose={() => setDialog(null)} /> : null}
    </section>
  );
}

function CapabilitiesModal({ project, onClose }: { project: Project; onClose: () => void }) {
  const initial = projectCapabilityDefaults(project);
  const [values, setValues] = useState<CapabilityValues>(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dirty = values.browser !== initial.browser || values.desktop !== initial.desktop;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await updateProjectCapabilities(project.id, {
        default_use_browser: values.browser,
        default_use_desktop: values.desktop,
      });
      notify("info", `Updated default capabilities for ${project.name}`);
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  return (
    <Modal
      title="Default capabilities"
      description={`Applied to new chats in ${project.name}. Individual chats can still change these at any time.`}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="project-capabilities" busy={busy} disabled={!dirty || busy}>
            Save defaults
          </Button>
        </>
      }
    >
      <form id="project-capabilities" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        <CapabilityList
          values={values}
          onChange={(k, enabled) => setValues((v) => ({ ...v, [k]: enabled }))}
          disabled={busy}
        />
      </form>
    </Modal>
  );
}

function RenameModal({ project, onClose }: { project: Project; onClose: () => void }) {
  const [name, setName] = useState(project.name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      await renameProject(project.id, name.trim());
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  return (
    <Modal
      title="Rename project"
      size="sm"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="rename-project" busy={busy} disabled={!name.trim() || name.trim() === project.name}>
            Rename
          </Button>
        </>
      }
    >
      <form id="rename-project" onSubmit={submit} className="pt-1">
        <Field label="Project name" error={error} className="mb-0">
          <TextField value={name} onValue={setName} onFocus={(e) => e.target.select()} autoComplete="off" spellCheck={false} />
        </Field>
      </form>
    </Modal>
  );
}

function OriginModal({ project, onClose }: { project: Project; onClose: () => void }) {
  const [url, setUrl] = useState(project.origin_url ?? "");
  const [busy, setBusy] = useState<"save" | "remove" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const trimmed = url.trim();
  const apply = async (to: string | null) => {
    setBusy(to === null ? "remove" : "save");
    setError(null);
    try {
      await setProjectOrigin(project.id, to);
      notify("info", to ? `${project.name} now follows ${to}` : `${project.name} has no origin now`);
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(null);
    }
  };
  return (
    <Modal
      title={project.origin_url ? "Change origin" : "Set origin"}
      onClose={onClose}
      footer={
        <>
          {project.origin_url ? (
            <Button variant="ghost" className="mr-auto" busy={busy === "remove"} disabled={busy !== null} onClick={() => void apply(null)}>
              Remove origin
            </Button>
          ) : null}
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="project-origin" busy={busy === "save"} disabled={!trimmed || trimmed === project.origin_url || busy !== null}>
            {project.origin_url ? "Change" : "Set origin"}
          </Button>
        </>
      }
    >
      <form
        id="project-origin"
        className="pt-1"
        onSubmit={(e) => {
          e.preventDefault();
          if (trimmed && trimmed !== project.origin_url) void apply(trimmed);
        }}
      >
        <Field
          label="Origin"
          hint="A Git address (https://… or git@…), or a folder on the Hub's computer. The Hub checks that it can reach it first. The branches in Turnout stay; node folders get the new origin when a chat next starts there."
          error={error}
          className="mb-0"
        >
          <TextField mono value={url} onValue={setUrl} placeholder="git@github.com:acme/api.git" autoComplete="off" spellCheck={false} />
        </Field>
      </form>
    </Modal>
  );
}

function FolderModal({
  project,
  folder,
  onChange,
  onClose,
}: {
  project: Project;
  folder: string | null;
  onChange: (path: string | null) => void;
  onClose: () => void;
}) {
  const [path, setPath] = useState(folder ?? "");
  const [busy, setBusy] = useState<"save" | "reset" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const trimmed = path.trim();

  const browse = async () => {
    try {
      const picked = await pickFolder(`Choose folder for ${project.name}`);
      if (picked) setPath(picked);
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const apply = async (to: string | null) => {
    setBusy(to === null ? "reset" : "save");
    setError(null);
    try {
      const saved = await setProjectFolder(project.id, to);
      onChange(saved);
      notify(
        "info",
        saved
          ? `${project.name} will use ${saved} on this computer`
          : `${project.name} will use the default projects folder on this computer`,
      );
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(null);
    }
  };

  return (
    <Modal
      title="Folder on this computer"
      onClose={onClose}
      footer={
        <>
          {folder ? (
            <Button variant="ghost" className="mr-auto" busy={busy === "reset"} disabled={busy !== null} onClick={() => void apply(null)}>
              Use default
            </Button>
          ) : null}
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="project-folder" busy={busy === "save"} disabled={!trimmed || trimmed === folder || busy !== null}>
            Save
          </Button>
        </>
      }
    >
      <form
        id="project-folder"
        className="pt-1"
        onSubmit={(e) => {
          e.preventDefault();
          if (trimmed && trimmed !== folder) void apply(trimmed);
        }}
      >
        <Field
          label="Project folder"
          hint={`An existing clone or where to clone ${project.name} on this computer. ${project.default_branch} runs here; other branches use worktrees next to it. Other computers keep using their own default folder.`}
          error={error}
          className="mb-0"
        >
          {(id) => (
            <PathInput
              id={id}
              value={path}
              placeholder="Default projects folder"
              onValue={setPath}
              onBrowse={() => void browse()}
            />
          )}
        </Field>
      </form>
    </Modal>
  );
}

function DeleteModal({ project, chats, onClose }: { project: Project; chats: number; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Modal
      title={`Delete ${project.name}?`}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="danger"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              try {
                await deleteProject(project.id);
                notify("info", `Deleted ${project.name}`);
              } catch (e) {
                setError(errorMessage(e));
                setBusy(false);
              }
            }}
          >
            Delete project
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      <p className="text-sm leading-relaxed text-muted">
        This removes {chats ? `its ${chats} ${chats === 1 ? "chat" : "chats"} and ` : ""}Turnout's copy of the repository, including branches that were
        never pushed.{" "}
        {project.origin_url ? (
          <>
            <span className="font-mono text-xs break-all text-fg">{project.origin_url}</span> stays as it is.
          </>
        ) : (
          "It has no origin, so there is no other copy on the Hub."
        )}
      </p>
    </Modal>
  );
}

function BranchRow({ projectId, forge, lane }: { projectId: string; forge: ForgeKind | null; lane: BranchLane }) {
  const last = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];
  return (
    <li className="flex min-h-10 flex-wrap items-center gap-x-4 px-1 max-sm:pb-1 hover:bg-fg/[0.04]">
      <a href={href({ name: "project", projectId, branch: lane.branch })} className="flex min-h-10 min-w-0 flex-1 items-center gap-2.5 text-sm text-fg max-sm:min-w-[60%]">
        {last ? <StatusMark status={last.status} /> : <span className="size-3 shrink-0" />}
        <BranchName name={lane.branch} size={13} className="text-xs" />
        {last ? <span className="hidden min-w-0 truncate text-muted sm:inline">{last.title}</span> : null}
      </a>
      {isQuarantineBranch(lane.branch) ? <QuarantineBadge /> : null}
      <BehindBadge lane={lane} />
      {lane.pr ? <PrBadge pr={lane.pr} /> : null}
      <PrActions projectId={projectId} forge={forge} lane={lane} compact />
    </li>
  );
}

function lastTouched(lane: BranchLane): number {
  return lane.blocks.reduce((m, b) => Math.max(m, b.updated_at), 0);
}
