// Add-node (join token) and New-sandbox modals.
import { useState, type FormEvent, type ReactNode } from "react";
import type { JoinTokenResponse, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, notify } from "../../store/app";
import { Button, CopyButton, cx, ErrorLine, Modal } from "../../components/ui";
import { CheckboxCard, Field, RadioCards, TextField } from "../../components/form";
import { IconClock, IconTerminal } from "../../components/icons";

/** What a computer does besides forwarding (any computer can be a route). At least one is on. */
export type NodeRolesChoice = { chats: boolean; executors: boolean };

export function joinCommand(t: JoinTokenResponse, name: string, roles: NodeRolesChoice): string {
  const q = (s: string) => (/^[\w.@/:+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);
  return [
    `turnoutd --hub ${t.hub_endpoint_id} --join-token ${t.token}`,
    name ? `--name ${q(name)}` : "",
    roles.chats ? "" : "--no-runner",
    roles.executors ? "" : "--no-executor",
  ]
    .filter(Boolean)
    .join(" ");
}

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
        description="Run this on the computer and leave it running. It connects to the Hub by itself; no open ports needed."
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
          <Detail label="Role">{[roles.chats && "Runs chats", roles.executors && "Runs Firecracker sandboxes"].filter(Boolean).join(", ")}</Detail>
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
      title="Add node"
      description="Connect another computer. You get a command to run on it."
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
              title="Run Firecracker sandboxes on it"
              description="Agents work in microVMs Turnout starts on this computer. Needs Firecracker and KVM. For Incus or Proxmox, add a sandbox backend instead."
              checked={roles.executors}
              onValue={(executors) => setRoles((r) => ({ ...r, executors }))}
            />
          </div>
        </Field>
        <Field label="Node name" hint="Shown on the Nodes page. Passed to the command as --name.">
          <TextField autoFocus placeholder="workstation" autoComplete="off" spellCheck={false} value={name} onValue={setName} />
        </Field>
      </form>
    </Modal>
  );
}

/** A new sandbox on one backend: a container or a VM, by name. */
export function ProvisionModal({ backend, onClose }: { backend: SandboxBackend; onClose: () => void }) {
  const caps = backend.capabilities;
  const both = caps.containers && caps.vms;
  const [vm, setVm] = useState(!caps.containers);
  const [name, setName] = useState("");
  const [template, setTemplate] = useState("");
  const kind = KIND_TEXT[backend.kind];

  function submit(e: FormEvent) {
    e.preventDefault();
    const label = name.trim();
    if (!label) return;
    // The node shows up as "Provisioning" right away; the request itself ends when it is ready.
    notify("info", `Creating ${label} on ${backend.name}…`);
    api.provisionSandbox(backend.id, { name: label, template: template.trim() || null, vm }).then(
      (child) => handleServerEvent({ type: "node_upserted", node: child }),
      (err) => notify("error", `Creating ${label} failed: ${errorMessage(err)}`),
    );
    onClose();
  }

  return (
    <Modal
      title="New sandbox"
      description={`A fresh runner on ${backend.name}. Agents in it can't reach your files.`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="provision" disabled={!name.trim()}>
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
              options={[
                { value: "container", title: "Container", description: "Starts in seconds, uses little memory, shares the server's kernel." },
                { value: "vm", title: "VM", description: "Has its own kernel, so it is isolated more strongly, and needs more memory." },
              ]}
            />
          </Field>
        ) : null}
        <Field label="Name">
          <TextField autoFocus placeholder="sandbox-1" autoComplete="off" spellCheck={false} value={name} onValue={setName} />
        </Field>
        <Field label={kind.label} optional hint="Empty: the backend's default.">
          <TextField mono placeholder={vm ? kind.vmPlaceholder : kind.placeholder} value={template} onValue={setTemplate} />
        </Field>
      </form>
    </Modal>
  );
}

const KIND_TEXT: Record<SandboxBackend["kind"], { label: string; placeholder: string; vmPlaceholder: string }> = {
  incus: { label: "Image", placeholder: "images:debian/12", vmPlaceholder: "images:debian/12/cloud" },
  proxmox: { label: "Template VM ID", placeholder: "9000", vmPlaceholder: "9000" },
  firecracker: { label: "Root disk image", placeholder: "/var/lib/turnout/rootfs.ext4", vmPlaceholder: "/var/lib/turnout/rootfs.ext4" },
  docker: { label: "Image", placeholder: "debian:12", vmPlaceholder: "debian:12" },
};
