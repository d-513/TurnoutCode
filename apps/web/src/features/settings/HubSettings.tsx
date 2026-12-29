// Settings → Hub (`#/settings/hub`): Git hosts (`GitHosts`) and the SSH key (`GitSshKey`), then global settings (`/settings`),
// read-only Hub facts, and signing this device out.
import { useCallback, useEffect, useRef, useState } from "react";
import type { AgentLimits, AgentModels, Effort, HelperAgent, HarnessKind, HubSettings, SyncMode } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, ErrorLine, Modal } from "../../components/ui";
import { FieldRow, FormActions, NumberInput, Select, TextArea, TextField } from "../../components/form";
import {
  DEFAULT_INCUS_CONTAINER_IMAGE,
  DEFAULT_INCUS_VM_IMAGE,
  DEFAULT_OCI_IMAGE,
  DEFAULT_TART_IMAGE,
} from "../nodes/backendForm";
import { EFFORT_LABEL, EFFORTS, harnessLabel } from "../../lib/format";
import { appStore, logout, notify, useApp } from "../../store/app";
import { AGENTS } from "./agents/catalog";
import { concreteAgentModels, isDefaultModelId } from "../blocks/RunSettings";
import { GitHosts } from "./GitHosts";
import { GitSshKey } from "./GitSshKey";
import { Group, InfoRow, LoadingGroup, Notice, Setting } from "./parts";

// --- hub -------------------------------------------------------------------

const MAX_LIMIT = 10_000;
type LimitsDraft = Record<keyof AgentLimits, number | null>;
const LIMITS: { key: keyof AgentLimits; label: string; unit: string; hint: string }[] = [
  { key: "max_depth", label: "Depth", unit: "levels", hint: "How far down chats can start chats: yours is level 0, what it starts is 1." },
  { key: "max_running_per_chat", label: "Running at once per chat", unit: "chats", hint: "Subagents of one chat that work or wait to work at the same time." },
  { key: "max_per_family", label: "Chats in total", unit: "chats", hint: "All chats agents started from one of yours. Stopped ones don't count." },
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

/** Settings → Hub: Git hosts and SSH key first (self-saving), then the Hub form, info, and sign out. */
export function HubSettingsTab() {
  const offline = useHubLink().state === "offline";
  const [confirmSignOut, setConfirmSignOut] = useState(false);
  return (
    <>
      <GitHosts />
      <GitSshKey />
      <HubGlobalSettings />
      <Group id="hub.sign_out" title="Sign out">
        <div className="flex flex-wrap items-center gap-3 py-3.5">
          <p className="min-w-0 flex-1 text-xs text-muted">Sign this device out of the Hub. Your chats and folders stay where they are.</p>
          <Button onClick={() => (offline ? setConfirmSignOut(true) : logout())}>Sign out on this device</Button>
        </div>
      </Group>
      {confirmSignOut ? (
        <Modal
          size="sm"
          title="Sign out while offline?"
          description="The Hub can't be reached right now, so you won't be able to sign back in until it is back."
          onClose={() => setConfirmSignOut(false)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirmSignOut(false)}>
                Stay signed in
              </Button>
              <Button
                variant="danger"
                onClick={() => {
                  setConfirmSignOut(false);
                  logout();
                }}
              >
                Sign out
              </Button>
            </>
          }
        >
          {null}
        </Modal>
      ) : null}
    </>
  );
}

type Draft = {
  preview_domain: string;
  default_branch: string;
  origin_poll_secs: number | null;
  sync_mode: SyncMode;
  limits: LimitsDraft;
  helper_harness: HarnessKind | "";
  helper_model: string;
  helper_effort: Effort | "";
  hub_guest_url: string;
  sandbox_git_name: string;
  sandbox_git_email: string;
  sandbox_idle_stop_mins: number | null;
  sandbox_default_oci_image: string;
  sandbox_default_incus_vm_image: string;
  sandbox_default_incus_container_image: string;
  sandbox_default_incus_cloud_init: string;
  sandbox_default_tart_image: string;
};

const HELPER_AGENTS: { value: HarnessKind | ""; label: string }[] = [
  { value: "", label: "Automatic" },
  ...AGENTS.map((h) => ({ value: h, label: harnessLabel(h) })),
];

const draftOf = (h: HubSettings): Draft => ({
  preview_domain: h.preview_domain,
  default_branch: h.default_branch,
  origin_poll_secs: h.origin_poll_secs,
  sync_mode: h.sync_mode,
  limits: limitsDraft(h.agent_limits),
  helper_harness: h.helper_agent.harness ?? "",
  helper_model: isDefaultModelId(h.helper_agent.model) ? "" : h.helper_agent.model!.trim(),
  helper_effort: h.helper_agent.effort ?? "",
  hub_guest_url: h.hub_guest_url ?? "",
  sandbox_git_name: h.sandbox_git_name ?? "",
  sandbox_git_email: h.sandbox_git_email ?? "",
  sandbox_idle_stop_mins: h.sandbox_idle_stop_mins ?? 0,
  sandbox_default_oci_image: h.sandbox_default_oci_image ?? "",
  sandbox_default_incus_vm_image: h.sandbox_default_incus_vm_image ?? "",
  sandbox_default_incus_container_image: h.sandbox_default_incus_container_image ?? "",
  sandbox_default_incus_cloud_init: h.sandbox_default_incus_cloud_init ?? "",
  sandbox_default_tart_image: h.sandbox_default_tart_image ?? "",
});

/** The agent, model and effort draft as the Hub stores them: a model only goes with an agent, effort with any. */
const helperAgentOf = (d: Draft): HelperAgent => ({
  harness: d.helper_harness || null,
  model: d.helper_harness ? d.helper_model.trim() || null : null,
  effort: d.helper_effort || null,
});

const ALL_EFFORTS: Effort[] = ["low", "medium", "high", "xhigh", "max"];

/** Effort for small jobs: the agent's steps (every step while the agent is automatic), and the one chosen even if this agent lacks it. */
function helperEffortOptions(agent: HarnessKind | null, current: Effort | ""): { value: Effort | ""; label: string; hint?: string }[] {
  const steps = agent ? EFFORTS[agent] : ALL_EFFORTS;
  const shown = current && !steps.includes(current) ? [...steps, current] : steps;
  return [{ value: "", label: "Least effort", hint: "The lowest step the agent has" }, ...shown.map((e) => ({ value: e, label: EFFORT_LABEL[e] }))];
}

/** The models the chosen agent offered the last time a chat of it started, for suggestions. `null` while unknown. */
function useModels(harness: HarnessKind | ""): AgentModels | null {
  const [found, setFound] = useState<AgentModels | null>(null);
  useEffect(() => {
    setFound(null);
    if (!harness) return;
    let live = true;
    api.agentModels(harness).then(
      (m) => live && setFound(m),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [harness]);
  return found;
}

const envVar = (key: string) => `TURNOUT_${key.toUpperCase()}`;

function HubGlobalSettings() {
  const version = useApp((s) => s.hubVersion);
  const currentUser = useApp((s) => s.currentUser);
  const notAdmin = !!currentUser && currentUser.role !== "admin";
  const offline = useHubLink().state === "offline";
  const [hub, setHub] = useState<HubSettings | null>(null);
  const [draft, setDraft] = useState<Draft>({
    preview_domain: "",
    default_branch: "",
    origin_poll_secs: null,
    sync_mode: "automatic",
    limits: limitsDraft(null),
    helper_harness: "",
    helper_model: "",
    helper_effort: "",
    hub_guest_url: "",
    sandbox_git_name: "",
    sandbox_git_email: "",
    sandbox_idle_stop_mins: 0,
    sandbox_default_oci_image: "",
    sandbox_default_incus_vm_image: "",
    sandbox_default_incus_container_image: "",
    sandbox_default_incus_cloud_init: "",
    sandbox_default_tart_image: "",
  });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const models = useModels(draft.helper_harness);
  const dirtyRef = useRef(false);

  const apply = useCallback((h: HubSettings) => {
    setHub(h);
    setDraft(draftOf(h));
    setError(null);
  }, []);
  const load = useCallback(() => {
    api.getHubSettings().then(apply, (e) => setError(errorMessage(e)));
  }, [apply]);
  useEffect(() => {
    load();
    return onHubBack(() => {
      if (!dirtyRef.current) load();
    });
  }, [load]);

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

  const uiDisabled = hub.allow_ui_config_edit === false;
  const readOnly = notAdmin || uiDisabled;
  const envSet = new Set(hub.env_overrides ?? []);
  const envLocked = (key: string) => envSet.has(key);
  const fieldDisabled = (key: string) => readOnly || envLocked(key);
  const envHint = (key: string, base: React.ReactNode) =>
    envLocked(key) ? (
      <>
        {base}{" "}
        <span className="font-mono text-fg">Pinned by {envVar(key)} (env/CLI wins).</span>
      </>
    ) : (
      base
    );

  const poll = draft.origin_poll_secs;
  const pollBad = poll === null || !Number.isInteger(poll) || poll < 10;
  const limits = limitsOf(draft.limits);
  const limitsBad = !limits;
  const helper = helperAgentOf(draft);
  const helperChanged = helper.harness !== hub.helper_agent.harness || helper.model !== hub.helper_agent.model || helper.effort !== hub.helper_agent.effort;
  const guestUrl = draft.hub_guest_url.trim();
  const guestUrlBad = guestUrl !== "" && !/^https?:\/\/[^/\s]+/i.test(guestUrl);
  const guestUrlChanged = guestUrl !== (hub.hub_guest_url ?? "");
  const gitName = draft.sandbox_git_name.trim();
  const gitNameChanged = gitName !== (hub.sandbox_git_name ?? "");
  const gitEmail = draft.sandbox_git_email.trim();
  const gitEmailChanged = gitEmail !== (hub.sandbox_git_email ?? "");
  const idleStop = draft.sandbox_idle_stop_mins;
  const idleStopBad = idleStop === null || !Number.isInteger(idleStop) || idleStop < 0 || idleStop > 10_080;
  const idleStopChanged = !idleStopBad && idleStop !== (hub.sandbox_idle_stop_mins ?? 0);
  const defaultOciImage = draft.sandbox_default_oci_image.trim();
  const defaultOciImageChanged = defaultOciImage !== (hub.sandbox_default_oci_image ?? "");
  const defaultIncusVmImage = draft.sandbox_default_incus_vm_image.trim();
  const defaultIncusVmImageChanged = defaultIncusVmImage !== (hub.sandbox_default_incus_vm_image ?? "");
  const defaultIncusContainerImage = draft.sandbox_default_incus_container_image.trim();
  const defaultIncusContainerImageChanged = defaultIncusContainerImage !== (hub.sandbox_default_incus_container_image ?? "");
  const defaultIncusCloudInit = draft.sandbox_default_incus_cloud_init.trim() ? draft.sandbox_default_incus_cloud_init : "";
  const defaultIncusCloudInitChanged = defaultIncusCloudInit !== (hub.sandbox_default_incus_cloud_init ?? "");
  const defaultTartImage = draft.sandbox_default_tart_image.trim();
  const defaultTartImageChanged = defaultTartImage !== (hub.sandbox_default_tart_image ?? "");
  const changed = {
    preview_domain: draft.preview_domain.trim() !== hub.preview_domain ? draft.preview_domain.trim() : null,
    default_branch: draft.default_branch.trim() !== hub.default_branch ? draft.default_branch.trim() : null,
    origin_poll_secs: !pollBad && poll !== hub.origin_poll_secs ? poll : null,
    sync_mode: draft.sync_mode !== hub.sync_mode ? draft.sync_mode : null,
    agent_limits: limits && LIMITS.some((l) => limits[l.key] !== hub.agent_limits[l.key]) ? limits : null,
    helper_agent: helperChanged ? helper : null,
    ...(guestUrlChanged && !guestUrlBad ? { hub_guest_url: guestUrl || null } : {}),
    ...(gitNameChanged ? { sandbox_git_name: gitName || null } : {}),
    ...(gitEmailChanged ? { sandbox_git_email: gitEmail || null } : {}),
    ...(idleStopChanged ? { sandbox_idle_stop_mins: idleStop } : {}),
    ...(defaultOciImageChanged ? { sandbox_default_oci_image: defaultOciImage || null } : {}),
    ...(defaultIncusVmImageChanged ? { sandbox_default_incus_vm_image: defaultIncusVmImage || null } : {}),
    ...(defaultIncusContainerImageChanged ? { sandbox_default_incus_container_image: defaultIncusContainerImage || null } : {}),
    ...(defaultIncusCloudInitChanged ? { sandbox_default_incus_cloud_init: defaultIncusCloudInit || null } : {}),
    ...(defaultTartImageChanged ? { sandbox_default_tart_image: defaultTartImage || null } : {}),
  };
  const dirty =
    poll !== hub.origin_poll_secs ||
    guestUrlChanged ||
    gitNameChanged ||
    gitEmailChanged ||
    idleStop !== (hub.sandbox_idle_stop_mins ?? 0) ||
    defaultOciImageChanged ||
    defaultIncusVmImageChanged ||
    defaultIncusContainerImageChanged ||
    defaultIncusCloudInitChanged ||
    defaultTartImageChanged ||
    LIMITS.some((l) => draft.limits[l.key] !== hub.agent_limits[l.key]) ||
    Object.values(changed).some((v) => v !== null);
  dirtyRef.current = dirty;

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

  const agent = draft.helper_harness || null;
  const concreteModels = concreteAgentModels(models?.models ?? []);
  const suggestions = concreteModels.map((m) => ({ value: m.id, label: m.name !== m.id ? m.name : undefined }));
  const modelHint = !agent
    ? "Models belong to an agent. Choose one first."
    : models === null
      ? "The quickest model the agent offers, unless you name one."
      : concreteModels.length
        ? `The quickest model ${harnessLabel(agent)} offers, unless you name one. Pick from what it offered, or type any name.`
        : `The quickest model ${harnessLabel(agent)} offers, unless you name one. It has not listed its models yet; that happens when a chat of it starts, so type a name.`;
  const effortHint =
    agent && !EFFORTS[agent].length
      ? `${harnessLabel(agent)} has no effort setting.`
      : "Least effort is quickest. Higher effort can write better messages and groupings, and takes longer. An agent without the step takes its nearest one.";

  return (
    <>
      {notAdmin ? <Notice tone="muted">Hub-wide settings can only be changed by an administrator.</Notice> : null}
      {uiDisabled ? (
        <Notice tone="muted">
          Hub UI configuration editing is disabled (allow_ui_config_edit = false). Edit <span className="font-mono">{hub.config_path || "hub.toml"}</span> or <span className="font-mono">TURNOUT_*</span> environment variables instead.
        </Notice>
      ) : null}
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (!readOnly && dirty && !offline && !pollBad && !limitsBad && !guestUrlBad && !idleStopBad && !saving) void save();
        }}
      >
        <Group
          id="hub.helper_agent"
          title="Agent for small jobs"
          description="Writes commit messages and names chats. Each is a short one-off session of an agent: no tools, nothing remembered afterwards."
        >
          <Setting id="hub.helper_agent.harness">
            <FieldRow
              label="Agent"
              hint={envHint(
                "helper_agent_harness",
                agent
                  ? `A computer that doesn't have ${harnessLabel(agent)} uses the automatic choice.`
                  : "Automatic: the agent of the branch's latest chat, else the first one the computer has.",
              )}
            >
              <Select<HarnessKind | "">
                label="Agent for small jobs"
                disabled={fieldDisabled("helper_agent_harness")}
                value={draft.helper_harness}
                onChange={(helper_harness) => setDraft((d) => ({ ...d, helper_harness, helper_model: helper_harness === d.helper_harness ? d.helper_model : "" }))}
                options={HELPER_AGENTS}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.helper_agent.model">
            <FieldRow label="Model" hint={envHint("helper_agent_model", modelHint)}>
              <TextField
                mono
                aria-label="Model for small jobs"
                disabled={!agent || fieldDisabled("helper_agent_model")}
                placeholder={agent ? "Quickest the agent offers" : "Automatic"}
                value={draft.helper_model}
                suggestions={suggestions}
                maxLength={200}
                onValue={(helper_model) => setDraft((d) => ({ ...d, helper_model }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.helper_agent.effort">
            <FieldRow label="Effort" hint={envHint("helper_agent_effort", effortHint)}>
              <Select<Effort | "">
                label="Effort for small jobs"
                disabled={(!!agent && !EFFORTS[agent].length) || fieldDisabled("helper_agent_effort")}
                value={draft.helper_effort}
                onChange={(helper_effort) => setDraft((d) => ({ ...d, helper_effort }))}
                options={helperEffortOptions(agent, draft.helper_effort)}
              />
            </FieldRow>
          </Setting>
        </Group>

        <Group
          id="hub.limits"
          title="Subagent limits"
          description="An agent can start other chats, on its branch or another one. The Hub holds them to these limits and tells the agent which one it hit."
        >
          {LIMITS.map((l) => {
            const envKey = `agent_${l.key}`;
            return (
              <Setting key={l.key} id={`hub.limits.${l.key}`}>
                <FieldRow label={l.label} hint={envHint(envKey, l.hint)} error={!validLimit(draft.limits[l.key]) ? `A whole number from 1 to ${MAX_LIMIT}` : null}>
                  <NumberInput
                    label={l.label.toLowerCase()}
                    className="sm:max-w-44"
                    unit={l.unit}
                    min={1}
                    max={MAX_LIMIT}
                    disabled={fieldDisabled(envKey)}
                    value={draft.limits[l.key]}
                    onValue={(v) => setDraft((d) => ({ ...d, limits: { ...d.limits, [l.key]: v } }))}
                  />
                </FieldRow>
              </Setting>
            );
          })}
        </Group>

        <Group id="hub.sync_group" title="Sync" description="Nodes keep their folders and the Hub in step. Pushing to origin is always yours to do.">
          <Setting id="hub.sync">
            <FieldRow
              label="Sync"
              hint={envHint(
                "sync_mode",
                draft.sync_mode === "manual"
                  ? "Work stays on the node until you press Sync on a branch. What isn't synced is marked. Turnout still syncs when it must: moving a chat, merging, committing, editing, checks, or opening the Code page."
                  : "Every change reaches the Hub a moment after it is made, so any device sees it and you can move a chat at any time.",
              )}
            >
              <Select<SyncMode>
                label="Sync"
                disabled={fieldDisabled("sync_mode")}
                value={draft.sync_mode}
                onChange={(sync_mode) => setDraft((d) => ({ ...d, sync_mode }))}
                options={[
                  { value: "automatic", label: "Automatic" },
                  { value: "manual", label: "When I press Sync" },
                ]}
              />
            </FieldRow>
          </Setting>
        </Group>

        <Group id="hub.sandboxes" title="Sandboxes" description="How sandboxes reach this Hub, commit Git changes, and stop when idle. Individual backends can override the Hub URL.">
          <Setting id="hub.guest_url">
            <FieldRow
              wide
              label="Hub URL for sandboxes"
              hint={envHint(
                "hub_guest_url",
                "HTTP(S) address as VMs and containers see it (e.g. http://10.169.184.1:7878 for local Incus, or your LAN/Tailscale URL). Leave blank to use hub.toml or the Hub listen address.",
              )}
              error={guestUrlBad ? "Must start with http:// or https://" : null}
            >
              <TextField
                mono
                disabled={fieldDisabled("hub_guest_url")}
                placeholder="http://10.169.184.1:7878"
                value={draft.hub_guest_url}
                onValue={(hub_guest_url) => setDraft((d) => ({ ...d, hub_guest_url }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_git_name">
            <FieldRow
              label="Sandbox Git name"
              hint={envHint(
                "sandbox_git_name",
                "Author name configured for commits made inside newly created sandboxes. Leave blank to use the Hub host's Git config.",
              )}
            >
              <TextField
                disabled={fieldDisabled("sandbox_git_name")}
                placeholder="Turnout"
                maxLength={200}
                value={draft.sandbox_git_name}
                onValue={(sandbox_git_name) => setDraft((d) => ({ ...d, sandbox_git_name }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_git_email">
            <FieldRow
              label="Sandbox Git email"
              hint={envHint(
                "sandbox_git_email",
                "Author email configured for commits made inside newly created sandboxes.",
              )}
            >
              <TextField
                mono
                disabled={fieldDisabled("sandbox_git_email")}
                placeholder="you@example.com"
                maxLength={200}
                value={draft.sandbox_git_email}
                onValue={(sandbox_git_email) => setDraft((d) => ({ ...d, sandbox_git_email }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_idle_stop">
            <FieldRow
              label="Stop idle sandboxes"
              hint={envHint(
                "sandbox_idle_stop_mins",
                "Automatically stop online VMs and containers after this many minutes with no active chats, terminals, or apps. Set to 0 to never auto-stop.",
              )}
              error={idleStopBad ? "A whole number from 0 to 10080 minutes (7 days)" : null}
            >
              <NumberInput
                label="stop idle sandboxes"
                className="sm:max-w-44"
                unit="minutes"
                min={0}
                max={10_080}
                step={15}
                disabled={fieldDisabled("sandbox_idle_stop_mins")}
                value={draft.sandbox_idle_stop_mins}
                onValue={(sandbox_idle_stop_mins) => setDraft((d) => ({ ...d, sandbox_idle_stop_mins }))}
              />
            </FieldRow>
          </Setting>
        </Group>

        <Group
          id="hub.sandbox_defaults"
          title="Sandbox defaults"
          description="Default images and Incus cloud-init when not overridden. Precedence: .turnout.toml > backend settings > Hub defaults."
        >
          <Setting id="hub.sandbox_default_oci_image">
            <FieldRow
              wide
              label="Default OCI image"
              hint={envHint("sandbox_default_oci_image", `Docker / Podman containers and KVM microVMs. Leave blank for ${DEFAULT_OCI_IMAGE}.`)}
            >
              <TextField
                mono
                disabled={fieldDisabled("sandbox_default_oci_image")}
                placeholder={DEFAULT_OCI_IMAGE}
                value={draft.sandbox_default_oci_image}
                onValue={(sandbox_default_oci_image) => setDraft((d) => ({ ...d, sandbox_default_oci_image }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_default_incus_vm_image">
            <FieldRow
              wide
              label="Default Incus VM image"
              hint={envHint("sandbox_default_incus_vm_image", `Incus virtual machines. Leave blank for ${DEFAULT_INCUS_VM_IMAGE}.`)}
            >
              <TextField
                mono
                disabled={fieldDisabled("sandbox_default_incus_vm_image")}
                placeholder={DEFAULT_INCUS_VM_IMAGE}
                value={draft.sandbox_default_incus_vm_image}
                onValue={(sandbox_default_incus_vm_image) => setDraft((d) => ({ ...d, sandbox_default_incus_vm_image }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_default_incus_container_image">
            <FieldRow
              wide
              label="Default Incus container image"
              hint={envHint("sandbox_default_incus_container_image", `Incus containers. Leave blank for ${DEFAULT_INCUS_CONTAINER_IMAGE}.`)}
            >
              <TextField
                mono
                disabled={fieldDisabled("sandbox_default_incus_container_image")}
                placeholder={DEFAULT_INCUS_CONTAINER_IMAGE}
                value={draft.sandbox_default_incus_container_image}
                onValue={(sandbox_default_incus_container_image) => setDraft((d) => ({ ...d, sandbox_default_incus_container_image }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_default_incus_cloud_init">
            <FieldRow
              wide
              label="Default Incus cloud-init"
              hint={envHint(
                "sandbox_default_incus_cloud_init",
                "Optional cloud-init.user-data applied to new Incus instances. Overridable per backend and in .turnout.toml; never needed for turnoutd itself.",
              )}
            >
              <TextArea
                mono
                rows={3}
                disabled={fieldDisabled("sandbox_default_incus_cloud_init")}
                placeholder={"#cloud-config\npackages:\n  - ripgrep"}
                value={draft.sandbox_default_incus_cloud_init}
                onValue={(sandbox_default_incus_cloud_init) => setDraft((d) => ({ ...d, sandbox_default_incus_cloud_init }))}
              />
            </FieldRow>
          </Setting>
          <Setting id="hub.sandbox_default_tart_image">
            <FieldRow
              wide
              label="Default Tart image"
              hint={envHint("sandbox_default_tart_image", `Tart macOS VMs on Apple Silicon. Leave blank for ${DEFAULT_TART_IMAGE}.`)}
            >
              <TextField
                mono
                disabled={fieldDisabled("sandbox_default_tart_image")}
                placeholder={DEFAULT_TART_IMAGE}
                value={draft.sandbox_default_tart_image}
                onValue={(sandbox_default_tart_image) => setDraft((d) => ({ ...d, sandbox_default_tart_image }))}
              />
            </FieldRow>
          </Setting>
        </Group>

        <Group id="hub.origin" title="Previews, branches and origin">
          <Setting id="hub.preview_domain">
            <FieldRow
              label="Preview domain"
              hint={envHint(
                "preview_domain",
                <>
                  Previews open at <span className="font-mono">&lt;branch&gt;.&lt;project&gt;.{draft.preview_domain || "…"}</span>
                </>,
              )}
            >
              <TextField mono disabled={fieldDisabled("preview_domain")} value={draft.preview_domain} onValue={(preview_domain) => setDraft((d) => ({ ...d, preview_domain }))} />
            </FieldRow>
          </Setting>
          <Setting id="hub.default_branch">
            <FieldRow label="Default branch" hint={envHint("default_branch", "For new projects without a detectable default.")}>
              <TextField mono disabled={fieldDisabled("default_branch")} value={draft.default_branch} onValue={(default_branch) => setDraft((d) => ({ ...d, default_branch }))} />
            </FieldRow>
          </Setting>
          <Setting id="hub.poll">
            <FieldRow label="Origin poll interval" hint={envHint("origin_poll_secs", "How often origins, pull requests and CI are checked.")} error={pollBad ? "At least 10 whole seconds" : null}>
              <NumberInput
                label="poll interval"
                className="sm:max-w-44"
                unit="seconds"
                min={10}
                step={10}
                disabled={fieldDisabled("origin_poll_secs")}
                value={draft.origin_poll_secs}
                onValue={(origin_poll_secs) => setDraft((d) => ({ ...d, origin_poll_secs }))}
              />
            </FieldRow>
          </Setting>
        </Group>

        {!readOnly && (dirty || error) ? (
          <FormActions
            className="sticky bottom-0 z-10 mb-12 border-t border-line bg-bg py-3"
            status={error ? <span role="alert" className="text-err">{error}</span> : "Unsaved changes"}
          >
            {dirty ? (
              <Button variant="ghost" disabled={saving} onClick={() => apply(hub)}>
                Discard
              </Button>
            ) : null}
            <Button variant="primary" type="submit" busy={saving} disabled={!dirty || offline || pollBad || limitsBad || guestUrlBad || idleStopBad} title={offline ? NEEDS_HUB : undefined}>
              Save Hub settings
            </Button>
          </FormActions>
        ) : null}
      </form>
      <Group id="hub.status" title="This Hub">
        <InfoRow label="Version" value={version ?? "unknown"} />
        <InfoRow label="Data folder" value={hub.hub_data_dir} />
        {hub.config_path ? <InfoRow label="Config file" value={hub.config_path} copy={hub.config_path} /> : null}
        <InfoRow label="Endpoint ID" value={hub.endpoint_id} copy={hub.endpoint_id} />
      </Group>
    </>
  );
}
