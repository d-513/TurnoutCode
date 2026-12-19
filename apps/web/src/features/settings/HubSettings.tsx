// Settings → Hub (`#/settings/hub`): global settings (`/settings`), then accounts on Git hosts (`GitHosts`) and the SSH key
// for Git (`GitSshKey`).
import { useEffect, useState } from "react";
import type { AgentLimits, AgentModels, Effort, GitAgent, HarnessKind, HubSettings, SyncMode } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { Button, cx, ErrorLine } from "../../components/ui";
import { FieldRow, FormActions, NumberInput, Select, TextField } from "../../components/form";
import { EFFORT_LABEL, EFFORTS, harnessLabel } from "../../lib/format";
import { appStore, logout, notify, useApp } from "../../store/app";
import { AGENTS } from "./agents/catalog";
import { GitHosts } from "./GitHosts";
import { GitSshKey } from "./GitSshKey";
import { Group, InfoRow, LoadingGroup, Setting } from "./parts";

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

/** Settings → Hub: the Hub's own settings, its Git accounts and key, then what to sign out of. */
export function HubSettingsTab() {
  return (
    <>
      <HubGlobalSettings />
      <GitHosts />
      <GitSshKey />
      <Group id="hub.sign_out" title="This device">
        <div className="flex flex-wrap items-center gap-3 py-3.5">
          <p className="min-w-0 flex-1 text-xs text-muted">Sign this device out of the Hub. Your chats and folders stay where they are.</p>
          <Button onClick={logout}>Sign out on this device</Button>
        </div>
      </Group>
    </>
  );
}

type Draft = {
  preview_domain: string;
  default_branch: string;
  origin_poll_secs: number | null;
  sync_mode: SyncMode;
  limits: LimitsDraft;
  git_harness: HarnessKind | "";
  git_model: string;
  git_effort: Effort | "";
};

const GIT_AGENTS: { value: HarnessKind | ""; label: string }[] = [
  { value: "", label: "Automatic" },
  ...AGENTS.map((h) => ({ value: h, label: harnessLabel(h) })),
];

const draftOf = (h: HubSettings): Draft => ({
  preview_domain: h.preview_domain,
  default_branch: h.default_branch,
  origin_poll_secs: h.origin_poll_secs,
  sync_mode: h.sync_mode,
  limits: limitsDraft(h.agent_limits),
  git_harness: h.git_agent.harness ?? "",
  git_model: h.git_agent.model ?? "",
  git_effort: h.git_agent.effort ?? "",
});

/** The agent, model and effort draft as the Hub stores them: a model only goes with an agent, effort with any. */
const gitAgentOf = (d: Draft): GitAgent => ({
  harness: d.git_harness || null,
  model: d.git_harness ? d.git_model.trim() || null : null,
  effort: d.git_effort || null,
});

const ALL_EFFORTS: Effort[] = ["low", "medium", "high", "xhigh", "max"];

/** Effort for git work: the agent's steps (every step while the agent is automatic), and the one chosen even if this agent lacks it. */
function gitEffortOptions(agent: HarnessKind | null, current: Effort | ""): { value: Effort | ""; label: string; hint?: string }[] {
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

function HubGlobalSettings() {
  const version = useApp((s) => s.hubVersion);
  const [hub, setHub] = useState<HubSettings | null>(null);
  const [draft, setDraft] = useState<Draft>({
    preview_domain: "",
    default_branch: "",
    origin_poll_secs: null,
    sync_mode: "automatic",
    limits: limitsDraft(null),
    git_harness: "",
    git_model: "",
    git_effort: "",
  });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const models = useModels(draft.git_harness);

  const apply = (h: HubSettings) => {
    setHub(h);
    setDraft(draftOf(h));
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
  const git = gitAgentOf(draft);
  const gitChanged = git.harness !== hub.git_agent.harness || git.model !== hub.git_agent.model || git.effort !== hub.git_agent.effort;
  const changed = {
    preview_domain: draft.preview_domain.trim() !== hub.preview_domain ? draft.preview_domain.trim() : null,
    default_branch: draft.default_branch.trim() !== hub.default_branch ? draft.default_branch.trim() : null,
    origin_poll_secs: !pollBad && poll !== hub.origin_poll_secs ? poll : null,
    sync_mode: draft.sync_mode !== hub.sync_mode ? draft.sync_mode : null,
    agent_limits: limits && LIMITS.some((l) => limits[l.key] !== hub.agent_limits[l.key]) ? limits : null,
    git_agent: gitChanged ? git : null,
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

  const agent = draft.git_harness || null;
  const suggestions = (models?.models ?? []).map((m) => ({ value: m.id, label: m.name !== m.id ? m.name : undefined }));
  const modelHint = !agent
    ? "Models belong to an agent. Choose one first."
    : models === null
      ? "The quickest model the agent offers, unless you name one."
      : models.models.length
        ? `The quickest model ${harnessLabel(agent)} offers, unless you name one. Pick from what it offered, or type any name.`
        : `The quickest model ${harnessLabel(agent)} offers, unless you name one. It has not listed its models yet; that happens when a chat of it starts, so type a name.`;
  const effortHint =
    agent && !EFFORTS[agent].length
      ? `${harnessLabel(agent)} has no effort setting.`
      : "Least effort is quickest. Higher effort can write better messages and groupings, and takes longer. An agent without the step takes its nearest one.";

  return (
    <>
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty && !pollBad && !limitsBad && !saving) void save();
      }}
    >
      <ErrorLine error={error} />
      <Group id="hub.origin" title="Previews, branches and origin">
        <Setting id="hub.preview_domain">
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
        </Setting>
        <Setting id="hub.default_branch">
          <FieldRow label="Default branch" hint="For new projects without a detectable default.">
            <TextField mono value={draft.default_branch} onValue={(default_branch) => setDraft((d) => ({ ...d, default_branch }))} />
          </FieldRow>
        </Setting>
        <Setting id="hub.poll">
          <FieldRow label="Origin poll interval" hint="How often origins, pull requests and CI are checked." error={pollBad ? "At least 10 whole seconds" : null}>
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
        </Setting>
      </Group>

      <Group id="hub.sync_group" title="Sync" description="Nodes keep their folders and the Hub in step. Pushing to origin is always yours to do.">
        <Setting id="hub.sync">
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
        </Setting>
      </Group>

      <Group
        id="hub.git_agent"
        title="Agent for git work"
        description="Commit messages, and how changes are split into commits, are written by a short one-off session of an agent: no tools, nothing remembered afterwards."
      >
        <Setting id="hub.git_agent.harness">
          <FieldRow
            label="Agent"
            hint={
              agent
                ? `A computer that doesn't have ${harnessLabel(agent)} uses the automatic choice.`
                : "Automatic: the agent of the branch's latest chat, else the first one the computer has."
            }
          >
            <Select<HarnessKind | "">
              label="Agent for git work"
              className="sm:max-w-60"
              value={draft.git_harness}
              onChange={(git_harness) => setDraft((d) => ({ ...d, git_harness, git_model: git_harness === d.git_harness ? d.git_model : "" }))}
              options={GIT_AGENTS}
            />
          </FieldRow>
        </Setting>
        <Setting id="hub.git_agent.model">
          <FieldRow label="Model" hint={modelHint}>
            <TextField
              mono
              className="sm:max-w-80"
              aria-label="Model for git work"
              disabled={!agent}
              placeholder={agent ? "Quickest the agent offers" : "Automatic"}
              value={draft.git_model}
              suggestions={suggestions}
              maxLength={200}
              onValue={(git_model) => setDraft((d) => ({ ...d, git_model }))}
            />
          </FieldRow>
        </Setting>
        <Setting id="hub.git_agent.effort">
          <FieldRow label="Effort" hint={effortHint}>
            <Select<Effort | "">
              label="Effort for git work"
              className="sm:max-w-60"
              disabled={!!agent && !EFFORTS[agent].length}
              value={draft.git_effort}
              onChange={(git_effort) => setDraft((d) => ({ ...d, git_effort }))}
              options={gitEffortOptions(agent, draft.git_effort)}
            />
          </FieldRow>
        </Setting>
      </Group>

      <Group
        id="hub.limits"
        title="Chats that agents start"
        description="An agent can start other chats, on its branch or another one. The Hub holds them to these limits and tells the agent which one it hit."
      >
        {LIMITS.map((l) => (
          <Setting key={l.key} id={`hub.limits.${l.key}`}>
            <FieldRow label={l.label} hint={l.hint} error={!validLimit(draft.limits[l.key]) ? `A whole number from 1 to ${MAX_LIMIT}` : null}>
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
          </Setting>
        ))}
      </Group>

      <FormActions className={cx("mb-12", dirty && "sticky bottom-0 z-10 border-t border-line bg-bg py-3")} status={dirty ? "Unsaved changes" : null}>
        {dirty ? (
          <Button variant="ghost" disabled={saving} onClick={() => apply(hub)}>
            Discard
          </Button>
        ) : null}
        <Button variant="primary" type="submit" busy={saving} disabled={!dirty || pollBad || limitsBad}>
          Save Hub settings
        </Button>
      </FormActions>
    </form>
    <Group id="hub.status" title="This Hub">
      <InfoRow label="Version" value={version ?? "unknown"} />
      <InfoRow label="Data folder" value={hub.hub_data_dir} />
      <InfoRow label="Endpoint ID" value={hub.endpoint_id} copy={hub.endpoint_id} />
    </Group>
    </>
  );
}
