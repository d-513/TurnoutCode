// Add-node (join token) and New-sandbox modals.
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import type { JoinTokenResponse, Node, ProviderDiagnostic, ProviderKind } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, notify } from "../../store/app";
import { Button, CopyButton, cx, ErrorLine, Modal, Spinner } from "../../components/ui";
import { CheckboxCard, Field, RadioCards, TextField } from "../../components/form";
import { IconClock, IconTerminal } from "../../components/icons";

/** What a node is for. At least one is on. */
export type NodeRolesChoice = { chats: boolean; sandboxes: boolean };

export function joinCommand(t: JoinTokenResponse, name: string, roles: NodeRolesChoice): string {
  const q = (s: string) => (/^[\w.@/:+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);
  return [
    `turnoutd --hub ${t.hub_endpoint_id} --join-token ${t.token}`,
    name ? `--name ${q(name)}` : "",
    roles.chats ? "" : "--no-runner",
    roles.sandboxes ? "" : "--no-provider",
  ]
    .filter(Boolean)
    .join(" ");
}

export const PROVIDER_LABEL: Record<ProviderKind, string> = {
  incus: "Incus",
  proxmox: "Proxmox",
  firecracker: "Firecracker",
};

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
          <Detail label="Role">{[roles.chats && "Runs chats", roles.sandboxes && "Launches sandboxes"].filter(Boolean).join(", ")}</Detail>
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
          <Button variant="primary" type="submit" form="join-token" busy={busy} disabled={!name.trim() || !(roles.chats || roles.sandboxes)}>
            Get command
          </Button>
        </>
      }
    >
      <form id="join-token" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        <Field label="What is it for?" group hint={roles.chats || roles.sandboxes ? undefined : <span className="text-warn">Pick at least one.</span>}>
          <div className="grid gap-2">
            <CheckboxCard
              title="Run chats on it"
              description="Agents work directly on the computer, next to its files. They have to be installed there."
              checked={roles.chats}
              onValue={(chats) => setRoles((r) => ({ ...r, chats }))}
            />
            <CheckboxCard
              title="Launch sandboxes on it"
              description="Agents work in containers or VMs you create from here. Needs Incus, Proxmox or Firecracker."
              checked={roles.sandboxes}
              onValue={(sandboxes) => setRoles((r) => ({ ...r, sandboxes }))}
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

/** One thing a sandbox can be, and whether this provider can make it. */
type SandboxKind = {
  id: string;
  provider: ProviderKind;
  title: string;
  about: string;
  available: boolean;
  why: string;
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
  // Older nodes report nothing at all when the provider role is switched off.
  const status = (d: ProviderDiagnostic | undefined) => ({
    available: !!d?.available,
    why: d ? d.detail : "Launching sandboxes is turned off on this node",
    hint: d ? d.hint : "Turn it on under Settings, This computer, or start turnoutd without --no-provider.",
  });
  const image = { templateLabel: "Image", templatePlaceholder: "images:debian/13" };
  return [
    {
      id: "container",
      provider: "incus",
      title: "Container",
      about: "Comes with git and Claude Code. Starts in seconds, uses little memory, shares the provider's kernel.",
      ...status(incus),
      ...image,
      template: plain,
    },
    {
      id: "vm",
      provider: "incus",
      title: "VM",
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
      about: "A minimal VM from your own kernel and disk image.",
      ...status(fc),
      templateLabel: "Root disk image",
      templatePlaceholder: "/var/lib/turnout/rootfs.ext4",
      template: plain,
    },
    {
      id: "proxmox",
      provider: "proxmox",
      title: "Proxmox VM",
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

  // Kinds that fail for the same reason share one line.
  const reasons: { why: string; hint?: string | null; titles: string[] }[] = [];
  for (const k of unusable) {
    const same = reasons.find((r) => r.why === k.why);
    if (same) same.titles.push(k.title);
    else reasons.push({ why: k.why, hint: k.hint, titles: [k.title] });
  }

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
      title={kinds && !usable.length ? `Sandboxes on ${host.name}` : "New sandbox"}
      description={kinds && !usable.length ? undefined : `A fresh runner on ${host.name}. Agents in it can't reach your files.`}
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
              <Field label="Kind" group>
                <RadioCards
                  label="Kind"
                  value={picked}
                  onChange={setPicked}
                  options={usable.map((k) => ({ value: k.id, title: k.title, description: k.about }))}
                />
              </Field>
              <Field label="Name">
                <TextField autoFocus placeholder="sandbox-1" autoComplete="off" spellCheck={false} value={name} onValue={setName} />
              </Field>
              {kind ? (
                <Field label={kind.templateLabel} optional className={unusable.length ? "mb-4!" : undefined}>
                  <TextField mono placeholder={kind.templatePlaceholder} value={template} onValue={setTemplate} />
                </Field>
              ) : null}
            </>
          ) : null}
          {unusable.length ? (
            <section aria-label="Not available" className={usable.length ? "border-t border-line pt-3" : undefined}>
              <h3 className="mb-2 text-xs font-medium text-muted">
                {usable.length ? `Not available on ${host.name}` : reasons.length > 1 ? `${host.name} can't launch sandboxes yet. Any one of these fixes it:` : null}
              </h3>
              <ul className="flex flex-col gap-2.5">
                {reasons.map(({ why, hint, titles }) => (
                  <li key={why} className="text-xs leading-relaxed">
                    <span className="text-fg">{reasons.length > 1 || usable.length ? titles.join(", ") : why}</span>
                    <span className="block text-muted">
                      {reasons.length > 1 || usable.length ? `${why}. ` : null}
                      {hint}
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
