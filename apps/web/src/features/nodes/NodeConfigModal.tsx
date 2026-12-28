// Remote node `node.toml` configuration modal (Nodes page → Configure node.toml…).
// Talks to `GET` / `PATCH /api/v1/nodes/{id}/config`, proxied by the Hub to the daemon over iroh RPC.
import { useCallback, useEffect, useState } from "react";
import type { Node, NodeConfigView, UpdateNodeConfigRequest } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { Button, cx, ErrorLine, Modal, Spinner } from "../../components/ui";
import { FieldRow, NumberInput, SwitchRow, TextArea, TextField } from "../../components/form";
import { notify } from "../../store/app";

const envVar = (key: string) => `TURNOUT_${key.toUpperCase()}`;

type Tab = "form" | "toml";

type FormDraft = {
  node_name: string;
  code_root: string;
  worktree_root: string;
  hub_url: string;
  cas_debounce_ms: number | null;
  browser_path: string;
  run_chats: boolean;
  host_sandboxes: boolean;
  isolate_network: boolean;
};

const draftOf = (c: NodeConfigView): FormDraft => ({
  node_name: c.node_name,
  code_root: c.code_root,
  worktree_root: c.worktree_root ?? "",
  hub_url: c.hub_url ?? "",
  cas_debounce_ms: c.cas_debounce_ms,
  browser_path: c.browser_path ?? "",
  run_chats: c.run_chats,
  host_sandboxes: c.host_sandboxes,
  isolate_network: c.isolate_network,
});

function diffPatch(c: NodeConfigView, d: FormDraft): UpdateNodeConfigRequest {
  const base = draftOf(c);
  const p: UpdateNodeConfigRequest = {};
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

export function NodeConfigModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [tab, setTab] = useState<Tab>("form");
  const [cfg, setCfg] = useState<NodeConfigView | null>(null);
  const [draft, setDraft] = useState<FormDraft | null>(null);
  const [toml, setToml] = useState("");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const apply = useCallback((c: NodeConfigView) => {
    setCfg(c);
    setDraft(draftOf(c));
    setToml(c.toml ?? "");
    setError(null);
  }, []);

  useEffect(() => {
    let live = true;
    setLoading(true);
    setError(null);
    api
      .getNodeConfig(node.id)
      .then((c) => live && apply(c))
      .catch((e) => live && setError(errorMessage(e)))
      .finally(() => live && setLoading(false));
    return () => {
      live = false;
    };
  }, [node.id, apply]);

  const readOnly = cfg ? cfg.allow_ui_config_edit === false : true;
  const envSet = new Set(cfg?.env_overrides ?? []);
  const envLocked = (k: string) => envSet.has(k);
  const locked = (k: string) => readOnly || envLocked(k);

  const formPatch = cfg && draft ? diffPatch(cfg, draft) : {};
  const formDirty = Object.keys(formPatch).length > 0;
  const tomlDirty = cfg !== null && toml !== (cfg.toml ?? "");
  const activeDirty = tab === "toml" ? tomlDirty : formDirty;

  const save = async () => {
    if (!cfg || readOnly) return;
    setSaving(true);
    setError(null);
    try {
      const req: UpdateNodeConfigRequest = tab === "toml" ? { toml } : formPatch;
      const updated = await api.updateNodeConfig(node.id, req);
      apply(updated);
      notify("info", `Saved node.toml on ${node.name}`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      size="lg"
      title={`Configure ${node.name}`}
      description={cfg ? `Editing ${cfg.config_path} · Strict precedence: ENV > node.toml > defaults` : "Loading daemon configuration…"}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Close
          </Button>
          {!readOnly ? (
            <Button variant="primary" busy={saving} disabled={!activeDirty || loading} onClick={() => void save()}>
              {tab === "toml" ? "Save node.toml" : "Save settings"}
            </Button>
          ) : null}
        </>
      }
    >
      {loading ? (
        <div className="flex items-center gap-2 py-8 text-xs text-muted">
          <Spinner /> Loading node configuration…
        </div>
      ) : !cfg || !draft ? (
        <ErrorLine error={error ?? "Could not load node configuration."} />
      ) : (
        <div className="flex flex-col gap-4">
          <ErrorLine error={error} className="mb-0" />
          {readOnly ? (
            <div className="rounded-lg border border-line bg-surface/50 px-3 py-2 text-xs text-muted">
              {cfg.ui_edit_disabled_reason ?? "UI configuration editing is disabled on this node (allow_ui_config_edit = false)."}
            </div>
          ) : null}
          {cfg.restart_required ? (
            <div className="rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-xs text-fg">
              Saved changes to restart-only options take effect the next time <span className="font-mono">turnoutd</span> restarts on {node.name}.
            </div>
          ) : null}
          {cfg.env_overrides.length ? (
            <p className="text-xs text-muted">
              Environment/CLI overrides on this node (always win over <span className="font-mono">node.toml</span>):{" "}
              <span className="font-mono text-fg">{cfg.env_overrides.map(envVar).join(", ")}</span>
            </p>
          ) : null}

          <div className="flex items-center gap-1 border-b border-line pb-2" role="tablist">
            {(
              [
                ["form", "Settings"],
                ["toml", "node.toml"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={tab === id}
                onClick={() => setTab(id)}
                className={cx(
                  "rounded-md px-2.5 py-1 text-xs font-medium transition-colors",
                  tab === id ? "bg-fg text-bg" : "text-muted hover:text-fg",
                )}
              >
                {label}
              </button>
            ))}
          </div>

          {tab === "form" ? (
            <div className="flex flex-col divide-y divide-line">
              <div className="pb-2">
                <SwitchRow
                  className="py-2.5"
                  title="Run chats"
                  description={envLocked("run_chats") ? "Pinned by TURNOUT_RUN_CHATS." : "Agents work directly on this computer."}
                  checked={draft.run_chats}
                  disabled={saving || locked("run_chats")}
                  onChange={(run_chats) => setDraft((d) => (d ? { ...d, run_chats } : d))}
                />
                <SwitchRow
                  className="py-2.5"
                  title="Run sandboxes"
                  description={
                    envLocked("host_sandboxes")
                      ? "Pinned by TURNOUT_HOST_SANDBOXES."
                      : "Start built-in OCI (containers & KVM microVMs) or Tart macOS VM sandboxes here."
                  }
                  checked={draft.host_sandboxes}
                  disabled={saving || locked("host_sandboxes")}
                  onChange={(host_sandboxes) => setDraft((d) => (d ? { ...d, host_sandboxes } : d))}
                />
                {cfg.isolate_network_unavailable === null || draft.isolate_network ? (
                  <SwitchRow
                    className="py-2.5"
                    title="Network namespace per chat"
                    description={
                      envLocked("isolate_network")
                        ? "Pinned by TURNOUT_ISOLATE_NETWORK."
                        : (cfg.isolate_network_unavailable ?? "Isolate each chat's localhost with bwrap + pasta.")
                    }
                    checked={draft.isolate_network}
                    disabled={saving || locked("isolate_network") || (cfg.isolate_network_unavailable !== null && !draft.isolate_network)}
                    onChange={(isolate_network) => setDraft((d) => (d ? { ...d, isolate_network } : d))}
                  />
                ) : null}
              </div>

              <div className="flex flex-col gap-3 py-3">
                <FieldRow label="Node name" hint={envLocked("node_name") ? "Pinned by TURNOUT_NODE_NAME." : "Shown on the Nodes page."}>
                  <TextField
                    disabled={locked("node_name") || saving}
                    value={draft.node_name}
                    onValue={(node_name) => setDraft((d) => (d ? { ...d, node_name } : d))}
                    maxLength={64}
                  />
                </FieldRow>
                <FieldRow wide label="Projects folder" hint={envLocked("code_root") ? "Pinned by TURNOUT_CODE_ROOT." : "Absolute path on this node."}>
                  <TextField
                    mono
                    disabled={locked("code_root") || saving}
                    value={draft.code_root}
                    onValue={(code_root) => setDraft((d) => (d ? { ...d, code_root } : d))}
                  />
                </FieldRow>
                <FieldRow
                  wide
                  label="Worktrees folder"
                  hint={envLocked("worktree_root") ? "Pinned by TURNOUT_WORKTREE_ROOT." : "Blank = <code_root>/<repo>-turnout/<branch>."}
                >
                  <TextField
                    mono
                    disabled={locked("worktree_root") || saving}
                    value={draft.worktree_root}
                    placeholder={`${draft.code_root.replace(/\/+$/, "")}/<repo>-turnout/`}
                    onValue={(worktree_root) => setDraft((d) => (d ? { ...d, worktree_root } : d))}
                  />
                </FieldRow>
                <FieldRow wide label="Hub URL" hint={envLocked("hub_url") ? "Pinned by TURNOUT_HUB_URL." : "Hub address this node dials."}>
                  <TextField
                    mono
                    disabled={locked("hub_url") || saving}
                    value={draft.hub_url}
                    onValue={(hub_url) => setDraft((d) => (d ? { ...d, hub_url } : d))}
                  />
                </FieldRow>
                <FieldRow label="Sync delay" hint={envLocked("cas_debounce_ms") ? "Pinned by TURNOUT_CAS_DEBOUNCE_MS." : "CAS snapshot debounce."}>
                  <NumberInput
                    label="sync delay"
                    className="sm:max-w-44"
                    unit="ms"
                    min={0}
                    step={500}
                    disabled={locked("cas_debounce_ms") || saving}
                    value={draft.cas_debounce_ms}
                    onValue={(cas_debounce_ms) => setDraft((d) => (d ? { ...d, cas_debounce_ms } : d))}
                  />
                </FieldRow>
                <FieldRow
                  wide
                  label="Browser path"
                  hint={
                    envLocked("browser_path")
                      ? "Pinned by TURNOUT_BROWSER_PATH."
                      : cfg.browser
                        ? `Detected: ${cfg.browser}`
                        : "Blank = search PATH."
                  }
                >
                  <TextField
                    mono
                    disabled={locked("browser_path") || saving}
                    value={draft.browser_path}
                    placeholder="Search PATH"
                    onValue={(browser_path) => setDraft((d) => (d ? { ...d, browser_path } : d))}
                  />
                </FieldRow>
              </div>
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              <TextArea
                mono
                aria-label="Remote node.toml"
                disabled={readOnly || saving}
                rows={14}
                value={toml}
                onValue={(v) => {
                  setToml(v);
                  setError(null);
                }}
                placeholder={
                  '# Every option from docs/CONFIG.md is valid here.\n# Example:\n# oci_cpus = 4\n# oci_microvm_runtime = "auto" # krun / kata-runtime, or "off"\n# lsp_idle_secs = 900'
                }
              />
              <p className="text-2xs text-faint">
                Validated on {node.name} before saving. Set <span className="font-mono">allow_ui_config_edit = false</span> to lock future UI edits.
              </p>
            </div>
          )}
        </div>
      )}
    </Modal>
  );
}
