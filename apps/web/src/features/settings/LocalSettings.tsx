// Settings → This computer (`#/settings/local`, desktop app): which node the app uses and the app's own settings
// (`AppAndNode`), then the local node's `node.toml` (structured controls + raw TOML editor); both over the desktop
// app's IPC (`lib/tauri.ts`). Strict precedence: ENV / CLI > `node.toml` > defaults. A plain browser explains where
// they live and links to the Nodes page for remote node configuration.
import { useCallback, useEffect, useState } from "react";
import { errorMessage } from "../../api/client";
import { relocateHub } from "../../api/hub";
import { Button, EmptyState, ErrorLine } from "../../components/ui";
import { FieldRow, FormActions, NumberInput, PathInput, Select, SwitchRow, TextArea, TextField } from "../../components/form";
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
import { notify } from "../../store/app";
import { Group, InfoRow, LoadingGroup, Notice } from "./parts";

const envVar = (key: string) => `TURNOUT_${key.toUpperCase()}`;

const NODE_MODES: { value: NodeMode; label: string }[] = [
  { value: "auto", label: "Use the background service if it runs, else run the node in this app" },
  { value: "external", label: "Only use the background service (set up with turnoutd join)" },
  { value: "off", label: "Run no node from this app (viewer only)" },
];

function nodeLine(s: DaemonStatus): string {
  switch (s.mode) {
    case "in_app":
      return "Runs inside this app";
    case "external":
      return "turnoutd, running in the background";
    case "waiting":
      return s.pid ? `turnoutd (pid ${s.pid}) is starting…` : "Waiting for turnoutd to start…";
    case "stuck":
      return "turnoutd doesn't answer";
    case "absent":
      return "No turnoutd is running";
    case "off":
      return "Off. This app only shows your work. Change it under This app.";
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
export function AppAndNode() {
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
      {status?.problem ? <Notice>{status.problem}</Notice> : null}
      {status?.warnings.map((w) => (
        <Notice key={w}>{w}</Notice>
      ))}
      <Group
        id="local.node"
        title="Node on this computer"
        description={
          <>
            The program that runs chats here and keeps this computer's folders in sync with the Hub.{" "}
            <span className="font-mono text-fg">turnoutd join &lt;hub-url&gt;</span> in a terminal adds it as a background service that runs without
            this app; the app then uses it.
          </>
        }
      >
        {status ? (
          <>
            <InfoRow label="Node" value={nodeLine(status)} mono={false} />
            {status.mode === "in_app" || status.mode === "external" ? (
              <InfoRow
                label="Hub"
                value={status.hub_online === null ? "Unknown" : status.hub_online ? "Connected" : "Not connected. Check the Hub URL below."}
                mono={false}
              />
            ) : null}
            {status.pid !== null ? <InfoRow label="Process" value={`pid ${status.pid}`} /> : null}
            {status.state_dir ? <InfoRow label="Data folder" value={status.state_dir} copy={status.state_dir} /> : null}
            {status.socket ? <InfoRow label="Socket" value={status.socket} copy={status.socket} /> : null}
            {status.build ? <InfoRow label="Built from" value={differs ? `${status.build} (this app: ${status.app_build})` : status.build} /> : null}
          </>
        ) : (
          <InfoRow label="Node" value="Looking…" mono={false} />
        )}
      </Group>

      {app ? (
        <Group id="local.app" title="This app" description={<>Stored in <span className="font-mono text-fg">{app.settings_path}</span>.</>}>
          <FieldRow
            wide
            label="Run the node"
            hint={
              app.node_from_env
                ? "Pinned by TURNOUT_DESKTOP_NODE (environment variable wins over desktop.json)."
                : "Applies the next time the app starts."
            }
          >
            {(id) => (
              <Select<NodeMode>
                id={id}
                label="Run the node"
                value={app.node}
                options={NODE_MODES}
                disabled={saving || !!app.node_from_env}
                onChange={(node) => void change({ node })}
              />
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

/** Only the fields the user changed. Empty string / `0` removes the key from `node.toml`. */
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

export function LocalNodeSettings() {
  const desktop = isTauri();
  const [settings, setSettings] = useState<LocalSettings | null>(null);
  const [draft, setDraft] = useState<LocalDraft | null>(null);
  const [tomlDraft, setTomlDraft] = useState<string>("");
  const [error, setError] = useState<string | null>(null);
  const [tomlError, setTomlError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const apply = useCallback((s: LocalSettings) => {
    setSettings(s);
    setDraft(draftOf(s));
    setTomlDraft(s.toml ?? "");
  }, []);

  useEffect(() => {
    if (!desktop) return;
    getLocalSettings().then(apply, (e) => setError(errorMessage(e)));
  }, [desktop, apply]);

  if (!desktop) return <BrowserLocalCard />;
  if (!settings || !draft) {
    return error ? <ErrorLine error={`Couldn't load local settings: ${error}`} /> : <LoadingGroup />;
  }

  const readOnly = settings.allow_ui_config_edit === false;
  const envSet = new Set(settings.env_overrides ?? []);
  const fileSet = new Set(settings.file_keys ?? []);
  const envLocked = (k: string) => envSet.has(k);
  const locked = (k: string) => readOnly || envLocked(k);
  const envHint = (k: string, base: React.ReactNode) =>
    envLocked(k) ? (
      <>
        {base} <span className="font-mono text-fg">Pinned by {envVar(k)} (env/CLI wins over node.toml).</span>
      </>
    ) : (
      base
    );

  const patch = diffPatch(settings, draft);
  const dirty = Object.keys(patch).length > 0;
  const tomlDirty = tomlDraft !== (settings.toml ?? "");
  const debounceBad = draft.cas_debounce_ms !== null && (!Number.isInteger(draft.cas_debounce_ms) || draft.cas_debounce_ms < 0);
  const set = <K extends keyof ValueDraft>(k: K) => (v: ValueDraft[K]) => setDraft((d) => (d ? { ...d, [k]: v } : d));

  const save = async (p: LocalSettingsPatch, msg: string, resetKey?: keyof ValueDraft) => {
    setSaving(true);
    setError(null);
    try {
      const updated = await updateLocalSettings(p);
      if (resetKey) {
        // Keep the user's other unsaved edits when resetting a single field.
        setSettings(updated);
        setTomlDraft(updated.toml ?? "");
        const next = draftOf(updated);
        setDraft((d) => (d ? { ...d, [resetKey]: next[resetKey] } : next));
      } else {
        apply(updated);
      }
      // The app talks to the Hub this computer is set up for.
      if (p.hub_url !== undefined || p.toml !== undefined) void relocateHub();
      notify("info", msg);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const saveToml = async () => {
    setSaving(true);
    setTomlError(null);
    try {
      const updated = await updateLocalSettings({ toml: tomlDraft });
      apply(updated);
      void relocateHub();
      notify("info", "node.toml saved");
    } catch (e) {
      setTomlError(errorMessage(e));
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
      description={envLocked(k) ? `${hint} Pinned by ${envVar(k)} (env/CLI wins).` : hint}
      checked={draft[k]}
      disabled={saving || blocked || locked(k)}
      onChange={(v) => setDraft((d) => (d ? { ...d, [k]: v } : d))}
    />
  );
  const noNetwork = settings.isolate_network_unavailable;

  const reset = (k: keyof ValueDraft, label: string) =>
    fileSet.has(k) && !locked(k) ? (
      <Button
        size="sm"
        variant="ghost"
        aria-label={`Reset ${label}`}
        disabled={saving}
        onClick={() => void save({ [k]: k === "cas_debounce_ms" ? 0 : "" }, "Reset to default", k)}
      >
        Reset
      </Button>
    ) : null;

  return (
    <>
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (!readOnly && dirty && !debounceBad && !saving) void save(patch, "Local settings saved");
        }}
      >
        {readOnly ? (
          <Notice tone="muted">
            {settings.ui_edit_disabled_reason ?? "UI configuration editing is disabled on this node (allow_ui_config_edit = false)."}
          </Notice>
        ) : null}
        {settings.restart_required ? (
          <Notice>
            Some changes take effect after restarting the daemon: quit Turnout from its tray icon and open it again, or restart turnoutd if you run it
            yourself.
          </Notice>
        ) : null}

        <Group
          id="local.roles"
          title="What this computer does"
          description="Two separate jobs; the Nodes page lists it under each one that is on. With both off it can still be the way the Hub reaches Incus or Docker/Podman: add those on the Nodes page."
        >
          {role("run_chats", "Run chats", "Agents work directly on this computer, next to your files.")}
          {role(
            "host_sandboxes",
            "Run sandboxes",
            "Start built-in sandboxes on this computer for agents to work in: Podman or Docker containers & KVM microVMs (krun / kata-runtime), or Tart macOS VMs.",
          )}
        </Group>

        {isMac() ? null : (
          <Group id="local.ports" title="Ports" description="Every chat gets its own port range ($TURNOUT_PORT_RANGE_START–$TURNOUT_PORT_RANGE_END).">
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

        <Group id="local.folders" title="Folders" description="Default folders for project checkouts and branch worktrees on this device.">
          <FieldRow
            wide
            label="Projects folder"
            hint={envHint(
              "code_root",
              "Default location (<folder>/<repo>) for projects without a custom folder here. The default branch runs in this folder.",
            )}
            action={reset("code_root", "Projects folder")}
          >
            <PathInput
              disabled={locked("code_root")}
              value={draft.code_root}
              onValue={set("code_root")}
              onBrowse={() => void browse("code_root", "Choose projects folder")}
            />
          </FieldRow>
          <FieldRow
            wide
            label="Worktrees folder"
            hint={envHint(
              "worktree_root",
              "Leave empty to keep other branches' worktrees next to each project (<folder>-turnout/<branch>).",
            )}
            action={reset("worktree_root", "Worktrees folder")}
          >
            {(id) => (
              <>
                <PathInput
                  id={id}
                  disabled={locked("worktree_root")}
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

        <Group id="local.identity" title="Name and Hub" description="How this device identifies itself and reaches the Hub.">
          <FieldRow label="Node name" hint={envHint("node_name", "Shown on the Nodes page.")} action={reset("node_name", "Node name")}>
            <TextField
              disabled={locked("node_name")}
              value={draft.node_name}
              onValue={set("node_name")}
              maxLength={64}
              autoComplete="off"
              spellCheck={false}
            />
          </FieldRow>
          <FieldRow wide label="Hub URL" hint={envHint("hub_url", "The Hub this computer connects to.")} action={reset("hub_url", "Hub URL")}>
            <TextField
              mono
              disabled={locked("hub_url")}
              inputMode="url"
              value={draft.hub_url}
              placeholder="http://localhost:7878"
              onValue={set("hub_url")}
            />
          </FieldRow>
          <FieldRow
            label="Sync delay"
            hint={envHint("cas_debounce_ms", "How long after a file change uncommitted work is copied to the Hub.")}
            error={debounceBad ? "A whole number, 0 or more" : null}
            action={reset("cas_debounce_ms", "Sync delay")}
          >
            <NumberInput
              label="sync delay"
              className="sm:max-w-44"
              unit="ms"
              min={0}
              step={500}
              disabled={locked("cas_debounce_ms")}
              value={draft.cas_debounce_ms}
              onValue={set("cas_debounce_ms")}
            />
          </FieldRow>
        </Group>

        <Group id="local.browser" title="Browser for agents" description="Agents use it to open and try the app they work on. Chrome, Chromium or chrome-headless-shell.">
          <FieldRow
            wide
            label="Browser"
            hint={envHint(
              "browser_path",
              settings.browser
                ? `Found: ${settings.browser}`
                : settings.browser_path
                  ? `Not a file: ${settings.browser_path}. Agents have no browser tools here.`
                  : "None found on this computer, so agents have no browser tools here. Install one or set its path.",
            )}
            action={reset("browser_path", "Browser")}
          >
            <TextField
              mono
              disabled={locked("browser_path")}
              value={draft.browser_path}
              placeholder="Look for one on PATH"
              onValue={set("browser_path")}
              autoComplete="off"
              spellCheck={false}
            />
          </FieldRow>
        </Group>

        <Group
          id="local.desktop"
          title="Computer use (Screens for agents)"
          description={
            settings.desktop?.detail ??
            "Mutually exclusive per-chat modes: Isolated virtual screen (Sway on Linux / sandboxes) or Host session (your real Linux or macOS desktop)."
          }
        >
          <InfoRow label="Isolated screen" value={settings.desktop?.summary ?? "Unknown"} mono={false} />
          {settings.desktop?.available ? (
            <InfoRow
              label="Isolated backend"
              value={settings.desktop.backend === "sway" ? "Headless Sway + WayVNC" : settings.desktop.backend}
              mono={false}
            />
          ) : null}
          {settings.desktop?.host ? (
            <>
              <InfoRow label="Host session" value={settings.desktop.host.summary} mono={false} />
              <InfoRow label="Host detail" value={settings.desktop.host.detail} mono={false} />
              {settings.desktop.host.permissions?.map((perm) => (
                <InfoRow
                  key={perm.name}
                  label={perm.name}
                  value={`${perm.granted ? "Ready" : "Needed"} — ${perm.detail}`}
                  mono={false}
                />
              ))}
            </>
          ) : null}
        </Group>

        {!readOnly && (dirty || error) ? (
          <FormActions
            className="sticky bottom-0 z-10 mb-6 border-t border-line bg-bg py-3"
            status={error ? <span role="alert" className="text-err">{error}</span> : "Unsaved changes"}
          >
            {dirty ? (
              <Button variant="ghost" disabled={saving} onClick={() => setDraft(draftOf(settings))}>
                Discard
              </Button>
            ) : null}
            <Button variant="primary" type="submit" busy={saving} disabled={!dirty || debounceBad}>
              Save local settings
            </Button>
          </FormActions>
        ) : null}
      </form>

      <Group
        id="local.toml"
        title="Daemon config (node.toml)"
        description={
          <>
            Full <span className="font-mono text-fg">{settings.config_path}</span> for every daemon option (sandboxes, LSPs, harness commands,
            timeouts). Precedence is strictly <span className="font-mono text-fg">ENV &gt; node.toml &gt; defaults</span>.
          </>
        }
      >
        <div className="py-3.5">
          {settings.env_overrides.length ? (
            <p className="mb-2.5 text-xs text-muted">
              Active env/CLI overrides (take priority over <span className="font-mono">node.toml</span>):{" "}
              <span className="font-mono text-fg">{settings.env_overrides.map(envVar).join(", ")}</span>
            </p>
          ) : null}
          <TextArea
            mono
            aria-label="node.toml"
            disabled={readOnly || saving}
            rows={10}
            value={tomlDraft}
            onValue={(v) => {
              setTomlDraft(v);
              setTomlError(null);
            }}
            placeholder={
              '# Example:\n# oci_cpus = 4\n# oci_microvm_runtime = "auto" # krun / kata-runtime, or "off"\n# lsp_idle_secs = 900\n# harness_cmd_codex = "codex-acp"'
            }
          />
          {tomlError ? <ErrorLine error={tomlError} className="mt-2 mb-0" /> : null}
          {!readOnly && tomlDirty ? (
            <div className="mt-3 flex items-center justify-end gap-2">
              <Button
                size="sm"
                variant="ghost"
                disabled={saving}
                onClick={() => {
                  setTomlDraft(settings.toml ?? "");
                  setTomlError(null);
                }}
              >
                Discard
              </Button>
              <Button size="sm" variant="primary" busy={saving} onClick={() => void saveToml()}>
                Save node.toml
              </Button>
            </div>
          ) : null}
        </div>
      </Group>

      <p className="text-xs text-faint">
        Stored locally in <span className="font-mono text-muted">{settings.config_path}</span>.
      </p>
    </>
  );
}

function BrowserLocalCard() {
  return (
    <EmptyState
      title="These settings live on each computer"
      description={
        <>
          Projects folder, worktrees folder, node name and daemon options are stored in{" "}
          <span className="font-mono text-fg">~/.config/turnout/node.toml</span> on each computer. Open the desktop app to edit this computer locally,
          or open <a href="#/nodes" className="text-fg underline underline-offset-2">Nodes</a> to edit any online node's{" "}
          <span className="font-mono text-fg">node.toml</span> remotely.
        </>
      }
    />
  );
}
