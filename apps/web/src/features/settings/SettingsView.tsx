// Settings, five tabs (`#/settings/<tab>`):
//  * Agents: dotfiles, MCP servers, variables and instructions per agent (`AgentSettings`).
//  * Credentials: logins for agents and their tools (`CredentialsSettings`).
//  * Voice: the Hub's cloud transcription and this device's choice (`features/voice/VoiceSettings`).
//  * This computer: which node the desktop app uses and the app's own settings (`AppAndNode`),
//    then the local node's `settings.json`, both over the desktop app's IPC (`lib/tauri.ts`);
//    a plain browser explains where they live.
//  * Hub: global settings (`/settings`), accounts on Git hosts (`GitHosts`) and the SSH key for Git (`GitSshKey`).
import { relocateHub } from "../../api/hub";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import type { AgentLimits, HubSettings, SyncMode } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { PageHeader } from "../../components/Layout";
import {
  Button,
  CopyButton,
  cx,
  EmptyState,
  ErrorLine,
  Segmented,
  Skeleton,
} from "../../components/ui";
import {
  IconAlert,
} from "../../components/icons";
import { FieldRow, FormActions, NumberInput, PathInput, Select, SwitchRow, TextField } from "../../components/form";
import { navigate, type SettingsTab } from "../../lib/router";
import {
  getAppSettings,
  getDaemonStatus,
  getLocalSettings,
  isMac,
  isTauri,
  pickFolder,
  updateAppSettings,
  updateLocalSettings,
  type AppSettings,
  type AppSettingsPatch,
  type DaemonStatus,
  type LocalSettings,
  type LocalSettingsPatch,
  type NodeMode,
} from "../../lib/tauri";
import { appStore, logout, notify, useApp } from "../../store/app";
import { AgentSettings } from "./agents/AgentSettings";
import { CredentialsSettings } from "./CredentialsSettings";
import { GitHosts } from "./GitHosts";
import { GitSshKey } from "./GitSshKey";
import { VoiceSettings } from "../voice/VoiceSettings";

export function SettingsView({ tab = "agents" }: { tab?: SettingsTab }) {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 pt-6 pb-16 md:px-8">
      <PageHeader title="Settings" />
      <Segmented<SettingsTab>
        label="Settings"
        size="md"
        value={tab}
        onChange={(t) => navigate({ name: "settings", tab: t })}
        options={[
          { value: "agents", label: "Agents" },
          { value: "credentials", label: "Credentials" },
          { value: "voice", label: "Voice" },
          { value: "local", label: "This computer" },
          { value: "hub", label: "Hub" },
        ]}
      />
      <div className={cx("mt-6", tab !== "agents" && "max-w-3xl")} role="tabpanel">
        {tab === "agents" ? <AgentSettings /> : tab === "credentials" ? <CredentialsSettings /> : tab === "voice" ? <VoiceSettings /> : tab === "local" ? <>{isTauri() ? <AppAndNode /> : null}<LocalNodeSettings /></> : <>
            <HubGlobalSettings />
            <GitHosts />
            <GitSshKey />
            <Button className="mt-8" onClick={logout}>
              Sign out on this device
            </Button>
          </>}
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
      <div className="divide-y divide-line border-y border-line">{children}</div>
    </section>
  );
}

function InfoRow({ label, value, copy, mono = true }: { label: string; value: ReactNode; copy?: string; mono?: boolean }) {
  return (
    <div className="flex items-center gap-4 py-2.5">
      <span className="w-36 shrink-0 text-xs text-muted">{label}</span>
      <span className={cx("min-w-0 flex-1 text-xs text-fg", mono ? "truncate font-mono" : "text-pretty")} title={typeof value === "string" ? value : undefined}>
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
        "mb-4 flex items-start gap-2 rounded-lg px-3 py-2.5 text-sm",
        tone === "warn" ? "bg-warn/10 text-warn" : "bg-fg/[0.05] text-muted",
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

const NODE_MODES: { value: NodeMode; label: string }[] = [
  { value: "auto", label: "Use turnoutd if it runs, else run the node in this app" },
  { value: "external", label: "Only use turnoutd started separately (systemd, launchd)" },
  { value: "off", label: "Run no node from this app (viewer only)" },
];

function nodeLine(s: DaemonStatus): string {
  switch (s.mode) {
    case "in_app":
      return "Runs inside this app";
    case "external":
      return "turnoutd, a separate program";
    case "waiting":
      return s.pid ? `turnoutd (pid ${s.pid}) is starting…` : "Waiting for turnoutd to start…";
    case "stuck":
      return "turnoutd doesn't answer";
    case "absent":
      return "No turnoutd is running";
    case "off":
      return "None: this app only shows what the Hub and this computer's folders have";
    case "failed":
      return "The node in this app stopped";
    case "stopped":
      return "Stopping";
    default:
      return "Looking…";
  }
}

const isStatus = (v: unknown): v is DaemonStatus => typeof (v as DaemonStatus | null)?.mode === "string";
const isAppSettings = (v: unknown): v is AppSettings => typeof (v as AppSettings | null)?.close_to_tray === "boolean";

/** Which node the desktop app uses, and the app's own settings (each applies as it changes, except the node mode). */
function AppAndNode() {
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [app, setApp] = useState<AppSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let live = true;
    const load = () =>
      getDaemonStatus().then(
        (s) => live && setStatus(isStatus(s) ? s : null),
        () => live && setStatus(null),
      );
    void load();
    const timer = setInterval(load, 3000);
    getAppSettings().then(
      (s) => live && setApp(isAppSettings(s) ? s : null),
      (e) => live && setError(errorMessage(e)),
    );
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, []);

  const change = async (patch: AppSettingsPatch) => {
    setSaving(true);
    setError(null);
    try {
      setApp(await updateAppSettings(patch));
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const differs = status?.build && status.build !== status.app_build;
  return (
    <>
      <Group title="Node on this computer" description="The program that runs chats here and keeps this computer's folders in sync with the Hub.">
        {status ? (
          <>
            <InfoRow label="Node" value={nodeLine(status)} mono={false} />
            {status.pid !== null ? <InfoRow label="Process" value={`pid ${status.pid}`} /> : null}
            {status.state_dir ? <InfoRow label="Data folder" value={status.state_dir} copy={status.state_dir} /> : null}
            {status.socket ? <InfoRow label="Socket" value={status.socket} copy={status.socket} /> : null}
            {status.build ? <InfoRow label="Built from" value={differs ? `${status.build} (this app: ${status.app_build})` : status.build} /> : null}
            {status.mode === "in_app" || status.mode === "external" ? (
              <InfoRow label="Hub" value={status.hub_online === null ? "Unknown" : status.hub_online ? "Connected" : "Not connected"} mono={false} />
            ) : null}
          </>
        ) : (
          <InfoRow label="Node" value="Looking…" mono={false} />
        )}
      </Group>
      {status?.problem ? <Notice>{status.problem}</Notice> : null}
      {status?.warnings.map((w) => (
        <Notice key={w}>{w}</Notice>
      ))}

      {app ? (
        <Group title="This app" description={<>Stored in <span className="font-mono text-fg">{app.settings_path}</span>.</>}>
          <FieldRow label="Node" hint="Applies the next time the app starts.">
            {(id) => (
              <Select<NodeMode> id={id} label="Node" value={app.node} options={NODE_MODES} disabled={saving} onChange={(node) => void change({ node })} />
            )}
          </FieldRow>
          <SwitchRow
            className="py-3.5"
            title="Keep running in the tray when the window closes"
            description="Off: closing the window quits the app, and stops the node if it runs in the app."
            checked={app.close_to_tray}
            disabled={saving}
            onChange={(v) => void change({ close_to_tray: v })}
          />
          <SwitchRow
            className="py-3.5"
            title="Start at login"
            description={app.autostart_note ?? "The app opens when you log in, and with it the node."}
            checked={app.autostart}
            disabled={saving || app.autostart_note !== null}
            onChange={(v) => void change({ autostart: v })}
          />
          <SwitchRow
            className="py-3.5"
            title="Start in the tray at login"
            description="Started at login, the app stays in the tray instead of opening its window."
            checked={app.start_hidden}
            disabled={saving}
            onChange={(v) => void change({ start_hidden: v })}
          />
        </Group>
      ) : null}
      {app?.restart_required ? <Notice>The node setting applies after you quit Turnout from its tray icon and open it again.</Notice> : null}
      <ErrorLine error={error} />
    </>
  );
}

type ValueDraft = { node_name: string; code_root: string; worktree_root: string; hub_url: string; cas_debounce_ms: number | null; browser_path: string };
type LocalDraft = ValueDraft & { run_chats: boolean; host_sandboxes: boolean; isolate_network: boolean };

const draftOf = (s: LocalSettings): LocalDraft => ({
  node_name: s.node_name,
  code_root: s.code_root,
  worktree_root: s.worktree_root ?? "",
  hub_url: s.hub_url ?? "",
  cas_debounce_ms: s.cas_debounce_ms,
  browser_path: s.browser_path ?? "",
  run_chats: s.run_chats,
  host_sandboxes: s.host_sandboxes,
  isolate_network: s.isolate_network,
});

/** Only the fields the user changed. Empty string / `0` clears an override (daemon contract). */
function diffPatch(s: LocalSettings, d: LocalDraft): LocalSettingsPatch {
  const base = draftOf(s);
  const p: LocalSettingsPatch = {};
  if (d.node_name.trim() !== base.node_name) p.node_name = d.node_name.trim();
  if (d.code_root.trim() !== base.code_root) p.code_root = d.code_root.trim();
  if (d.worktree_root.trim() !== base.worktree_root) p.worktree_root = d.worktree_root.trim();
  if (d.hub_url.trim() !== base.hub_url) p.hub_url = d.hub_url.trim();
  if (d.cas_debounce_ms !== base.cas_debounce_ms) p.cas_debounce_ms = d.cas_debounce_ms ?? 0;
  if (d.browser_path.trim() !== base.browser_path) p.browser_path = d.browser_path.trim();
  if (d.run_chats !== base.run_chats) p.run_chats = d.run_chats;
  if (d.host_sandboxes !== base.host_sandboxes) p.host_sandboxes = d.host_sandboxes;
  if (d.isolate_network !== base.isolate_network) p.isolate_network = d.isolate_network;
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
  const debounceBad = draft.cas_debounce_ms !== null && (!Number.isInteger(draft.cas_debounce_ms) || draft.cas_debounce_ms < 0);
  const set = <K extends keyof ValueDraft>(k: K) => (v: ValueDraft[K]) => setDraft((d) => (d ? { ...d, [k]: v } : d));

  const save = async (p: LocalSettingsPatch, msg: string) => {
    setSaving(true);
    setError(null);
    try {
      apply(await updateLocalSettings(p));
      // The app talks to the Hub this computer is set up for.
      if (p.hub_url !== undefined) void relocateHub();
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

  const role = (k: "run_chats" | "host_sandboxes" | "isolate_network", label: string, hint: string, blocked = false) => (
    <SwitchRow
      className="py-3.5"
      title={label}
      description={hint}
      checked={draft[k]}
      disabled={saving || blocked}
      onChange={(v) => setDraft((d) => (d ? { ...d, [k]: v } : d))}
    />
  );
  const noNetwork = settings.isolate_network_unavailable;

  const reset = (k: keyof ValueDraft) =>
    settings.saved[k] !== undefined ? (
      <Button size="sm" variant="ghost" disabled={saving} onClick={() => void save({ [k]: k === "cas_debounce_ms" ? 0 : "" }, "Reset to default")}>
        Reset
      </Button>
    ) : null;

  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !debounceBad && !saving) void save(patch, "Local settings saved");
      }}
    >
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

      <Group
        title="What this computer does"
        description="Two separate jobs; the Nodes page lists it under each one that is on. With both off it can still be the way the Hub reaches Incus or Proxmox: add those on the Nodes page."
      >
        {role("run_chats", "Run chats", "Agents work directly on this computer, next to your files.")}
        {role("host_sandboxes", "Run sandboxes", "Start Firecracker microVMs on this computer for agents to work in. Needs Firecracker and KVM.")}
      </Group>

      {isMac() ? null : (
        <Group title="Ports" description="Every chat gets its own block of ports ($PORT and the nine after it).">
          {role(
            "isolate_network",
            "A network of its own for each chat",
            noNetwork
              ? `Not available here: ${noNetwork} It needs bubblewrap, pasta (passt) and nsenter.`
              : "Each chat gets its own localhost, so servers on hard-coded ports (3000, 5173) don't collide; one outside the block is reachable on a free port of it. Chats can't reach what you run on this computer's localhost. Applies to chats that start after the change.",
            noNetwork !== null && !draft.isolate_network,
          )}
        </Group>
      )}

      <Group title="Folders" description="Where project checkouts and branch worktrees live on this device.">
        <FieldRow label="Projects folder" hint="Each project is cloned to <folder>/<repo>." action={reset("code_root")}>
          <PathInput value={draft.code_root} onValue={set("code_root")} onBrowse={() => void browse("code_root", "Choose projects folder")} />
        </FieldRow>
        <FieldRow label="Worktrees folder" hint="Leave empty to keep worktrees next to each checkout." action={reset("worktree_root")}>
          {(id) => (
            <>
              <PathInput
                id={id}
                value={draft.worktree_root}
                placeholder={`${draft.code_root.replace(/\/+$/, "") || "<code_root>"}/<repo>-turnout/`}
                onValue={set("worktree_root")}
                onBrowse={() => void browse("worktree_root", "Choose worktrees folder")}
              />
              <p className="mt-2 truncate font-mono text-2xs text-faint" data-testid="worktree-preview" title={worktreePreview(draft)}>
                {worktreePreview(draft)}
              </p>
            </>
          )}
        </FieldRow>
      </Group>

      <Group title="Node" description="How this device identifies itself and reaches the Hub.">
        <FieldRow label="Node name" hint="Shown on the Nodes page." action={reset("node_name")}>
          <TextField value={draft.node_name} onValue={set("node_name")} maxLength={64} autoComplete="off" spellCheck={false} />
        </FieldRow>
        <FieldRow label="Hub URL" hint="Used for discovery and auto-enrollment." action={reset("hub_url")}>
          <TextField mono inputMode="url" value={draft.hub_url} placeholder="http://localhost:7878" onValue={set("hub_url")} />
        </FieldRow>
        <FieldRow
          label="Sync delay"
          hint="How long after a file change uncommitted work is copied to the Hub."
          error={debounceBad ? "A whole number, 0 or more" : null}
          action={reset("cas_debounce_ms")}
        >
          <NumberInput label="sync delay" className="sm:max-w-40" unit="ms" min={0} step={500} value={draft.cas_debounce_ms} onValue={set("cas_debounce_ms")} />
        </FieldRow>
      </Group>

      <Group title="Browser for agents" description="Agents use it to open and try the app they work on. Chrome, Chromium or chrome-headless-shell.">
        <FieldRow
          label="Browser"
          hint={
            settings.browser
              ? `Found: ${settings.browser}`
              : settings.browser_path
                ? `Not a file: ${settings.browser_path}. Agents have no browser tools here.`
                : "None found on this computer, so agents have no browser tools here. Install one or set its path."
          }
          action={reset("browser_path")}
        >
          <TextField mono value={draft.browser_path} placeholder="Look for one on PATH" onValue={set("browser_path")} autoComplete="off" spellCheck={false} />
        </FieldRow>
      </Group>

      <FormActions className="mb-8" status={dirty ? "Unsaved changes" : null}>
        {dirty ? (
          <Button variant="ghost" disabled={saving} onClick={() => setDraft(draftOf(settings))}>
            Discard
          </Button>
        ) : null}
        <Button variant="primary" type="submit" busy={saving} disabled={!dirty || debounceBad}>
          Save local settings
        </Button>
      </FormActions>

      <div className="border-y border-line">
        <InfoRow label="Data folder" value={settings.state_dir} />
        <div className="border-t border-line" />
        <InfoRow label="Settings file" value={settings.settings_path} />
      </div>
    </form>
  );
}

function BrowserLocalCard() {
  return (
    <EmptyState
      title="These settings live on each computer"
      description={
        <>
          Projects folder, worktrees folder, node name and Hub URL are stored on every device running the Turnout desktop
          app or <span className="font-mono text-fg">turnoutd</span>, in <span className="font-mono text-fg">~/.config/turnout/settings.json</span>.
          Open the desktop app to edit them.
        </>
      }
    />
  );
}

// --- hub -------------------------------------------------------------------

const MAX_LIMIT = 10_000;
type LimitsDraft = Record<keyof AgentLimits, number | null>;
const LIMITS: { key: keyof AgentLimits; label: string; unit: string; hint: string }[] = [
  { key: "max_depth", label: "Depth", unit: "levels", hint: "How far down chats can start chats: yours is level 0, what it starts is 1." },
  { key: "max_running_per_chat", label: "Running at once per chat", unit: "chats", hint: "Subagents of one chat that work or wait to work at the same time." },
  { key: "max_per_family", label: "Chats per family", unit: "chats", hint: "All that agents started from one of your chats, stopped ones not counted." },
  { key: "max_agent_turns", label: "Turns before it asks you", unit: "turns", hint: "Turns agents start in a family after you last wrote in it. Then it waits for Continue." },
];
const validLimit = (n: number | null): n is number => n !== null && Number.isInteger(n) && n >= 1 && n <= MAX_LIMIT;
const limitsDraft = (l: AgentLimits | null): LimitsDraft => ({
  max_depth: l?.max_depth ?? null,
  max_running_per_chat: l?.max_running_per_chat ?? null,
  max_per_family: l?.max_per_family ?? null,
  max_agent_turns: l?.max_agent_turns ?? null,
});
/** The four limits, or `null` while one of them isn't a good number. */
function limitsOf(d: LimitsDraft): AgentLimits | null {
  const { max_depth, max_running_per_chat, max_per_family, max_agent_turns } = d;
  return validLimit(max_depth) && validLimit(max_running_per_chat) && validLimit(max_per_family) && validLimit(max_agent_turns)
    ? { max_depth, max_running_per_chat, max_per_family, max_agent_turns }
    : null;
}

function HubGlobalSettings() {
  const version = useApp((s) => s.hubVersion);
  const [hub, setHub] = useState<HubSettings | null>(null);
  const [draft, setDraft] = useState<{ preview_domain: string; default_branch: string; origin_poll_secs: number | null; sync_mode: SyncMode; limits: LimitsDraft }>({
    preview_domain: "",
    default_branch: "",
    origin_poll_secs: null,
    sync_mode: "automatic",
    limits: limitsDraft(null),
  });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const apply = (h: HubSettings) => {
    setHub(h);
    setDraft({ preview_domain: h.preview_domain, default_branch: h.default_branch, origin_poll_secs: h.origin_poll_secs, sync_mode: h.sync_mode, limits: limitsDraft(h.agent_limits) });
  };
  useEffect(() => {
    api.getHubSettings().then(apply, (e) => setError(errorMessage(e)));
  }, []);

  if (!hub) {
    return error ? (
      <Group title="Hub">
        <div className="py-4">
          <ErrorLine error={`Couldn't load Hub settings: ${error}`} className="mb-0" />
        </div>
      </Group>
    ) : (
      <LoadingGroup />
    );
  }

  const poll = draft.origin_poll_secs;
  const pollBad = poll === null || !Number.isInteger(poll) || poll < 10;
  const limits = limitsOf(draft.limits);
  const limitsBad = !limits;
  const changed = {
    preview_domain: draft.preview_domain.trim() !== hub.preview_domain ? draft.preview_domain.trim() : null,
    default_branch: draft.default_branch.trim() !== hub.default_branch ? draft.default_branch.trim() : null,
    origin_poll_secs: !pollBad && poll !== hub.origin_poll_secs ? poll : null,
    sync_mode: draft.sync_mode !== hub.sync_mode ? draft.sync_mode : null,
    agent_limits: limits && LIMITS.some((l) => limits[l.key] !== hub.agent_limits[l.key]) ? limits : null,
  };
  const dirty = poll !== hub.origin_poll_secs || LIMITS.some((l) => draft.limits[l.key] !== hub.agent_limits[l.key]) || Object.values(changed).some((v) => v !== null);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const saved = await api.updateHubSettings(changed);
      apply(saved);
      appStore.set((s) => ({ ...s, syncMode: saved.sync_mode }));
      notify("info", "Hub settings saved");
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !pollBad && !limitsBad && !saving) void save();
      }}
    >
      <ErrorLine error={error} />
      <Group title="Previews, branches and origin">
        <FieldRow
          label="Preview domain"
          hint={
            <>
              Previews open at <span className="font-mono">&lt;branch&gt;.&lt;project&gt;.{draft.preview_domain || "…"}</span>
            </>
          }
        >
          <TextField mono value={draft.preview_domain} onValue={(preview_domain) => setDraft((d) => ({ ...d, preview_domain }))} />
        </FieldRow>
        <FieldRow label="Default branch" hint="For new projects without a detectable default.">
          <TextField mono value={draft.default_branch} onValue={(default_branch) => setDraft((d) => ({ ...d, default_branch }))} />
        </FieldRow>
        <FieldRow
          label="Origin poll interval"
          hint="How often origins, pull requests and CI are checked."
          error={pollBad ? "At least 10 whole seconds" : null}
        >
          <NumberInput
            label="poll interval"
            className="sm:max-w-40"
            unit="seconds"
            min={10}
            step={10}
            value={draft.origin_poll_secs}
            onValue={(origin_poll_secs) => setDraft((d) => ({ ...d, origin_poll_secs }))}
          />
        </FieldRow>
      </Group>

      <Group title="Sync" description="Nodes keep their folders and the Hub in step. Pushing to origin is always yours to do.">
        <FieldRow
          label="Sync"
          hint={
            draft.sync_mode === "manual"
              ? "Work stays on the node until you press Sync on a branch. What isn't synced is marked. Turnout still syncs when it must: moving a chat, merging, committing, editing, checks, or opening the Code page."
              : "Every change reaches the Hub a moment after it is made, so any device sees it and you can move a chat at any time."
          }
        >
          <Select<SyncMode>
            label="Sync"
            className="sm:max-w-60"
            value={draft.sync_mode}
            onChange={(sync_mode) => setDraft((d) => ({ ...d, sync_mode }))}
            options={[
              { value: "automatic", label: "Automatic" },
              { value: "manual", label: "When I press Sync" },
            ]}
          />
        </FieldRow>
      </Group>

      <Group title="Chats that agents start" description="An agent can start other chats, on its branch or another one. The Hub holds them to these limits and tells the agent which one it hit.">
        {LIMITS.map((l) => (
          <FieldRow key={l.key} label={l.label} hint={l.hint} error={!validLimit(draft.limits[l.key]) ? `A whole number from 1 to ${MAX_LIMIT}` : null}>
            <NumberInput
              label={l.label.toLowerCase()}
              className="sm:max-w-40"
              unit={l.unit}
              min={1}
              max={MAX_LIMIT}
              value={draft.limits[l.key]}
              onValue={(v) => setDraft((d) => ({ ...d, limits: { ...d.limits, [l.key]: v } }))}
            />
          </FieldRow>
        ))}
        <FormActions className="py-3" status={dirty ? "Unsaved changes" : null}>
          {dirty ? (
            <Button variant="ghost" disabled={saving} onClick={() => apply(hub)}>
              Discard
            </Button>
          ) : null}
          <Button variant="primary" type="submit" busy={saving} disabled={!dirty || pollBad || limitsBad}>
            Save Hub settings
          </Button>
        </FormActions>
      </Group>

      <section aria-label="Hub status" className="mb-8 border-y border-line">
        <InfoRow label="Version" value={version ?? "unknown"} />
        <div className="border-t border-line" />
        <InfoRow label="Data folder" value={hub.hub_data_dir} />
        <div className="border-t border-line" />
        <InfoRow label="Endpoint ID" value={hub.endpoint_id} copy={hub.endpoint_id} />
      </section>
    </form>
  );
}
