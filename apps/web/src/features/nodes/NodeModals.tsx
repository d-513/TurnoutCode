// Add-node (join token) and Provision-VM modals. OWNER: W5 (Team C).
import { useState, type FormEvent, type ReactNode } from "react";
import type { JoinTokenResponse, Node, ProviderKind } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent } from "../../store/app";
import { Button, CopyButton, cx, ErrorLine, Field, Input, Modal, Select } from "../../components/ui";
import { IconClock, IconServer, IconTerminal } from "../../components/icons";

export function joinCommand(t: JoinTokenResponse, name: string): string {
  const q = (s: string) => (/^[\w.@/:+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);
  return `turnoutd --hub ${t.hub_endpoint_id} --join-token ${t.token}${name ? ` --name ${q(name)}` : ""}`;
}

export const PROVIDER_LABEL: Record<ProviderKind, string> = {
  incus: "Incus",
  proxmox: "Proxmox",
  firecracker: "Firecracker",
};

/** Terminal-style block with a copy button. */
function CommandBlock({ command, testId }: { command: string; testId?: string }) {
  return (
    <div className="overflow-hidden rounded-lg bg-bg ring-1 ring-inset ring-line-strong">
      <div className="flex h-8 items-center justify-between border-b border-line pr-1 pl-3 text-2xs text-faint">
        <span className="inline-flex items-center gap-1.5">
          <IconTerminal size={12} />
          Shell
        </span>
        <CopyButton text={command} label="Copy command" />
      </div>
      <pre className="overflow-x-auto px-3 py-2.5 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap text-fg" data-testid={testId}>
        <span aria-hidden className="text-ghost select-none">$ </span>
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

export function JoinTokenModal({ nodes, onClose, defaultParent }: { nodes: Node[]; onClose: () => void; defaultParent?: string }) {
  const [name, setName] = useState("");
  const [parent, setParent] = useState(defaultParent ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<JoinTokenResponse | null>(null);
  const hosts = nodes.filter((n) => n.isolation_tier === "host");

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setResult(await api.createJoinToken({ name: name.trim(), parent_node_id: parent || null }));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  if (result) {
    const cmd = joinCommand(result, name.trim());
    const parentName = parent ? (nodes.find((n) => n.id === parent)?.name ?? parent) : null;
    return (
      <Modal
        title={`Connect ${name.trim() || "node"}`}
        description="Run this on the node. It dials out to the Hub; no inbound ports needed."
        onClose={onClose}
        size="lg"
        footer={
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        }
      >
        <CommandBlock command={cmd} testId="join-command" />
        <p className="mt-2.5 flex items-center gap-1.5 text-2xs text-warn">
          <IconClock size={12} className="shrink-0" />
          Single-use token, expires {new Date(result.expires_at).toLocaleString()}. It won't be shown again.
        </p>
        <dl className="mt-4 grid grid-cols-[7rem_1fr] gap-x-3 gap-y-1.5 border-t border-line pt-3.5 text-xs">
          <Detail label="Node ID" mono>
            {result.node_id}
          </Detail>
          <Detail label="Hub endpoint" mono>
            {result.hub_endpoint_id}
          </Detail>
          <Detail label="Isolation">{parentName ? `Sandboxed · child of ${parentName}` : "Host"}</Detail>
        </dl>
      </Modal>
    );
  }

  return (
    <Modal
      title="Add node"
      description="Generate a one-time join token for a node: a laptop, server or hypervisor running turnoutd."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="join-token" busy={busy} disabled={!name.trim()}>
            Generate token
          </Button>
        </>
      }
    >
      <form id="join-token" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        <Field label="Node name">
          {(id) => (
            <Input id={id} placeholder="workstation" autoComplete="off" spellCheck={false} value={name} onChange={(e) => setName(e.target.value)} />
          )}
        </Field>
        <Field label="Parent host" hint="Only for VMs or containers you started yourself under a host. They join as sandboxed." className="mb-0">
          {(id) => (
            <Select id={id} value={parent} onChange={(e) => setParent(e.target.value)}>
              <option value="">None — this is a host</option>
              {hosts.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.name}
                </option>
              ))}
            </Select>
          )}
        </Field>
      </form>
    </Modal>
  );
}

const TEMPLATE_HINT: Record<ProviderKind, string> = {
  incus: "Incus image alias, e.g. images:debian/12",
  proxmox: "Template VMID for a linked clone, e.g. 9000",
  firecracker: "Path to a rootfs image on the host",
};
const TEMPLATE_PLACEHOLDER: Record<ProviderKind, string> = {
  incus: "images:debian/12",
  proxmox: "9000",
  firecracker: "/var/lib/turnout/rootfs.ext4",
};

export function ProvisionModal({ host, onClose }: { host: Node; onClose: () => void }) {
  const providers = host.capabilities.providers;
  const [provider, setProvider] = useState<ProviderKind>(providers[0]?.kind ?? "incus");
  const [name, setName] = useState("");
  const [template, setTemplate] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const child = await api.provisionNode(host.id, { provider, name: name.trim(), template: template.trim() || null });
      handleServerEvent({ type: "node_upserted", node: child });
      onClose();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title="Provision VM"
      description={
        <span className="inline-flex items-center gap-1">
          Sandboxed node on <IconServer size={12} className="text-faint" />
          <span className="font-medium text-fg">{host.name}</span>
        </span>
      }
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="provision" busy={busy} disabled={!name.trim()}>
            Provision
          </Button>
        </>
      }
    >
      <form id="provision" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        <fieldset className="mb-3.5">
          <legend className="mb-1.5 text-xs font-medium text-muted">Provider</legend>
          <div className="grid gap-1.5">
            {providers.map((p) => {
              const on = p.kind === provider;
              return (
                <label
                  key={p.kind}
                  className={cx(
                    "flex cursor-pointer items-center gap-2.5 rounded-md px-2.5 py-2 ring-1 ring-inset transition-colors",
                    on ? "bg-white/[0.05] ring-line-strong" : "ring-line hover:bg-white/[0.025]",
                  )}
                >
                  <input
                    type="radio"
                    name="provider"
                    value={p.kind}
                    checked={on}
                    onChange={() => setProvider(p.kind)}
                    className="size-3.5 accent-[var(--color-accent)]"
                  />
                  <span className="text-sm text-fg">{PROVIDER_LABEL[p.kind]}</span>
                  {p.detail ? <span className="ml-auto min-w-0 truncate font-mono text-2xs text-faint">{p.detail}</span> : null}
                </label>
              );
            })}
          </div>
        </fieldset>
        <Field label="Name">
          {(id) => <Input id={id} placeholder="sandbox-1" autoComplete="off" spellCheck={false} value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
        <Field label="Template" hint={TEMPLATE_HINT[provider]} className="mb-0">
          {(id) => (
            <Input
              id={id}
              className="font-mono text-xs"
              placeholder={TEMPLATE_PLACEHOLDER[provider]}
              autoComplete="off"
              spellCheck={false}
              value={template}
              onChange={(e) => setTemplate(e.target.value)}
            />
          )}
        </Field>
      </form>
    </Modal>
  );
}
