// Add-a-computer (join token) and New-sandbox modals. The join command itself is written only in `lib/join.ts`.
import { useState, type FormEvent, type ReactNode } from "react";
import type { JoinTokenResponse, Project, ProjectId, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, notify } from "../../store/app";
import { Button, CopyButton, cx, ErrorLine, Modal } from "../../components/ui";
import { CheckboxCard, Field, RadioCards, Select, TextField } from "../../components/form";
import { IconClock, IconTerminal } from "../../components/icons";
import { joinCommand, type NodeRolesChoice } from "../../lib/join";
import { DEFAULT_INCUS_CONTAINER_IMAGE, DEFAULT_INCUS_VM_IMAGE, DEFAULT_OCI_IMAGE, DEFAULT_TART_IMAGE } from "./backendForm";

/** Terminal-style block with a copy button. */
function CommandBlock({ command, testId }: { command: string; testId?: string }) {
  return (
    <div className="overflow-hidden rounded-lg bg-bg outline -outline-offset-1 outline-line-strong">
      <div className="flex h-8 items-center justify-between border-b border-line pr-1 pl-3 text-2xs text-faint">
        <span className="inline-flex items-center gap-1.5">
          <IconTerminal size={12} />
          Shell
        </span>
        <CopyButton text={command} label="Copy command" />
      </div>
      <pre className="overflow-x-auto px-3 py-2.5 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap text-fg" data-testid={testId}>
        <span aria-hidden className="text-faint select-none">$ </span>
        {command}
      </pre>
    </div>
  );
}

function Detail({ label, children, mono }: { label: string; children: ReactNode; mono?: boolean }) {
  return (
    <>
      <dt className="text-faint">{label}</dt>
      <dd className={cx("min-w-0 truncate text-muted", mono && "font-mono")}>{children}</dd>
    </>
  );
}

export function JoinTokenModal({ roles: initial, onClose }: { roles: NodeRolesChoice; onClose: () => void }) {
  const [roles, setRoles] = useState(initial);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<JoinTokenResponse | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setResult(await api.createJoinToken({ name: name.trim(), parent_node_id: null }));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  if (result) {
    return (
      <Modal
        title={`Connect ${name.trim()}`}
        description="Run this on the computer. It joins the Hub and keeps running in the background as your user's service (turnoutd leave removes it); no open ports needed."
        onClose={onClose}
        size="lg"
        footer={
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        }
      >
        <CommandBlock command={joinCommand(result, name.trim(), roles)} testId="join-command" />
        <p className="mt-2.5 flex items-center gap-1.5 text-2xs text-warn">
          <IconClock size={12} className="shrink-0" />
          Works once, until {new Date(result.expires_at).toLocaleString()}. It won't be shown again.
        </p>
        <dl className="mt-4 grid grid-cols-[7rem_1fr] gap-x-3 gap-y-1.5 border-t border-line pt-3.5 text-xs">
          <Detail label="Role">{[roles.chats && "Runs chats", roles.executors && "Runs built-in sandboxes"].filter(Boolean).join(", ")}</Detail>
          <Detail label="Node ID" mono>
            {result.node_id}
          </Detail>
          <Detail label="Hub endpoint" mono>
            {result.hub_endpoint_id}
          </Detail>
        </dl>
      </Modal>
    );
  }

  return (
    <Modal
      title="Add a computer"
      description="Any computer that can reach the Hub: a laptop, a server, a VM. You get a command to run on it."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="join-token" busy={busy} disabled={!name.trim() || !(roles.chats || roles.executors)}>
            Get command
          </Button>
        </>
      }
    >
      <form id="join-token" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        <Field label="What is it for?" group hint={roles.chats || roles.executors ? undefined : <span className="text-warn">Pick at least one.</span>}>
          <div className="grid gap-2">
            <CheckboxCard
              title="Run chats on it"
              description="Agents work directly on the computer, next to its files. They have to be installed there."
              checked={roles.chats}
              onValue={(chats) => setRoles((r) => ({ ...r, chats }))}
            />
            <CheckboxCard
              title="Run built-in sandboxes on it"
              description="Sandboxes Turnout runs itself on this computer: Docker / Podman containers & KVM microVMs, or Tart macOS VMs. For Incus or remote Docker/Podman, connect them under Sandbox Providers."
              checked={roles.executors}
              onValue={(executors) => setRoles((r) => ({ ...r, executors }))}
            />
          </div>
        </Field>
        <Field label="Name" hint="Shown on the Nodes page. Passed to the command as --node-name.">
          <TextField autoFocus placeholder="workstation" autoComplete="off" spellCheck={false} value={name} onValue={setName} />
        </Field>
      </form>
    </Modal>
  );
}

/** A new sandbox on one backend, optionally scoped to a project (opinionated default: 1 per project, with VMs on Incus). */
export function ProvisionModal({
  backend,
  projects = [],
  defaultProjectId = null,
  onCreated,
  onClose,
}: {
  backend: SandboxBackend;
  projects?: Project[];
  defaultProjectId?: ProjectId | null;
  onCreated?: (nodeId: string) => void;
  onClose: () => void;
}) {
  const caps = backend.capabilities;
  const both = caps.containers && caps.vms;
  const settings = backend.settings as Record<string, unknown> | undefined;
  const defaultVm =
    caps.vms &&
    (!caps.containers ||
      (backend.kind === "incus" && settings?.default_vm !== false) ||
      (backend.kind === "oci" && settings?.default_vm === true));
  const [vm, setVm] = useState(defaultVm);
  const [projectId, setProjectId] = useState<string>(defaultProjectId ?? "");
  const [name, setName] = useState("");
  const [template, setTemplate] = useState("");
  const kind = KIND_TEXT[backend.kind] ?? GENERIC;
  const canSubmit = !!name.trim() || !!projectId;

  function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit) return;
    const label = name.trim() || projects.find((p) => p.id === projectId)?.name || "sandbox";
    notify("info", `Creating ${label} on ${backend.name}…`);
    api
      .provisionSandbox(backend.id, {
        name: name.trim() || null,
        project_id: projectId || null,
        template: template.trim() || null,
        vm,
      })
      .then(
        (child) => {
          handleServerEvent({ type: "node_upserted", node: child });
          onCreated?.(child.id);
        },
        (err) => notify("error", `Creating ${label} failed: ${errorMessage(err)}`),
      );
    onClose();
  }

  return (
    <Modal
      title="New sandbox"
      description={`A fresh runner on ${backend.name}. Agents in it can't reach your host files.`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="provision" disabled={!canSubmit}>
            Create sandbox
          </Button>
        </>
      }
    >
      <form id="provision" onSubmit={submit} className="pt-1">
        {both ? (
          <Field label="Kind" group>
            <RadioCards
              label="Kind"
              value={vm ? "vm" : "container"}
              onChange={(v) => setVm(v === "vm")}
              options={
                backend.kind === "oci"
                  ? [
                      { value: "vm", title: "KVM microVM", description: "Own kernel via krun / kata-runtime from the same OCI image." },
                      { value: "container", title: "Container", description: "Starts fast, shares the host kernel." },
                    ]
                  : [
                      { value: "vm", title: "Virtual machine", description: "Own kernel, full isolation." },
                      { value: "container", title: "Container", description: "Starts fast, shares the server's kernel." },
                    ]
              }
            />
          </Field>
        ) : null}
        {projects.length ? (
          <Field label="Project" optional hint="Scopes this sandbox to a project so picking this provider in that project finds it automatically.">
            <Select
              label="Project"
              value={projectId}
              placeholder="Unscoped (manual)"
              options={[
                { value: "", label: "Unscoped (shared)" },
                ...projects.map((p) => ({ value: p.id, label: p.name })),
              ]}
              onChange={(v) => setProjectId(v ?? "")}
            />
          </Field>
        ) : null}
        <Field label="Name" optional={!!projectId} hint={projectId ? "Leave empty to auto-name after the project (e.g. my-app, my-app-2)." : undefined}>
          <TextField autoFocus placeholder={projectId ? "Auto-named from project" : "sandbox-1"} autoComplete="off" spellCheck={false} value={name} onValue={setName} />
        </Field>
        <Field label={kind.label} optional hint="Empty: uses .turnout.toml, backend, or Hub default.">
          <TextField mono placeholder={vm ? kind.vmPlaceholder : kind.placeholder} value={template} onValue={setTemplate} />
        </Field>
      </form>
    </Modal>
  );
}

const GENERIC = { label: "Image", placeholder: "", vmPlaceholder: "" };
const KIND_TEXT: Partial<Record<string, { label: string; placeholder: string; vmPlaceholder: string }>> = {
  incus: { label: "Image", placeholder: DEFAULT_INCUS_CONTAINER_IMAGE, vmPlaceholder: DEFAULT_INCUS_VM_IMAGE },
  tart: { label: "Base VM image", placeholder: DEFAULT_TART_IMAGE, vmPlaceholder: DEFAULT_TART_IMAGE },
  oci: { label: "Image", placeholder: DEFAULT_OCI_IMAGE, vmPlaceholder: DEFAULT_OCI_IMAGE },
};
