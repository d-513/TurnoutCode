import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { errorMessage } from "../../api/client";
import { createProject } from "../../store/app";
import { Button, cx, ErrorLine, Field, Input, Modal, Monogram, Segmented, Spinner } from "../../components/ui";
import { IconAlert, IconBranch, IconCheckCircle, IconFolder, IconGlobe } from "../../components/icons";
import { navigate } from "../../lib/router";
import { inspectLocalDir, isTauri, pickFolder, type LocalDirInfo } from "../../lib/tauri";

/** Derive a project name from a git URL: `git@github.com:acme/api.git` → `api`. */
export function nameFromOrigin(url: string): string {
  const m = url.trim().replace(/\/+$/, "").replace(/\.git$/, "").match(/[/:]([^/:]+)$/);
  return m ? m[1] : "";
}

/** `git@github.com:acme/api.git` / `https://github.com/acme/api` → `acme/api` (GitHub only). */
function githubSlug(url: string): string | null {
  const m = url.trim().replace(/\/+$/, "").replace(/\.git$/, "").match(/github\.com[/:]([^/:]+)\/([^/:]+)$/);
  return m ? `${m[1]}/${m[2]}` : null;
}

/** Last path segment of a local folder path: `/Users/me/code/app/` → `app`. */
export function nameFromPath(path: string): string {
  const parts = path.trim().replace(/[/\\]+$/, "").split(/[/\\]/);
  return parts[parts.length - 1] ?? "";
}

type Source = "remote" | "local";

/** Inspection state for the local path (desktop only). `path` pins the result to its input. */
type Inspect =
  | { state: "idle" }
  | { state: "loading"; path: string }
  | { state: "done"; path: string; info: LocalDirInfo }
  | { state: "error"; path: string; error: string };

const INSPECT_DEBOUNCE_MS = 350;

/** A local folder we can import as-is (exists, is a git repo, and is its root). */
function isImportable(info: LocalDirInfo): boolean {
  return info.exists && info.is_dir && info.is_git_repo && info.is_repo_root;
}

export function CreateProjectModal({ onClose }: { onClose: () => void }) {
  const desktop = isTauri();
  const [source, setSource] = useState<Source>("remote");
  const [origin, setOrigin] = useState("");
  const [localPath, setLocalPath] = useState("");
  const [inspect, setInspect] = useState<Inspect>({ state: "idle" });
  const [name, setName] = useState("");
  const [nameTouched, setNameTouched] = useState(false);
  const [branch, setBranch] = useState("");
  const [branchTouched, setBranchTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const local = source === "local";
  const path = localPath.trim();

  // Debounced inspection of the typed / picked folder (desktop app only).
  useEffect(() => {
    if (!local || !desktop || !path) {
      setInspect({ state: "idle" });
      return;
    }
    let cancelled = false;
    setInspect({ state: "loading", path });
    const t = setTimeout(() => {
      inspectLocalDir(path)
        .then((info) => !cancelled && setInspect({ state: "done", path, info }))
        .catch((err: unknown) => !cancelled && setInspect({ state: "error", path, error: errorMessage(err) }));
    }, INSPECT_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
  }, [local, desktop, path]);

  const info = inspect.state === "done" && inspect.path === path ? inspect.info : null;
  const detectedName = local ? (info?.name || nameFromPath(path)) : nameFromOrigin(origin);
  const detectedBranch = local && info ? (info.default_branch ?? info.current_branch ?? "main") : "";
  const effectiveName = nameTouched ? name : detectedName;
  const effectiveBranch = branchTouched ? branch : detectedBranch;

  const slug = githubSlug(origin);
  // On desktop we can verify the folder; elsewhere the Hub validates the path on submit.
  const localReady = !!path && (!desktop || (info !== null && isImportable(info)));
  const canSubmit = !!effectiveName.trim() && (!local || localReady);

  async function browse() {
    try {
      const picked = await pickFolder("Select Git repository");
      if (picked) setLocalPath(picked);
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      const p = await createProject({
        name: effectiveName.trim(),
        origin_url: local ? path : origin.trim() || null,
        default_branch: effectiveBranch.trim() || null,
      });
      onClose();
      navigate({ name: "project", projectId: p.id });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title="New project"
      description="The Hub keeps a bare mirror of the repository and runs sessions on any connected node."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="create-project" busy={busy} disabled={!canSubmit}>
            {local ? "Import project" : "Create project"}
          </Button>
        </>
      }
    >
      <form id="create-project" onSubmit={submit} className="pt-1">
        <Segmented<Source>
          label="Project source"
          value={source}
          onChange={(v) => {
            setSource(v);
            setError(null);
          }}
          options={[
            { value: "remote", label: "New / Remote", icon: <IconGlobe size={12} /> },
            { value: "local", label: "Local folder", icon: <IconFolder size={12} /> },
          ]}
          className="mb-4 flex w-full"
        />
        <ErrorLine error={error} />

        {local ? (
          <Field
            label="Local repository path"
            hint={desktop ? "An existing Git repository on this computer." : "Absolute path to an existing Git repository on the Hub's host."}
          >
            {(id) => (
              <>
                <div className="flex items-center gap-2">
                  <Input
                    id={id}
                    className="min-w-0 flex-1 font-mono text-xs"
                    placeholder="/Users/you/code/my-app"
                    autoComplete="off"
                    spellCheck={false}
                    autoCapitalize="off"
                    autoCorrect="off"
                    value={localPath}
                    onChange={(e) => setLocalPath(e.target.value)}
                  />
                  {desktop ? (
                    <Button variant="secondary" icon={<IconFolder size={13} />} onClick={() => void browse()} className="shrink-0">
                      Browse…
                    </Button>
                  ) : null}
                </div>
                {desktop && path ? <LocalStatus inspect={inspect} info={info} onUseRoot={setLocalPath} /> : null}
              </>
            )}
          </Field>
        ) : (
          <Field label="Origin URL" hint="GitHub or any Git remote. Leave empty to start a fresh repository.">
            {(id) => (
              <Input
                id={id}
                className="font-mono text-xs"
                placeholder="git@github.com:acme/api.git"
                autoComplete="off"
                spellCheck={false}
                value={origin}
                onChange={(e) => setOrigin(e.target.value)}
              />
            )}
          </Field>
        )}

        <Field label="Project name">
          {(id) => (
            <Input
              id={id}
              placeholder="api"
              autoComplete="off"
              spellCheck={false}
              value={effectiveName}
              onChange={(e) => {
                setNameTouched(true);
                setName(e.target.value);
              }}
            />
          )}
        </Field>
        <Field label="Default branch" hint={local ? "Detected from the repository when empty." : "Detected from origin when empty."}>
          {(id) => (
            <Input
              id={id}
              className="font-mono text-xs"
              placeholder="main"
              autoComplete="off"
              spellCheck={false}
              value={effectiveBranch}
              onChange={(e) => {
                setBranchTouched(true);
                setBranch(e.target.value);
              }}
            />
          )}
        </Field>

        {/* Live preview of the project row this creates. */}
        <div className="mt-1 flex items-center gap-3 rounded-lg bg-bg/60 px-3 py-2.5 ring-1 ring-inset ring-line" aria-hidden>
          <Monogram name={effectiveName.trim() || "?"} size={28} />
          <div className="min-w-0 flex-1">
            <p className={effectiveName.trim() ? "truncate text-sm font-medium text-fg" : "truncate text-sm text-ghost"}>
              {effectiveName.trim() || "project-name"}
            </p>
            <p className="flex items-center gap-1 truncate font-mono text-2xs text-faint">
              {local ? <IconFolder size={10} className="shrink-0" /> : <IconGlobe size={10} className="shrink-0" />}
              {local ? path || "local folder" : (slug ?? (origin.trim() || "new repository"))}
            </p>
          </div>
          <span className="inline-flex items-center gap-1 font-mono text-2xs text-muted">
            <IconBranch size={11} />
            {effectiveBranch.trim() || "main"}
          </span>
        </div>
      </form>
    </Modal>
  );
}

/** Inline result of inspecting the local folder: valid repo, subfolder, or error. */
function LocalStatus({ inspect, info, onUseRoot }: { inspect: Inspect; info: LocalDirInfo | null; onUseRoot: (path: string) => void }) {
  if (inspect.state === "loading" || (inspect.state === "done" && !info)) {
    return (
      <StatusPill tone="muted">
        <Spinner size={11} /> Checking folder…
      </StatusPill>
    );
  }
  if (inspect.state === "error") {
    return (
      <StatusPill tone="err">
        <IconAlert size={12} className="shrink-0" /> {inspect.error}
      </StatusPill>
    );
  }
  if (!info) return null;
  if (!info.exists) {
    return (
      <StatusPill tone="err">
        <IconAlert size={12} className="shrink-0" /> Folder not found
      </StatusPill>
    );
  }
  if (!info.is_dir) {
    return (
      <StatusPill tone="err">
        <IconAlert size={12} className="shrink-0" /> Not a folder
      </StatusPill>
    );
  }
  if (!info.is_git_repo) {
    return (
      <StatusPill tone="err">
        <IconAlert size={12} className="shrink-0" /> Not a Git repository — pick the folder that contains <code className="font-mono">.git</code>
      </StatusPill>
    );
  }
  if (!info.is_repo_root) {
    const root = info.repo_root;
    return (
      <StatusPill tone="warn">
        <IconAlert size={12} className="shrink-0" />
        <span className="min-w-0 flex-1 truncate">
          Inside a repository{root ? <> at <code className="font-mono">{root}</code></> : null}
        </span>
        {root ? (
          <Button size="xs" variant="ghost" onClick={() => onUseRoot(root)} className="shrink-0">
            Use repository root
          </Button>
        ) : null}
      </StatusPill>
    );
  }
  const branch = info.default_branch ?? info.current_branch;
  return (
    <StatusPill tone="ok">
      <IconCheckCircle size={12} className="shrink-0" />
      <span className="shrink-0">Git repository</span>
      {branch ? (
        <span className="inline-flex shrink-0 items-center gap-1 font-mono text-muted">
          <IconBranch size={10} />
          {branch}
        </span>
      ) : null}
      <span className="min-w-0 truncate font-mono text-faint" title={info.origin_url ?? undefined}>
        {info.origin_url ? githubSlug(info.origin_url) ?? info.origin_url : "no origin"}
      </span>
    </StatusPill>
  );
}

function StatusPill({ tone, children }: { tone: "ok" | "warn" | "err" | "muted"; children: ReactNode }) {
  return (
    <div
      role="status"
      data-testid="local-status"
      data-tone={tone}
      className={cx(
        "mt-2 flex min-h-7 items-center gap-1.5 rounded-md px-2 py-1 text-2xs ring-1 ring-inset",
        tone === "ok" && "bg-white/[0.025] text-fg/90 ring-line [&>svg]:text-ok/80",
        tone === "warn" && "bg-warn/[0.06] text-warn ring-warn/25",
        tone === "err" && "bg-err/[0.06] text-err ring-err/25",
        tone === "muted" && "text-faint ring-line",
      )}
    >
      {children}
    </div>
  );
}
