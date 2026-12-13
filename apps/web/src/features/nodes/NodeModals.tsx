// Add-node (join token) and New-sandbox modals. OWNER: W5 (Team C).
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import type { JoinTokenResponse, Node, ProviderDiagnostic, ProviderKind } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, notify } from "../../store/app";
import { Button, CopyButton, cx, ErrorLine, Field, Input, Modal, Spinner } from "../../components/ui";
import { Picker } from "../../components/Popover";
import { IconClock, IconTerminal } from "../../components/icons";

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
      description="Connect another computer. You get a one-time command to run on it."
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
            <Picker
              id={id}
              variant="field"
              label="Parent host"
              className="w-full"
              value={parent}
              onChange={setParent}
              options={[{ value: "", label: "None, this is a host" }, ...hosts.map((n) => ({ value: n.id as string, label: n.name }))]}
            />
          )}
        </Field>
      </form>
    </Modal>
  );
}

/** One thing a sandbox can be, and whether this host can make it. */
type SandboxKind = {
  id: string;
  provider: ProviderKind;
  title: string;
  about: string;
  available: boolean;
  why?: string;
  hint?: string | null;
  templateLabel: string;
  templatePlaceholder: string;
  /** What to send as `template` for what the user typed. */
  template: (typed: string) => string | null;
};

const plain = (t: string) => t || null;

function sandboxKinds(found: ProviderDiagnostic[]): SandboxKind[] {
  const get = (k: ProviderKind) => found.find((d) => d.kind === k);
  const incus = get("incus");
  const fc = get("firecracker");
  const pve = get("proxmox");
  const status = (d: ProviderDiagnostic | undefined) => ({ available: !!d?.available, why: d?.detail, hint: d?.hint });
  const image = { templateLabel: "Image", templatePlaceholder: "images:debian/13" };
  return [
    {
      id: "container",
      provider: "incus",
      title: "Container",
      about: "Comes with git and Claude Code. Starts in seconds, uses little memory, shares this computer's kernel.",
      ...status(incus),
      ...image,
      template: plain,
    },
    {
      id: "vm",
      provider: "incus",
      title: "Virtual machine",
      about: "Comes with git and Claude Code. Has its own kernel, so it is isolated more strongly, and needs more memory.",
      ...status(incus),
      ...(incus?.available && !incus.vms ? { available: false, why: "Incus has no QEMU driver here", hint: "Install QEMU and restart Incus." } : {}),
      ...image,
      template: (t) => `vm:${t || image.templatePlaceholder}`,
    },
    {
      id: "firecracker",
      provider: "firecracker",
      title: "Firecracker microVM",
      about: "A minimal virtual machine from your own kernel and disk image.",
      ...status(fc),
      templateLabel: "Root disk image",
      templatePlaceholder: "/var/lib/turnout/rootfs.ext4",
      template: plain,
    },
    {
      id: "proxmox",
      provider: "proxmox",
      title: "Proxmox virtual machine",
      about: "Cloned from a template on your Proxmox server.",
      ...status(pve),
      templateLabel: "Template VM ID",
      templatePlaceholder: "9000",
      template: plain,
    },
  ];
}

export function ProvisionModal({ host, onClose }: { host: Node; onClose: () => void }) {
  const [kinds, setKinds] = useState<SandboxKind[] | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [template, setTemplate] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.nodeProviders(host.id).then(
      (d) => {
        const k = sandboxKinds(d);
        setKinds(k);
        setPicked(k.find((x) => x.available)?.id ?? null);
      },
      (e) => setError(errorMessage(e)),
    );
  }, [host.id]);

  const kind = kinds?.find((k) => k.id === picked);
  const usable = kinds?.filter((k) => k.available) ?? [];
  const unusable = kinds?.filter((k) => !k.available) ?? [];

  function submit(e: FormEvent) {
    e.preventDefault();
    if (!kind) return;
    const label = name.trim();
    // The node shows up as "Provisioning" right away; the request itself ends when it is ready.
    notify("info", `Creating ${label} on ${host.name}…`);
    api.provisionNode(host.id, { provider: kind.provider, name: label, template: kind.template(template.trim()) }).then(
      (child) => handleServerEvent({ type: "node_upserted", node: child }),
      (err) => notify("error", `Creating ${label} failed: ${errorMessage(err)}`),
    );
    onClose();
  }

  return (
    <Modal
      title="New sandbox"
      description={`A fresh, isolated machine on ${host.name}. Agents in it can't reach your files.`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {kinds && !usable.length ? "Close" : "Cancel"}
          </Button>
          {kinds && !usable.length ? null : (
            <Button variant="primary" type="submit" form="provision" disabled={!name.trim() || !kind}>
              Create sandbox
            </Button>
          )}
        </>
      }
    >
      <ErrorLine error={error} />
      {!kinds ? (
        error ? null : (
          <div className="flex items-center gap-2 py-6 text-sm text-muted">
            <Spinner /> Checking what {host.name} can run…
          </div>
        )
      ) : (
        <form id="provision" onSubmit={submit} className="pt-1">
          {usable.length ? (
            <>
              <fieldset className="mb-4">
                <legend className="sr-only">Kind</legend>
                <div className="grid gap-1.5">
                  {usable.map((k) => {
                    const on = k.id === picked;
                    return (
                      <label
                        key={k.id}
                        className={cx(
                          "flex cursor-pointer items-start gap-2.5 rounded-lg px-3 py-2.5 ring-1 ring-inset transition-colors",
                          on ? "bg-white/[0.05] ring-line-strong" : "ring-line hover:bg-white/[0.025]",
                        )}
                      >
                        <input type="radio" name="kind" value={k.id} checked={on} onChange={() => setPicked(k.id)} className="mt-[3px] size-3.5 accent-[var(--color-accent)]" />
                        <span className="min-w-0">
                          <span className="block text-sm font-medium text-fg">{k.title}</span>
                          <span className="block text-xs leading-relaxed text-muted">{k.about}</span>
                        </span>
                      </label>
                    );
                  })}
                </div>
              </fieldset>
              <Field label="Name">
                {(id) => <Input id={id} placeholder="sandbox-1" autoComplete="off" spellCheck={false} value={name} onChange={(e) => setName(e.target.value)} />}
              </Field>
              {kind ? (
                <Field label={`${kind.templateLabel} (optional)`}>
                  {(id) => (
                    <Input
                      id={id}
                      className="font-mono text-xs"
                      placeholder={kind.templatePlaceholder}
                      autoComplete="off"
                      spellCheck={false}
                      value={template}
                      onChange={(e) => setTemplate(e.target.value)}
                    />
                  )}
                </Field>
              ) : null}
            </>
          ) : (
            <p className="mb-4 text-sm text-muted">{host.name} can't create sandboxes yet. Any of these would do:</p>
          )}
          {unusable.length ? (
            <section aria-label="Not available" className="border-t border-line pt-3">
              {usable.length ? <h3 className="mb-2 text-xs font-medium text-muted">Not available on {host.name}</h3> : null}
              <ul className="flex flex-col gap-2.5">
                {unusable.map((k) => (
                  <li key={k.id} className="text-xs leading-relaxed">
                    <span className="text-fg">{k.title}</span>
                    <span className="block text-faint">
                      {k.why ?? "Unknown"}. {k.hint}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
        </form>
      )}
    </Modal>
  );
}
