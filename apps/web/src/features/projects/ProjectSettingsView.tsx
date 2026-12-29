// Per-project settings (`#/projects/:id/settings[/codegraph]`):
//  * General: project name, origin URL, folder on this computer (desktop), default capabilities, delete.
//  * Code Graph: the full Code Graph status, query explorer, indexing settings, branches and warnings.
import { useEffect, useState, type FormEvent } from "react";
import type { Project, ProjectId } from "../../bindings";
import { errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import {
  deleteProject,
  loadProjects,
  notify,
  renameProject,
  setProjectOrigin,
  updateProjectCapabilities,
  useApp,
} from "../../store/app";
import { navigate, type ProjectSettingsTab } from "../../lib/router";
import { getProjectFolders, isTauri, pickFolder, setProjectFolder } from "../../lib/tauri";
import {
  projectCapabilityDefaults,
  type CapabilityKey,
  type CapabilityValues,
} from "../../lib/capabilities";
import { PageHeader } from "../../components/Layout";
import { Button, cx, EmptyState, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { Field, PathInput, TextField } from "../../components/form";
import { SectionHead } from "../settings/parts";
import { CapabilityList } from "../blocks/Capabilities";
import { CodeGraphView } from "../codegraph/CodeGraphView";

const TABS: { tab: ProjectSettingsTab; label: string }[] = [
  { tab: "general", label: "General" },
  { tab: "codegraph", label: "Code Graph" },
];

export function ProjectSettingsView({
  projectId,
  tab = "general",
  branch,
}: {
  projectId: ProjectId;
  tab?: ProjectSettingsTab;
  branch?: string;
}) {
  const projects = useApp((s) => s.projects);
  const project = projects?.find((p) => p.id === projectId) ?? null;

  useEffect(() => {
    if (projects === null) void loadProjects().catch(() => {});
  }, [projects]);

  return (
    <div className="md:[--settings-bar:3rem]">
      {tab === "general" ? <PageHeader title={project ? `${project.name} settings` : "Project settings"} /> : null}
      <div className="sticky top-0 z-20 border-b border-line bg-bg">
        <div className="mx-auto flex max-w-6xl items-center px-4 md:h-[var(--settings-bar)] md:px-8">
          <nav
            aria-label="Project settings sections"
            role="tablist"
            className="scrollbar-none -mx-4 flex shrink-0 overflow-x-auto overscroll-x-contain px-4 md:mx-0 md:px-0"
          >
            {TABS.map((t) => (
              <button
                key={t.tab}
                type="button"
                role="tab"
                aria-selected={t.tab === tab}
                onClick={() => navigate({ name: "project-settings", projectId, tab: t.tab })}
                className={cx(
                  "-mb-px mr-5 h-11 shrink-0 border-b-2 text-sm font-medium whitespace-nowrap md:h-[var(--settings-bar)] pointer-coarse:h-11",
                  t.tab === tab ? "border-fg text-fg" : "border-transparent text-muted hover:text-fg",
                )}
              >
                {t.label}
              </button>
            ))}
          </nav>
        </div>
      </div>

      <div className="mx-auto w-full max-w-6xl px-4 pt-8 pb-16 md:px-8">
        {projects === null ? (
          <div className="flex max-w-3xl flex-col gap-4" aria-busy="true" aria-label="Loading project settings">
            <Skeleton className="h-12 rounded-lg" />
            <Skeleton className="h-32 rounded-lg" />
          </div>
        ) : !project ? (
          <EmptyState
            title="Project not found"
            description="This project may have been deleted."
            action={
              <Button size="sm" variant="secondary" onClick={() => navigate({ name: "projects" })}>
                All projects
              </Button>
            }
          />
        ) : tab === "codegraph" ? (
          <div className="max-w-4xl" role="tabpanel" aria-label="Code Graph">
            <CodeGraphView projectId={projectId} initialBranch={branch} embedded />
          </div>
        ) : (
          <div className="max-w-3xl" role="tabpanel" aria-label="General">
            <GeneralSettings project={project} />
          </div>
        )}
      </div>
    </div>
  );
}

function GeneralSettings({ project }: { project: Project }) {
  const offline = useHubLink().state === "offline";
  const desktop = isTauri();
  const [confirmDelete, setConfirmDelete] = useState(false);

  return (
    <div className="flex flex-col gap-12">
      <section aria-label="Repository">
        <SectionHead title="Repository" description="Name, Git remote and where this project lives on your computer." />
        <div className="flex flex-col gap-6 border-t border-line pt-5">
          <RenameField project={project} offline={offline} />
          <OriginField project={project} offline={offline} />
          {desktop ? <FolderField project={project} /> : null}
        </div>
      </section>

      <CapabilitiesSection project={project} offline={offline} />

      <section aria-label="Danger zone">
        <SectionHead
          title="Delete project"
          description="Removes this project, its chats and the Hub's mirror. Folders on your computers stay."
          actions={
            <Button
              size="sm"
              variant="danger"
              disabled={offline}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => setConfirmDelete(true)}
            >
              Delete project…
            </Button>
          }
        />
      </section>

      {confirmDelete ? (
        <DeleteProjectModal
          project={project}
          onClose={() => setConfirmDelete(false)}
          onDeleted={() => navigate({ name: "projects" })}
        />
      ) : null}
    </div>
  );
}

function RenameField({ project, offline }: { project: Project; offline: boolean }) {
  const [name, setName] = useState(project.name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setName(project.name);
    setError(null);
  }, [project.id, project.name]);

  const trimmed = name.trim();
  const dirty = !!trimmed && trimmed !== project.name;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!dirty || busy || offline) return;
    setBusy(true);
    setError(null);
    try {
      await renameProject(project.id, trimmed);
      notify("info", `Renamed project to ${trimmed}`);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={submit}>
      <Field label="Project name" error={error} className="mb-0">
        <div className="flex gap-2">
          <div className="min-w-0 flex-1">
            <TextField
              value={name}
              onValue={setName}
              autoComplete="off"
              spellCheck={false}
              disabled={offline || busy}
            />
          </div>
          <Button
            type="submit"
            size="sm"
            variant="secondary"
            busy={busy}
            disabled={offline || !dirty || busy}
            title={offline ? NEEDS_HUB : undefined}
          >
            Save
          </Button>
        </div>
      </Field>
    </form>
  );
}

function OriginField({ project, offline }: { project: Project; offline: boolean }) {
  const [url, setUrl] = useState(project.origin_url ?? "");
  const [busy, setBusy] = useState<"save" | "remove" | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setUrl(project.origin_url ?? "");
    setError(null);
  }, [project.id, project.origin_url]);

  const trimmed = url.trim();
  const dirty = !!trimmed && trimmed !== (project.origin_url ?? "");

  const apply = async (to: string | null) => {
    setBusy(to === null ? "remove" : "save");
    setError(null);
    try {
      await setProjectOrigin(project.id, to);
      notify("info", to ? `${project.name} now follows ${to}` : `${project.name} has no origin now`);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !busy && !offline) void apply(trimmed);
      }}
    >
      <Field
        label="Origin"
        hint="A Git address (https://… or git@…), or a folder on the Hub's computer. The Hub checks that it can reach it first. The branches in Turnout stay; node folders get the new origin when a chat next starts there."
        error={error}
        className="mb-0"
      >
        <div className="flex flex-wrap gap-2">
          <div className="min-w-0 flex-1">
            <TextField
              mono
              value={url}
              onValue={setUrl}
              placeholder="git@github.com:acme/api.git"
              autoComplete="off"
              spellCheck={false}
              disabled={offline || busy !== null}
            />
          </div>
          <Button
            type="submit"
            size="sm"
            variant="secondary"
            busy={busy === "save"}
            disabled={offline || !dirty || busy !== null}
            title={offline ? NEEDS_HUB : undefined}
          >
            {project.origin_url ? "Save" : "Set origin"}
          </Button>
          {project.origin_url ? (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              busy={busy === "remove"}
              disabled={offline || busy !== null}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => void apply(null)}
            >
              Remove origin
            </Button>
          ) : null}
        </div>
      </Field>
    </form>
  );
}

function FolderField({ project }: { project: Project }) {
  const [saved, setSaved] = useState<string | null>(null);
  const [path, setPath] = useState("");
  const [busy, setBusy] = useState<"save" | "reset" | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    getProjectFolders()
      .then((folders) => {
        if (!live) return;
        const current = folders[project.id] ?? null;
        setSaved(current);
        setPath(current ?? "");
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [project.id]);

  const trimmed = path.trim();
  const dirty = !!trimmed && trimmed !== (saved ?? "");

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
      const next = await setProjectFolder(project.id, to);
      setSaved(next);
      setPath(next ?? "");
      notify(
        "info",
        next
          ? `${project.name} will use ${next} on this computer`
          : `${project.name} will use the default projects folder on this computer`,
      );
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !busy) void apply(trimmed);
      }}
    >
      <Field
        label="Folder on this computer"
        hint={`An existing clone or where to clone ${project.name} on this computer. ${project.default_branch} runs here; other branches use worktrees next to it. Other computers keep using their own default folder.`}
        error={error}
        className="mb-0"
      >
        {(id) => (
          <div className="flex flex-wrap gap-2">
            <div className="min-w-0 flex-1">
              <PathInput
                id={id}
                value={path}
                placeholder="Default projects folder"
                onValue={setPath}
                onBrowse={() => void browse()}
              />
            </div>
            <Button type="submit" size="sm" variant="secondary" busy={busy === "save"} disabled={!dirty || busy !== null}>
              Save
            </Button>
            {saved ? (
              <Button type="button" size="sm" variant="ghost" busy={busy === "reset"} disabled={busy !== null} onClick={() => void apply(null)}>
                Use default
              </Button>
            ) : null}
          </div>
        )}
      </Field>
    </form>
  );
}

function CapabilitiesSection({ project, offline }: { project: Project; offline: boolean }) {
  const values = projectCapabilityDefaults(project);
  const [busy, setBusy] = useState<CapabilityKey | null>(null);
  const [error, setError] = useState<string | null>(null);

  const toggle = async <K extends CapabilityKey>(key: K, value: CapabilityValues[K]) => {
    setBusy(key);
    setError(null);
    try {
      await updateProjectCapabilities(project.id, {
        default_use_browser: key === "browser" ? (value as boolean) : values.browser,
        default_desktop_mode: key === "desktop" ? (value as "off" | "isolated" | "host") : values.desktop,
      });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <section aria-label="Default capabilities">
      <SectionHead
        title="Default capabilities"
        description={`Applied to new chats in ${project.name}. Individual chats can still change these inside the agent selector.`}
      />
      <ErrorLine error={error} />
      <div className="border-y border-line py-1">
        <CapabilityList
          values={values}
          onChange={(k, v) => void toggle(k, v)}
          busy={busy}
          disabled={offline || busy !== null}
        />
      </div>
    </section>
  );
}

export function DeleteProjectModal({
  project,
  chats,
  onClose,
  onDeleted,
}: {
  project: Project;
  chats?: number;
  onClose: () => void;
  onDeleted?: () => void;
}) {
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
                onClose();
                onDeleted?.();
              } catch (err) {
                setError(errorMessage(err));
                setBusy(false);
              }
            }}
          >
            Delete {project.name}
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
