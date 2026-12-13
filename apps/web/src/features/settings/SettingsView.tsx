// Settings, three tabs (`#/settings/<tab>`):
//  * Agents: logins, dotfiles, MCP servers and instructions per agent (`AgentSettings`).
//  * This computer: the local node's `~/.turnout/settings.json`, edited over the desktop app's
//    IPC (`lib/tauri.ts`); a plain browser explains where they live.
//  * Hub: global settings (`/settings`).
import { useCallback, useEffect, useState, type ReactNode } from "react";
import type { HubSettings } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { PageHeader } from "../../components/Layout";
import {
  Badge,
  Button,
  CopyButton,
  cx,
  EmptyState,
  ErrorLine,
  Input,
  Segmented,
  Skeleton,
  Switch,
} from "../../components/ui";
import {
  IconAlert,
  IconFolder,
  IconMonitor,
  IconServer,
  IconSparkle,
} from "../../components/icons";
import { navigate, type SettingsTab } from "../../lib/router";
import {
  getLocalSettings,
  isTauri,
  pickFolder,
  updateLocalSettings,
  type LocalSettings,
  type LocalSettingsPatch,
} from "../../lib/tauri";
import { notify } from "../../store/app";
import { AgentSettings } from "./AgentSettings";

export function SettingsView({ tab = "agents" }: { tab?: SettingsTab }) {
  return (
    <div className="mx-auto w-full max-w-3xl px-4 pt-6 pb-16 md:px-8">
      <PageHeader title="Settings" />
      <Segmented<SettingsTab>
        label="Settings"
        size="md"
        value={tab}
        onChange={(t) => navigate({ name: "settings", tab: t })}
        options={[
          { value: "agents", label: "Agents", icon: <IconSparkle size={14} /> },
          { value: "local", label: "This computer", icon: <IconMonitor size={14} /> },
          { value: "hub", label: "Hub", icon: <IconServer size={14} /> },
        ]}
      />
      <div className="mt-6" role="tabpanel">
        {tab === "agents" ? <AgentSettings /> : tab === "local" ? <LocalNodeSettings /> : <HubGlobalSettings />}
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

// --- this computer ---------------------------------------------------------------------

type TextDraft = { node_name: string; code_root: string; worktree_root: string; hub_url: string; cas_debounce_ms: string };
type LocalDraft = TextDraft & { run_chats: boolean; launch_sandboxes: boolean };

const draftOf = (s: LocalSettings): LocalDraft => ({
  node_name: s.node_name,
  code_root: s.code_root,
  worktree_root: s.worktree_root ?? "",
  hub_url: s.hub_url ?? "",
  cas_debounce_ms: String(s.cas_debounce_ms),
  run_chats: s.run_chats ?? true,
  launch_sandboxes: s.launch_sandboxes ?? true,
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
  if (d.run_chats !== base.run_chats) p.run_chats = d.run_chats;
  if (d.launch_sandboxes !== base.launch_sandboxes) p.launch_sandboxes = d.launch_sandboxes;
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
  const set = (k: keyof TextDraft) => (v: string) => setDraft((d) => (d ? { ...d, [k]: v } : d));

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

  const role = (k: "run_chats" | "launch_sandboxes", other: boolean, label: string, hint: string) => (
    <div className="flex items-center justify-between gap-6 px-4 py-3.5">
      <label htmlFor={`ls-${k}`} className="min-w-0">
        <span className="block text-sm font-medium text-fg">{label}</span>
        <span className="mt-0.5 block text-xs leading-relaxed text-muted">{!other ? `${hint} Stays on while the other is off.` : hint}</span>
      </label>
      <Switch
        id={`ls-${k}`}
        label={label}
        checked={draft[k]}
        disabled={saving || (draft[k] && !other)}
        onChange={(v) => setDraft((d) => (d ? { ...d, [k]: v } : d))}
      />
    </div>
  );

  const reset = (k: keyof TextDraft) =>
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
          Some changes take effect after restarting the daemon: quit Turnout from its tray icon and open it again, or restart turnoutd if you run it
          yourself.
        </Notice>
      ) : null}

      <ErrorLine error={error} />

      {settings.run_chats === undefined ? null : (
        <Group title="What this computer does" description="Two separate jobs. The Nodes page lists it under each one that is on.">
          {role("run_chats", draft.launch_sandboxes, "Run chats", "Agents work directly on this computer, next to your files.")}
          {role("launch_sandboxes", draft.run_chats, "Launch sandboxes", "Create containers and VMs for agents to work in. Needs Incus, Proxmox or Firecracker.")}
        </Group>
      )}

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
        <Row label="Sync delay" hint="How long after a file change uncommitted work is copied to the Hub." htmlFor="ls-debounce">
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
      title="These settings live on each computer"
      description={
        <>
          Projects folder, worktrees folder, node name and Hub URL are stored on every device running the Turnout desktop
          app or <span className="font-mono text-fg">turnoutd</span>, in <span className="font-mono text-fg">~/.turnout/settings.json</span>.
          Open the desktop app to edit them.
        </>
      }
    />
  );
}

// --- hub -------------------------------------------------------------------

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
