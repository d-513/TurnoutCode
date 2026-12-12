// Join-token generator and child-VM provisioning modals. OWNER: W5.
import { useState, type FormEvent } from "react";
import type { JoinTokenResponse, Node, ProviderKind } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent } from "../../store/app";
import { Button, CopyButton, ErrorLine, Field, Input, Modal, Select } from "../../components/ui";

export function joinCommand(t: JoinTokenResponse, name: string): string {
  const q = (s: string) => (/^[\w.@/:+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);
  return `turnoutd --hub ${t.hub_endpoint_id} --join-token ${t.token}${name ? ` --name ${q(name)}` : ""}`;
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
    return (
      <Modal title="Join token created" onClose={onClose} wide footer={<Button onClick={onClose}>Done</Button>}>
        <p className="mb-3 text-xs text-muted">
          Run this on the machine you want to add. The token is single-use and expires{" "}
          {new Date(result.expires_at).toLocaleString()}. It is not shown again.
        </p>
        <div className="mb-3 rounded-md border border-line bg-bg">
          <div className="flex items-center justify-between border-b border-line px-2.5 py-1 text-[11px] text-muted">
            shell
            <CopyButton text={cmd} />
          </div>
          <pre className="overflow-x-auto px-2.5 py-2 font-mono text-xs break-all whitespace-pre-wrap" data-testid="join-command">
            {cmd}
          </pre>
        </div>
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
          <dt className="text-muted">Node ID</dt>
          <dd className="truncate font-mono">{result.node_id}</dd>
          <dt className="text-muted">Hub endpoint</dt>
          <dd className="truncate font-mono">{result.hub_endpoint_id}</dd>
          <dt className="text-muted">Tier</dt>
          <dd>{parent ? "sandboxed (child of " + (nodes.find((n) => n.id === parent)?.name ?? parent) + ")" : "host"}</dd>
        </dl>
      </Modal>
    );
  }

  return (
    <Modal
      title="Add a node"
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
      <form id="join-token" onSubmit={submit}>
        <ErrorLine error={error} />
        <Field label="Node name">
          {(id) => <Input id={id} placeholder="workstation" value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
        <Field label="Parent host" hint="Set for VMs/containers you start yourself under a host. Children join as sandboxed.">
          {(id) => (
            <Select id={id} value={parent} onChange={(e) => setParent(e.target.value)}>
              <option value="">None — root host</option>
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

  const templateHint: Record<ProviderKind, string> = {
    incus: "Incus image alias, e.g. images:debian/12",
    proxmox: "Template VMID for a linked clone, e.g. 9000",
    firecracker: "Path to a rootfs image on the host",
  };

  return (
    <Modal
      title={`Provision on ${host.name}`}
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
      <form id="provision" onSubmit={submit}>
        <ErrorLine error={error} />
        <Field label="Provider">
          {(id) => (
            <Select id={id} value={provider} onChange={(e) => setProvider(e.target.value as ProviderKind)}>
              {providers.map((p) => (
                <option key={p.kind} value={p.kind}>
                  {p.kind}
                  {p.detail ? ` — ${p.detail}` : ""}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Name">
          {(id) => <Input id={id} placeholder="sandbox-1" value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
        <Field label="Template" hint={templateHint[provider]}>
          {(id) => <Input id={id} className="font-mono" value={template} onChange={(e) => setTemplate(e.target.value)} />}
        </Field>
      </form>
    </Modal>
  );
}
