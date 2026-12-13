// Settings — two parts. OWNER: UI Team 3.
//  1. Local node: this device's turnoutd settings (`~/.turnout/settings.json`), edited via the
//     desktop Tauri IPC bridge (`lib/tauri.ts`). In a plain browser we explain where they live.
//  2. Hub & auth sync: encrypted harness/auth profiles (`/harness-profiles`) + global Hub
//     settings (`/settings`) — the same for every node and device.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { HarnessKind, HarnessProfileMeta, HubSettings } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { PageHeader } from "../../components/Layout";
import {
  Badge,
  Button,
  CopyButton,
  cx,
  EmptyState,
  ErrorLine,
  IconButton,
  Input,
  Modal,
  Segmented,
  Skeleton,
  Textarea,
} from "../../components/ui";
import {
  IconAlert,
  IconEye,
  IconEyeOff,
  IconFile,
  IconFolder,
  IconKey,
  IconMonitor,
  IconPlus,
  IconServer,
  IconTrash,
} from "../../components/icons";
import { HARNESSES, relativeTime } from "../../lib/format";
import {
  getLocalSettings,
  isTauri,
  pickFolder,
  updateLocalSettings,
  type LocalSettings,
  type LocalSettingsPatch,
} from "../../lib/tauri";
import { notify } from "../../store/app";

type Tab = "local" | "hub";

export function SettingsView() {
  const [tab, setTab] = useState<Tab>("local");
  return (
    <div className="pb-16">
      <PageHeader
        title="Settings"
        subtitle="Local node settings apply to this device only; Hub settings and auth profiles apply everywhere."
      />
      <div className="mx-auto w-full max-w-3xl px-4 pt-5 md:px-8">
        <Segmented<Tab>
          label="Settings scope"
          size="md"
          value={tab}
          onChange={setTab}
          options={[
            { value: "local", label: "Local node", icon: <IconMonitor size={14} />, title: "This device / turnoutd" },
            { value: "hub", label: "Hub & auth sync", icon: <IconServer size={14} />, title: "Global control plane" },
          ]}
        />
        <div className="mt-6" role="tabpanel">
          {tab === "local" ? <LocalNodeSettings /> : <HubSettingsPanel />}
        </div>
      </div>
    </div>
  );
}

// --- layout primitives --------------------------------------------------------------------

function Group({ title, description, actions, children }: { title: string; description?: ReactNode; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="mb-8" aria-label={title}>
      <div className="mb-3 flex items-end justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-sm font-semibold text-fg">{title}</h2>
          {description ? <p className="mt-0.5 text-xs leading-relaxed text-muted">{description}</p> : null}
        </div>
        {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
      </div>
      <div className="divide-y divide-line rounded-xl border border-line bg-surface shadow-card">{children}</div>
    </section>
  );
}

function Row({ label, hint, htmlFor, children }: { label: string; hint?: ReactNode; htmlFor?: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2 px-4 py-3.5 md:flex-row md:items-start md:gap-6">
      <div className="min-w-0 md:w-56 md:shrink-0 md:pt-1.5">
        <label htmlFor={htmlFor} className="block text-sm font-medium text-fg">
          {label}
        </label>
        {hint ? <p className="mt-0.5 text-2xs leading-relaxed text-faint">{hint}</p> : null}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

function InfoRow({ label, value, copy, mono = true }: { label: string; value: ReactNode; copy?: string; mono?: boolean }) {
  return (
    <div className="flex items-center gap-4 px-4 py-2.5">
      <span className="w-36 shrink-0 text-xs text-muted">{label}</span>
      <span className={cx("min-w-0 flex-1 truncate text-xs text-fg", mono && "font-mono")} title={typeof value === "string" ? value : undefined}>
        {value}
      </span>
      {copy ? <CopyButton text={copy} /> : null}
    </div>
  );
}

function Notice({ children, tone = "warn" }: { children: ReactNode; tone?: "warn" | "muted" }) {
  return (
    <div
      role="status"
      className={cx(
        "mb-4 flex items-start gap-2 rounded-lg px-3 py-2.5 text-xs leading-relaxed ring-1 ring-inset",
        tone === "warn" ? "bg-warn/[0.07] text-warn ring-warn/20" : "bg-white/[0.03] text-muted ring-line",
      )}
    >
      <IconAlert size={14} className="mt-px shrink-0" />
      <span className="min-w-0">{children}</span>
    </div>
  );
}

function LoadingGroup() {
  return (
    <div className="flex flex-col gap-2" aria-busy="true">
      <Skeleton className="h-4 w-40 rounded" />
      <Skeleton className="h-40 rounded-xl" />
    </div>
  );
}

// --- part 1: local node ---------------------------------------------------------------------

type LocalDraft = { node_name: string; code_root: string; worktree_root: string; hub_url: string; cas_debounce_ms: string };

const draftOf = (s: LocalSettings): LocalDraft => ({
  node_name: s.node_name,
  code_root: s.code_root,
  worktree_root: s.worktree_root ?? "",
  hub_url: s.hub_url ?? "",
  cas_debounce_ms: String(s.cas_debounce_ms),
});

/** Only the fields the user changed. Empty string / `0` clears an override (daemon contract). */
function diffPatch(s: LocalSettings, d: LocalDraft): LocalSettingsPatch {
  const base = draftOf(s);
  const p: LocalSettingsPatch = {};
  if (d.node_name.trim() !== base.node_name) p.node_name = d.node_name.trim();
  if (d.code_root.trim() !== base.code_root) p.code_root = d.code_root.trim();
  if (d.worktree_root.trim() !== base.worktree_root) p.worktree_root = d.worktree_root.trim();
  if (d.hub_url.trim() !== base.hub_url) p.hub_url = d.hub_url.trim();
  if (d.cas_debounce_ms.trim() !== base.cas_debounce_ms) p.cas_debounce_ms = Number(d.cas_debounce_ms.trim() || 0);
  return p;
}

/** Mirrors the daemon's `worktree_pattern` so the preview updates while typing. */
function worktreePreview(d: LocalDraft): string {
  const trim = (p: string) => p.trim().replace(/\/+$/, "");
  const wt = trim(d.worktree_root);
  return wt ? `${wt}/<repo>/<branch>` : `${trim(d.code_root) || "<code_root>"}/<repo>-turnout/<branch>`;
}

function LocalNodeSettings() {
  const desktop = isTauri();
  const [settings, setSettings] = useState<LocalSettings | null>(null);
  const [draft, setDraft] = useState<LocalDraft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const apply = useCallback((s: LocalSettings) => {
    setSettings(s);
    setDraft(draftOf(s));
  }, []);

  useEffect(() => {
    if (!desktop) return;
    getLocalSettings().then(apply, (e) => setError(errorMessage(e)));
  }, [desktop, apply]);

  if (!desktop) return <BrowserLocalCard />;
  if (!settings || !draft) {
    return error ? <ErrorLine error={`Couldn't load local settings: ${error}`} /> : <LoadingGroup />;
  }

  const patch = diffPatch(settings, draft);
  const dirty = Object.keys(patch).length > 0;
  const debounceBad = draft.cas_debounce_ms.trim() !== "" && !/^\d+$/.test(draft.cas_debounce_ms.trim());
  const set = (k: keyof LocalDraft) => (v: string) => setDraft((d) => (d ? { ...d, [k]: v } : d));

  const save = async (p: LocalSettingsPatch, msg: string) => {
    setSaving(true);
    setError(null);
    try {
      apply(await updateLocalSettings(p));
      notify("info", msg);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const browse = async (k: "code_root" | "worktree_root", title: string) => {
    try {
      const path = await pickFolder(title);
      if (path) set(k)(path);
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const reset = (k: keyof LocalSettingsPatch) =>
    settings.saved[k] !== undefined ? (
      <Button size="sm" variant="ghost" disabled={saving} onClick={() => void save({ [k]: k === "cas_debounce_ms" ? 0 : "" }, "Reset to default")}>
        Reset
      </Button>
    ) : null;

  return (
    <div>
      <p className="mb-5 text-xs leading-relaxed text-muted">
        Stored locally on this computer (<span className="font-mono text-fg">{settings.settings_path}</span>) and used by your local turnoutd daemon.
      </p>

      {settings.restart_required ? (
        <Notice>
          Node name, Hub URL, or debounce changes take effect after restarting the daemon; folder changes apply to new workspaces immediately.
        </Notice>
      ) : null}

      <ErrorLine error={error} />

      <Group title="Folders" description="Where project checkouts and branch worktrees live on this device.">
        <Row label="Projects folder" hint="Each project is cloned to <folder>/<repo>." htmlFor="ls-code-root">
          <div className="flex gap-2">
            <Input
              id="ls-code-root"
              className="font-mono text-xs"
              value={draft.code_root}
              onChange={(e) => set("code_root")(e.target.value)}
              spellCheck={false}
            />
            <Button size="md" icon={<IconFolder size={14} />} onClick={() => void browse("code_root", "Choose projects folder")}>
              Browse…
            </Button>
            {reset("code_root")}
          </div>
        </Row>
        <Row label="Worktrees folder" hint="Leave empty to keep worktrees next to each checkout." htmlFor="ls-worktree-root">
          <div className="flex gap-2">
            <Input
              id="ls-worktree-root"
              className="font-mono text-xs"
              value={draft.worktree_root}
              placeholder={`${draft.code_root.replace(/\/+$/, "") || "<code_root>"}/<repo>-turnout/`}
              onChange={(e) => set("worktree_root")(e.target.value)}
              spellCheck={false}
            />
            <Button size="md" icon={<IconFolder size={14} />} onClick={() => void browse("worktree_root", "Choose worktrees folder")}>
              Browse…
            </Button>
            {reset("worktree_root")}
          </div>
          <p className="mt-2 truncate font-mono text-2xs text-faint" data-testid="worktree-preview" title={worktreePreview(draft)}>
            {worktreePreview(draft)}
          </p>
        </Row>
      </Group>

      <Group title="Node" description="How this device identifies itself and reaches the Hub.">
        <Row label="Node name" hint="Shown on the Nodes page." htmlFor="ls-node-name">
          <div className="flex gap-2">
            <Input id="ls-node-name" value={draft.node_name} onChange={(e) => set("node_name")(e.target.value)} maxLength={64} />
            {reset("node_name")}
          </div>
        </Row>
        <Row label="Hub URL" hint="Used for discovery and auto-enrollment." htmlFor="ls-hub-url">
          <div className="flex gap-2">
            <Input
              id="ls-hub-url"
              className="font-mono text-xs"
              value={draft.hub_url}
              placeholder="http://localhost:7878"
              onChange={(e) => set("hub_url")(e.target.value)}
              spellCheck={false}
            />
            {reset("hub_url")}
          </div>
        </Row>
        <Row label="CAS sync debounce" hint="Delay before dirty files are snapshotted to the Hub." htmlFor="ls-debounce">
          <div className="flex items-center gap-2">
            <Input
              id="ls-debounce"
              inputMode="numeric"
              className="w-32 tabular-nums"
              value={draft.cas_debounce_ms}
              aria-invalid={debounceBad || undefined}
              onChange={(e) => set("cas_debounce_ms")(e.target.value)}
            />
            <span className="text-xs text-faint">ms</span>
            <span className="flex-1" />
            {reset("cas_debounce_ms")}
          </div>
        </Row>
      </Group>

      <div className="mb-8 flex items-center justify-end gap-2">
        {dirty ? (
          <Button variant="ghost" disabled={saving} onClick={() => setDraft(draftOf(settings))}>
            Discard
          </Button>
        ) : null}
        <Button variant="primary" busy={saving} disabled={!dirty || debounceBad} onClick={() => void save(patch, "Local settings saved")}>
          Save local settings
        </Button>
      </div>

      <div className="rounded-xl border border-line bg-surface/60">
        <InfoRow label="Turnout home" value={settings.home_dir} />
        <div className="border-t border-line" />
        <InfoRow label="Settings file" value={settings.settings_path} />
      </div>
    </div>
  );
}

function BrowserLocalCard() {
  return (
    <EmptyState
      icon={<IconMonitor size={18} />}
      title="Local node settings live on each device"
      description={
        <>
          Projects folder, worktrees folder, node name and Hub URL are stored on every device running the Turnout desktop
          app or <span className="font-mono text-fg">turnoutd</span>, in <span className="font-mono text-fg">~/.turnout/settings.json</span>.
          Open the desktop app to edit them. Hub settings and auth profiles under <b className="font-medium text-fg">Hub &amp; auth sync</b> apply
          globally and can be edited here.
        </>
      }
    />
  );
}

// --- part 2: hub & auth sync -------------------------------------------------------------------

function HubSettingsPanel() {
  return (
    <>
      <AuthProfiles />
      <HubGlobalSettings />
    </>
  );
}

function AuthProfiles() {
  const [profiles, setProfiles] = useState<HarnessProfileMeta[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ name: string } | null>(null);
  const [deleting, setDeleting] = useState<HarnessProfileMeta | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    api.listHarnessProfiles().then(
      (p) => {
        setProfiles([...p].sort((a, b) => a.name.localeCompare(b.name)));
        setError(null);
      },
      (e) => setError(errorMessage(e)),
    );
  }, []);
  useEffect(load, [load]);

  const doDelete = async () => {
    if (!deleting) return;
    setBusy(true);
    try {
      await api.deleteHarnessProfile(deleting.id);
      notify("info", `Deleted profile ${deleting.name}`);
      setDeleting(null);
      load();
    } catch (e) {
      notify("error", `Delete failed: ${errorMessage(e)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Group
        title="Auth & harness config sync"
        description="Encrypted at rest on the Hub (ChaCha20-Poly1305) and synced into sandboxed workspaces so Claude, Codex, Gemini, and OpenCode work across all nodes."
        actions={
          <Button size="sm" variant="secondary" icon={<IconPlus size={13} />} onClick={() => setEditing({ name: "" })}>
            Add profile
          </Button>
        }
      >
        {error ? (
          <div className="p-4">
            <ErrorLine error={error} className="mb-0" />
          </div>
        ) : profiles === null ? (
          <div className="flex flex-col gap-2 p-4" aria-busy="true">
            <Skeleton className="h-8 rounded-md" />
            <Skeleton className="h-8 w-4/5 rounded-md" />
          </div>
        ) : profiles.length === 0 ? (
          <div className="flex flex-col items-center gap-1 px-4 py-8 text-center">
            <IconKey size={18} className="text-faint" />
            <p className="mt-1 text-sm font-medium text-fg">No auth profiles yet</p>
            <p className="max-w-sm text-xs text-muted">Add API keys or config files (e.g. .claude.json) once — every node gets them.</p>
          </div>
        ) : (
          <ul aria-label="Auth profiles">
            {profiles.map((p) => (
              <li key={p.id} className="flex items-center gap-3 border-b border-line px-4 py-3 last:border-b-0">
                <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-white/[0.04] text-muted ring-1 ring-inset ring-line">
                  <IconKey size={14} />
                </span>
                <div className="min-w-0 flex-1">
                  <p className="truncate font-mono text-sm text-fg">{p.name}</p>
                  <p className="text-2xs text-faint">Updated {relativeTime(p.updated_at)}</p>
                </div>
                <Button size="sm" variant="ghost" onClick={() => setEditing({ name: p.name })}>
                  Replace
                </Button>
                <IconButton label={`Delete profile ${p.name}`} onClick={() => setDeleting(p)}>
                  <IconTrash size={14} />
                </IconButton>
              </li>
            ))}
          </ul>
        )}
      </Group>

      {editing ? (
        <ProfileEditor
          initialName={editing.name}
          existing={profiles?.some((p) => p.name === editing.name) ?? false}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            load();
          }}
        />
      ) : null}

      {deleting ? (
        <Modal
          title="Delete auth profile?"
          size="sm"
          onClose={() => setDeleting(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setDeleting(null)}>
                Cancel
              </Button>
              <Button variant="danger" busy={busy} onClick={() => void doDelete()}>
                Delete profile
              </Button>
            </>
          }
        >
          <p className="text-sm text-muted">
            <span className="font-mono text-fg">{deleting.name}</span> and its harness bindings will be removed from the Hub. New
            workspaces will no longer receive its keys or config files.
          </p>
        </Modal>
      ) : null}
    </>
  );
}

type KV = { id: number; key: string; value: string };
const ENV_SUGGESTIONS = ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY", "GEMINI_API_KEY"];
const FILE_SUGGESTIONS = [".claude.json", ".claude/settings.json", ".codex/config.toml", ".gemini/settings.json"];
// Cloud harnesses first; local-model harnesses rarely need credentials but can still be bound.
const BINDABLE: { kind: HarnessKind; label: string }[] = HARNESSES.map((h) => ({ kind: h.kind, label: h.label }));

function ProfileEditor({
  initialName,
  existing,
  onClose,
  onSaved,
}: {
  initialName: string;
  existing: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const nextId = useRef(1);
  const mk = (key = "", value = ""): KV => ({ id: nextId.current++, key, value });
  const [name, setName] = useState(initialName);
  const [bind, setBind] = useState<Set<HarnessKind>>(() => new Set());
  const [env, setEnv] = useState<KV[]>(() => [mk()]);
  const [files, setFiles] = useState<KV[]>([]);
  const [instructions, setInstructions] = useState("");
  const [mcp, setMcp] = useState("");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const mcpError = useMemo(() => {
    if (!mcp.trim()) return null;
    try {
      JSON.parse(mcp);
      return null;
    } catch (e) {
      return `Invalid JSON: ${errorMessage(e)}`;
    }
  }, [mcp]);

  const update = (setter: typeof setEnv, id: number, patch: Partial<KV>) => setter((rows) => rows.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  const remove = (setter: typeof setEnv, id: number) => setter((rows) => rows.filter((r) => r.id !== id));
  const addEnv = (key = "") =>
    setEnv((rows) => {
      const blank = rows.find((r) => !r.key && !r.value);
      if (blank && key) return rows.map((r) => (r.id === blank.id ? { ...r, key } : r));
      return [...rows, mk(key)];
    });

  const toMap = (rows: KV[]) => Object.fromEntries(rows.filter((r) => r.key.trim()).map((r) => [r.key.trim(), r.value]));
  const dupEnv = new Set(env.map((r) => r.key.trim()).filter((k, i, a) => k && a.indexOf(k) !== i));
  const dupFile = new Set(files.map((r) => r.key.trim()).filter((k, i, a) => k && a.indexOf(k) !== i));
  const badPath = files.some((r) => r.key.trim().startsWith("/") || r.key.split("/").includes(".."));
  const canSave = !!name.trim() && !mcpError && !dupEnv.size && !dupFile.size && !badPath;

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.upsertHarnessProfile({
        name: name.trim(),
        secret: {
          env: toMap(env),
          files: toMap(files),
          mcp_servers: mcp.trim() ? JSON.parse(mcp) : null,
          global_instructions: instructions.trim() ? instructions : null,
        },
        bind_harnesses: [...bind],
      });
      notify("info", `Saved profile ${name.trim()}`);
      onSaved();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title={existing ? `Replace profile ${initialName}` : "Add auth profile"}
      description="Secrets are write-only: they are encrypted on the Hub and never shown again. Saving an existing name replaces it."
      size="lg"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!canSave} onClick={() => void submit()}>
            Save profile
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />

      <EditorSection title="Profile name">
        <Input
          aria-label="Profile name"
          className="font-mono text-xs"
          placeholder="claude-personal"
          value={name}
          onChange={(e) => setName(e.target.value)}
          autoFocus={!initialName}
          spellCheck={false}
        />
      </EditorSection>

      <EditorSection title="Bind to harnesses" hint="Make this the default profile for these agents.">
        <div className="flex flex-wrap gap-1.5" role="group" aria-label="Bind to harnesses">
          {BINDABLE.map((h) => {
            const on = bind.has(h.kind);
            return (
              <button
                key={h.kind}
                type="button"
                role="checkbox"
                aria-checked={on}
                onClick={() =>
                  setBind((s) => {
                    const n = new Set(s);
                    if (on) n.delete(h.kind);
                    else n.add(h.kind);
                    return n;
                  })
                }
                className={cx(
                  "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 font-mono text-2xs ring-1 ring-inset transition-colors",
                  on ? "bg-white/[0.08] text-fg ring-line-strong" : "text-muted ring-line hover:text-fg hover:ring-line-strong",
                )}
              >
                <span className={cx("size-1.5 rounded-full", on ? "bg-fg" : "bg-white/15")} />
                {h.kind}
              </button>
            );
          })}
        </div>
      </EditorSection>

      <EditorSection
        title="Environment variables"
        hint="Injected into every agent process using this profile."
        actions={
          <Button size="xs" variant="ghost" icon={<IconPlus size={12} />} onClick={() => addEnv()}>
            Add variable
          </Button>
        }
      >
        <div className="flex flex-col gap-1.5">
          {env.map((r) => (
            <div key={r.id} className="flex items-center gap-1.5">
              <Input
                aria-label="Variable name"
                className="w-[42%] font-mono text-xs"
                placeholder="ANTHROPIC_API_KEY"
                value={r.key}
                aria-invalid={dupEnv.has(r.key.trim()) || undefined}
                onChange={(e) => update(setEnv, r.id, { key: e.target.value.replace(/\s/g, "") })}
                spellCheck={false}
              />
              <SecretInput value={r.value} onChange={(v) => update(setEnv, r.id, { value: v })} />
              <IconButton label="Remove variable" size="sm" onClick={() => remove(setEnv, r.id)}>
                <IconTrash size={13} />
              </IconButton>
            </div>
          ))}
        </div>
        <div className="mt-2 flex flex-wrap gap-1">
          {ENV_SUGGESTIONS.filter((k) => !env.some((r) => r.key === k)).map((k) => (
            <button
              key={k}
              type="button"
              onClick={() => addEnv(k)}
              className="rounded-[5px] px-1.5 py-0.5 font-mono text-[10.5px] text-faint ring-1 ring-inset ring-line transition-colors hover:text-fg hover:ring-line-strong"
            >
              + {k}
            </button>
          ))}
        </div>
      </EditorSection>

      <EditorSection
        title="Config files"
        hint="Written relative to the agent's config home, e.g. .claude.json or .claude/settings.json."
        actions={
          <Button size="xs" variant="ghost" icon={<IconPlus size={12} />} onClick={() => setFiles((f) => [...f, mk()])}>
            Add file
          </Button>
        }
      >
        {files.length === 0 ? (
          <div className="flex flex-wrap gap-1">
            {FILE_SUGGESTIONS.map((p) => (
              <button
                key={p}
                type="button"
                onClick={() => setFiles((f) => [...f, mk(p)])}
                className="rounded-[5px] px-1.5 py-0.5 font-mono text-[10.5px] text-faint ring-1 ring-inset ring-line transition-colors hover:text-fg hover:ring-line-strong"
              >
                + {p}
              </button>
            ))}
          </div>
        ) : (
          <div className="flex flex-col gap-3">
            {files.map((r) => (
              <FileRow
                key={r.id}
                row={r}
                duplicate={dupFile.has(r.key.trim())}
                onChange={(patch) => update(setFiles, r.id, patch)}
                onRemove={() => remove(setFiles, r.id)}
              />
            ))}
          </div>
        )}
        {badPath ? <p className="mt-1.5 text-2xs text-err">Paths must be relative and may not contain "..".</p> : null}
      </EditorSection>

      <button
        type="button"
        aria-expanded={showAdvanced}
        onClick={() => setShowAdvanced((v) => !v)}
        className="mb-2 text-xs font-medium text-muted transition-colors hover:text-fg"
      >
        {showAdvanced ? "Hide advanced" : "Advanced: MCP servers & global instructions"}
      </button>
      {showAdvanced ? (
        <>
          <EditorSection title="MCP servers (JSON)">
            <Textarea
              aria-label="MCP servers JSON"
              className="font-mono text-xs"
              placeholder='{"mcpServers": {}}'
              value={mcp}
              aria-invalid={!!mcpError || undefined}
              onChange={(e) => setMcp(e.target.value)}
              spellCheck={false}
            />
            {mcpError ? <p className="mt-1.5 text-2xs text-err">{mcpError}</p> : null}
          </EditorSection>
          <EditorSection title="Global instructions">
            <Textarea aria-label="Global instructions" value={instructions} onChange={(e) => setInstructions(e.target.value)} />
          </EditorSection>
        </>
      ) : null}
    </Modal>
  );
}

function EditorSection({ title, hint, actions, children }: { title: string; hint?: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="mb-5">
      <div className="mb-1.5 flex items-end justify-between gap-2">
        <div>
          <p className="text-xs font-medium text-fg">{title}</p>
          {hint ? <p className="text-2xs text-faint">{hint}</p> : null}
        </div>
        {actions}
      </div>
      {children}
    </div>
  );
}

function SecretInput({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const [show, setShow] = useState(false);
  return (
    <div className="relative min-w-0 flex-1">
      <Input
        aria-label="Variable value"
        type={show ? "text" : "password"}
        autoComplete="off"
        className="pr-8 font-mono text-xs"
        placeholder="value"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        spellCheck={false}
      />
      <button
        type="button"
        aria-label={show ? "Hide value" : "Show value"}
        onClick={() => setShow((s) => !s)}
        className="absolute top-1/2 right-1.5 flex size-5 -translate-y-1/2 items-center justify-center rounded text-faint hover:text-fg"
      >
        {show ? <IconEyeOff size={13} /> : <IconEye size={13} />}
      </button>
    </div>
  );
}

function FileRow({ row, duplicate, onChange, onRemove }: { row: KV; duplicate: boolean; onChange: (p: Partial<KV>) => void; onRemove: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const load = async (f: File | undefined) => {
    if (!f) return;
    onChange({ value: await f.text(), key: row.key || f.name });
  };
  return (
    <div className="rounded-lg ring-1 ring-inset ring-line">
      <div className="flex items-center gap-1.5 border-b border-line p-1.5">
        <IconFile size={13} className="ml-1 shrink-0 text-faint" />
        <Input
          aria-label="File path"
          className="h-7 bg-transparent font-mono text-xs ring-0 hover:ring-0"
          placeholder=".claude/settings.json"
          value={row.key}
          aria-invalid={duplicate || undefined}
          onChange={(e) => onChange({ key: e.target.value })}
          spellCheck={false}
        />
        <input ref={input} type="file" className="hidden" aria-label="Upload file" onChange={(e) => void load(e.target.files?.[0])} />
        <Button size="xs" variant="ghost" onClick={() => input.current?.click()}>
          Load file…
        </Button>
        <IconButton label="Remove file" size="xs" onClick={onRemove}>
          <IconTrash size={12} />
        </IconButton>
      </div>
      <Textarea
        aria-label={`Contents of ${row.key || "file"}`}
        className="min-h-24 rounded-t-none bg-transparent font-mono text-xs ring-0"
        placeholder="File contents"
        value={row.value}
        onChange={(e) => onChange({ value: e.target.value })}
        spellCheck={false}
      />
    </div>
  );
}

function HubGlobalSettings() {
  const [hub, setHub] = useState<HubSettings | null>(null);
  const [draft, setDraft] = useState({ preview_domain: "", default_branch: "", github_poll_secs: "" });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const apply = (h: HubSettings) => {
    setHub(h);
    setDraft({ preview_domain: h.preview_domain, default_branch: h.default_branch, github_poll_secs: String(h.github_poll_secs) });
  };
  useEffect(() => {
    api.getHubSettings().then(apply, (e) => setError(errorMessage(e)));
  }, []);

  if (!hub) {
    return error ? (
      <Group title="Hub">
        <div className="p-4">
          <ErrorLine error={`Couldn't load Hub settings: ${error}`} className="mb-0" />
        </div>
      </Group>
    ) : (
      <LoadingGroup />
    );
  }

  const poll = Number(draft.github_poll_secs);
  const pollBad = !/^\d+$/.test(draft.github_poll_secs.trim()) || poll < 10;
  const changed = {
    preview_domain: draft.preview_domain.trim() !== hub.preview_domain ? draft.preview_domain.trim() : null,
    default_branch: draft.default_branch.trim() !== hub.default_branch ? draft.default_branch.trim() : null,
    github_poll_secs: !pollBad && poll !== hub.github_poll_secs ? poll : null,
  };
  const dirty = Object.values(changed).some((v) => v !== null);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      apply(await api.updateHubSettings(changed));
      notify("info", "Hub settings saved");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <Group title="Hub" description="Global control-plane settings shared by every node and device.">
        <Row label="Preview domain" hint={<span className="font-mono">&lt;branch&gt;.&lt;project&gt;.{draft.preview_domain || "…"}</span>} htmlFor="hub-preview">
          <Input
            id="hub-preview"
            className="font-mono text-xs"
            value={draft.preview_domain}
            onChange={(e) => setDraft((d) => ({ ...d, preview_domain: e.target.value }))}
            spellCheck={false}
          />
        </Row>
        <Row label="Default branch" hint="For new projects without a detectable default." htmlFor="hub-branch">
          <Input
            id="hub-branch"
            className="font-mono text-xs"
            value={draft.default_branch}
            onChange={(e) => setDraft((d) => ({ ...d, default_branch: e.target.value }))}
            spellCheck={false}
          />
        </Row>
        <Row label="GitHub poll interval" hint="PR, CI and origin sync period (min 10s)." htmlFor="hub-poll">
          <div className="flex items-center gap-2">
            <Input
              id="hub-poll"
              inputMode="numeric"
              className="w-32 tabular-nums"
              value={draft.github_poll_secs}
              aria-invalid={pollBad || undefined}
              onChange={(e) => setDraft((d) => ({ ...d, github_poll_secs: e.target.value }))}
            />
            <span className="text-xs text-faint">seconds</span>
          </div>
        </Row>
        <div className="flex items-center justify-end gap-2 px-4 py-3">
          <ErrorLine error={error} className="mr-auto mb-0" />
          <Button variant="primary" busy={saving} disabled={!dirty || pollBad} onClick={() => void save()}>
            Save Hub settings
          </Button>
        </div>
      </Group>

      <section aria-label="Hub status" className="rounded-xl border border-line bg-surface/60">
        <InfoRow
          label="GitHub token"
          mono={false}
          value={
            hub.github_configured ? (
              <Badge>Configured</Badge>
            ) : (
              <span className="text-muted">
                <Badge tone="warn">Not configured</Badge> <span className="ml-1">set GITHUB_TOKEN in Hub .env</span>
              </span>
            )
          }
        />
        <div className="border-t border-line" />
        <InfoRow label="Hub data dir" value={hub.hub_data_dir} />
        <div className="border-t border-line" />
        <InfoRow label="Endpoint ID" value={hub.endpoint_id} copy={hub.endpoint_id} />
      </section>
    </>
  );
}
