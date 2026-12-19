// Add, change or delete an Incus / Proxmox backend. The Hub drives it, directly or through a
// computer that only forwards bytes. Secrets are write-only: a set one shows as "Set".
import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import type { BackendTestResult, Node, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { notify } from "../../store/app";
import { Button, ErrorLine, Modal } from "../../components/ui";
import { Checkbox, Field, RadioCards, SecretInput, Select, TextArea, TextField } from "../../components/form";
import { routeNodes } from "./nodeTree";
import {
  BACKEND_LABEL,
  INCUS_SOCKET,
  SECRET,
  createBody,
  draftErrors,
  draftOf,
  emptyDraft,
  forwardsIncusSocket,
  incusOverHttps,
  secretNames,
  updateBody,
  type ApiKind,
  type BackendDraft,
} from "./backendForm";

const SECRET_INFO: Record<string, { label: string; hint: string; pem: boolean }> = {
  [SECRET.incusCert]: {
    label: "Client certificate",
    hint: "PEM. Trust it on the Incus server with incus config trust add-certificate.",
    pem: true,
  },
  [SECRET.incusKey]: { label: "Client key", hint: "PEM private key of that certificate.", pem: true },
  [SECRET.proxmoxToken]: { label: "Token secret", hint: "Shown once when the API token is made in Proxmox.", pem: false },
};

/** `backend` = change it; without one a new backend is added. */
export function BackendDialog({ backend, nodes, onClose, onSaved }: { backend?: SandboxBackend; nodes: Node[]; onClose: () => void; onSaved: (b: SandboxBackend | null) => void }) {
  const [saved, setSaved] = useState<SandboxBackend | undefined>(backend);
  const [draft, setDraft] = useState<BackendDraft>(() => (backend ? draftOf(backend) : emptyDraft()));
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState<"save" | "test" | "delete" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [test, setTest] = useState<BackendTestResult | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [more, setMore] = useState(false);

  const set = saved?.secrets_set ?? [];
  const errors = draftErrors(draft, set);
  const ok = Object.keys(errors).length === 0;
  const err = (k: string) => (shown ? errors[k] : undefined);
  const update = (f: (d: BackendDraft) => BackendDraft) => {
    setDraft(f);
    setTest(null);
  };
  const incus = <K extends keyof BackendDraft["incus"]>(k: K) => (v: BackendDraft["incus"][K]) => update((d) => ({ ...d, incus: { ...d.incus, [k]: v } }));
  const pve = <K extends keyof BackendDraft["proxmox"]>(k: K) => (v: BackendDraft["proxmox"][K]) => update((d) => ({ ...d, proxmox: { ...d.proxmox, [k]: v } }));

  // Online computers, never sandboxes; the one in use stays listed even while it is away.
  const routes = useMemo(() => {
    const list = routeNodes(nodes);
    const current = nodes.find((n) => n.id === draft.routeNode);
    return current && !list.includes(current) ? [current, ...list] : list;
  }, [nodes, draft.routeNode]);
  const via = nodes.find((n) => n.id === draft.routeNode);

  /** Saves; returns the backend as the Hub has it now. */
  async function save(): Promise<SandboxBackend | null> {
    setShown(true);
    if (!ok) return null;
    setError(null);
    try {
      const b = saved ? await api.updateSandboxBackend(saved.id, updateBody(draft, saved)) : await api.createSandboxBackend(createBody(draft));
      setSaved(b);
      setDraft((d) => ({ ...d, secrets: {}, remove: [] }));
      onSaved(b);
      return b;
    } catch (e) {
      setError(errorMessage(e));
      return null;
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy("save");
    const b = await save();
    setBusy(null);
    if (b) {
      notify("info", `${b.name} saved`);
      onClose();
    }
  }

  async function runTest() {
    setBusy("test");
    setTest(null);
    const b = await save();
    if (b) {
      try {
        setTest(await api.testSandboxBackend(b.id));
      } catch (e) {
        setTest({ ok: false, reason: errorMessage(e), capabilities: { containers: false, vms: false } });
      }
    }
    setBusy(null);
  }

  async function remove() {
    if (!saved) return;
    setBusy("delete");
    setError(null);
    try {
      await api.deleteSandboxBackend(saved.id);
      onSaved(null);
      notify("info", `${saved.name} deleted`);
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(null);
      setConfirmDelete(false);
    }
  }

  const deleteBlocked = saved && saved.sandbox_count > 0 ? `It still has ${saved.sandbox_count === 1 ? "a sandbox" : `${saved.sandbox_count} sandboxes`}. Destroy them first.` : null;
  const label = BACKEND_LABEL[draft.kind];

  return (
    <Modal
      title={saved ? `Change ${saved.name}` : "Connect Incus or Proxmox"}
      description={saved ? undefined : "A server the Hub makes sandboxes on through its API, directly or through one of your computers."}
      onClose={onClose}
      size="lg"
      footer={
        confirmDelete && saved ? (
          <>
            <span className="mr-auto text-sm text-fg">Disconnect {saved.name}? Nothing on the server is deleted.</span>
            <Button variant="ghost" onClick={() => setConfirmDelete(false)}>
              Keep it
            </Button>
            <Button variant="danger" busy={busy === "delete"} onClick={() => void remove()}>
              Disconnect
            </Button>
          </>
        ) : (
          <>
            {saved ? (
              <Button variant="ghost" className="mr-auto" disabled={!!deleteBlocked || !!busy} title={deleteBlocked ?? undefined} onClick={() => setConfirmDelete(true)}>
                Disconnect
              </Button>
            ) : null}
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button busy={busy === "test"} disabled={!!busy} onClick={() => void runTest()}>
              {saved ? "Test connection" : "Connect and test"}
            </Button>
            <Button variant="primary" type="submit" form="sandbox-backend" busy={busy === "save"} disabled={!!busy}>
              {saved ? "Save" : "Connect"}
            </Button>
          </>
        )
      }
    >
      <form id="sandbox-backend" noValidate onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        {deleteBlocked ? <p className="mb-4 text-xs text-muted">Can't be deleted now: {deleteBlocked}</p> : null}

        {saved ? null : (
          <Field label="Kind" group>
            <RadioCards<ApiKind>
              label="Kind"
              columns={2}
              value={draft.kind}
              onChange={(kind) => update((d) => ({ ...emptyDraft(kind), name: d.name, route: d.route, routeNode: d.routeNode }))}
              options={[
                { value: "incus", title: "Incus", description: "Containers and VMs. The easiest to set up." },
                { value: "proxmox", title: "Proxmox VE", description: "VMs cloned from a cloud-init template." },
              ]}
            />
          </Field>
        )}

        <Field label="Name" error={err("name")} hint="Shown on the Nodes page and where sandboxes are made.">
          <TextField autoFocus={!saved} placeholder={draft.kind === "incus" ? "lab-incus" : "pve"} autoComplete="off" value={draft.name} onValue={(name) => update((d) => ({ ...d, name }))} />
        </Field>

        <Field label="How the Hub reaches it" group>
          <RadioCards<BackendDraft["route"]>
            label="How the Hub reaches it"
            value={draft.route}
            onChange={(route) => update((d) => ({ ...d, route }))}
            options={[
              { value: "direct", title: "Directly", description: `The Hub connects to ${label} itself.` },
              {
                value: "via_node",
                title: "Through a computer",
                description: "A connected computer forwards the Hub's connection to one address and nothing else. For servers only it can reach.",
              },
            ]}
          />
        </Field>

        {draft.route === "via_node" ? (
          <>
            <Field label="Computer" error={err("routeNode")} hint={routes.length ? "Only computers that are online; never a sandbox." : undefined}>
              {routes.length ? (
                <Select
                  label="Computer"
                  value={draft.routeNode}
                  placeholder="Choose a computer…"
                  options={routes.map((n) => ({ value: n.id, label: n.name, hint: n.status === "online" ? undefined : `${n.status}: forwards again once it is back`, disabled: n.status !== "online" }))}
                  onChange={(routeNode) => update((d) => ({ ...d, routeNode }))}
                />
              ) : (
                <p className="text-sm text-warn">No computer is online. Start Turnout on the one that can reach {label}.</p>
              )}
            </Field>
            <Field
              label="Forwards to"
              error={err("target")}
              hint={
                draft.kind === "incus"
                  ? `As seen from ${via?.name ?? "that computer"}: the Incus socket (${INCUS_SOCKET}), or host:port of its HTTPS API.`
                  : `As seen from ${via?.name ?? "that computer"}: host:port of the Proxmox API, like 10.0.0.2:8006.`
              }
            >
              <TextField mono placeholder={draft.kind === "incus" ? INCUS_SOCKET : "10.0.0.2:8006"} value={draft.target} onValue={(target) => update((d) => ({ ...d, target }))} />
            </Field>
            {forwardsIncusSocket(draft) ? (
              <p role="note" className="-mt-1 mb-4 rounded-md bg-warn/10 px-2.5 py-2 text-sm text-pretty text-warn">
                This gives the Hub root on {via?.name ?? "that computer"}: whoever can use the Incus socket controls the whole computer. Choose it only for a
                computer you would give the Hub root on anyway. The HTTPS API with a certificate can be limited to one Incus project.
              </p>
            ) : null}
          </>
        ) : null}

        {draft.kind === "incus" ? (
          <IncusFields draft={draft} err={err} set={incus} onLink={(incusLink) => update((d) => ({ ...d, incusLink }))} />
        ) : (
          <>
            <Field label="API address" error={err("url")} hint={draft.route === "via_node" ? "Its name is still used to check the server's certificate." : undefined}>
              <TextField mono placeholder="https://pve.example:8006" value={draft.proxmox.url} onValue={pve("url")} />
            </Field>
            <Field label="API token ID" error={err("token_id")} hint="Datacenter, Permissions, API Tokens. It needs to clone and manage VMs.">
              <TextField mono placeholder="root@pam!turnout" value={draft.proxmox.token_id} onValue={pve("token_id")} />
            </Field>
            <div className="grid gap-x-4 sm:grid-cols-2">
              <Field label="Proxmox node" error={err("node")}>
                <TextField mono placeholder="pve" value={draft.proxmox.node} onValue={pve("node")} />
              </Field>
              <Field label="Template VM ID" error={err("template")} hint="With cloud-init and the QEMU guest agent.">
                <TextField mono inputMode="numeric" placeholder="9000" value={draft.proxmox.template} onValue={pve("template")} />
              </Field>
            </div>
          </>
        )}

        {secretNames(draft).map((name) => (
          <SecretField
            key={name}
            name={name}
            draft={draft}
            isSet={set.includes(name) && !draft.remove.includes(name)}
            error={err(name)}
            onValue={(v) => update((d) => ({ ...d, secrets: { ...d.secrets, [name]: v } }))}
            onRemove={() => update((d) => ({ ...d, remove: [...d.remove, name], secrets: { ...d.secrets, [name]: "" } }))}
          />
        ))}

        {draft.kind === "proxmox" || incusOverHttps(draft) ? (
          <Checkbox
            className="mb-4"
            label="Accept any server certificate"
            description="Only on a private network you trust, for testing."
            checked={draft.kind === "proxmox" ? draft.proxmox.insecure_tls : draft.incus.insecure_tls}
            onValue={draft.kind === "proxmox" ? pve("insecure_tls") : incus("insecure_tls")}
          />
        ) : null}

        <Button size="sm" variant="ghost" className="-ml-2 mb-2" aria-expanded={more} onClick={() => setMore((m) => !m)}>
          {more ? "Fewer settings" : "More settings"}
        </Button>
        {more ? (
          <div className="border-t border-line pt-3">
            {draft.kind === "incus" ? (
              <>
                <div className="grid gap-x-4 sm:grid-cols-2">
                  <Field label="Incus project" optional>
                    <TextField mono placeholder="default" value={draft.incus.project} onValue={incus("project")} />
                  </Field>
                  <Field label="Profile" optional>
                    <TextField mono placeholder="default" value={draft.incus.profile} onValue={incus("profile")} />
                  </Field>
                  <Field label="Container image" optional>
                    <TextField mono placeholder="images:debian/12" value={draft.incus.image} onValue={incus("image")} />
                  </Field>
                  <Field label="VM image" optional>
                    <TextField mono placeholder="images:debian/12/cloud" value={draft.incus.vm_image} onValue={incus("vm_image")} />
                  </Field>
                </div>
              </>
            ) : (
              <Checkbox
                className="mb-4"
                label="Full clones"
                description="Copies the whole disk. Slower, but the template can be changed or deleted later."
                checked={draft.proxmox.full_clone}
                onValue={pve("full_clone")}
              />
            )}
            <Field label="Hub address for sandboxes" optional hint="How sandboxes reach the Hub, if not the Hub's usual address.">
              <TextField
                mono
                placeholder="http://10.0.0.1:7878"
                value={draft.kind === "incus" ? draft.incus.hub_url : draft.proxmox.hub_url}
                onValue={draft.kind === "incus" ? incus("hub_url") : pve("hub_url")}
              />
            </Field>
          </div>
        ) : null}

        {test ? (
          <p role="status" className={test.ok ? "mt-2 text-sm text-fg" : "mt-2 text-sm text-err"}>
            {test.ok ? `Works. ${abilities(test.capabilities)}` : `Doesn't work: ${test.reason ?? "no reason given"}`}
          </p>
        ) : null}
      </form>
    </Modal>
  );
}

export function abilities(c: { containers: boolean; vms: boolean }): string {
  if (c.containers && c.vms) return "Can make containers and VMs.";
  if (c.vms) return "Can make VMs.";
  if (c.containers) return "Can make containers.";
  return "Can't make sandboxes yet.";
}

function IncusFields({
  draft,
  err,
  set,
  onLink,
}: {
  draft: BackendDraft;
  err: (k: string) => string | undefined;
  set: <K extends keyof BackendDraft["incus"]>(k: K) => (v: BackendDraft["incus"][K]) => void;
  onLink: (l: BackendDraft["incusLink"]) => void;
}) {
  const https = incusOverHttps(draft);
  return (
    <>
      {draft.route === "direct" ? (
        <>
          <Field label="Connect with" group>
            <RadioCards<BackendDraft["incusLink"]>
              label="Connect with"
              columns={2}
              value={draft.incusLink}
              onChange={onLink}
              options={[
                { value: "socket", title: "Local socket", description: "Incus runs on the Hub's own computer." },
                { value: "https", title: "HTTPS API", description: "With a client certificate." },
              ]}
            />
          </Field>
          {draft.incusLink === "socket" ? (
            <Field label="Socket" optional error={err("socket")}>
              <TextField mono placeholder={INCUS_SOCKET} value={draft.incus.socket} onValue={set("socket")} />
            </Field>
          ) : (
            <Field label="API address" error={err("url")}>
              <TextField mono placeholder="https://incus.example:8443" value={draft.incus.url} onValue={set("url")} />
            </Field>
          )}
        </>
      ) : null}
      {https ? (
        <Field label="Server certificate" optional hint="PEM, for a server with a self-signed certificate. Not secret.">
          <TextArea mono rows={2} placeholder="-----BEGIN CERTIFICATE-----" value={draft.incus.server_cert} onValue={set("server_cert")} />
        </Field>
      ) : null}
    </>
  );
}

function SecretField({
  name,
  draft,
  isSet,
  error,
  onValue,
  onRemove,
}: {
  name: string;
  draft: BackendDraft;
  isSet: boolean;
  error?: string;
  onValue: (v: string) => void;
  onRemove: () => void;
}) {
  const info = SECRET_INFO[name] ?? { label: name, hint: "", pem: false };
  const value = draft.secrets[name] ?? "";
  const hint: ReactNode = isSet ? `Set. Leave empty to keep it. ${info.hint}` : info.hint;
  const action = isSet ? (
    <Button size="sm" variant="ghost" onClick={onRemove}>
      Remove
    </Button>
  ) : undefined;
  return (
    <Field label={info.label} hint={hint} error={error} action={action}>
      {info.pem ? (
        <TextArea mono rows={2} autoComplete="off" placeholder={isSet ? "Set (paste a new one to replace it)" : "-----BEGIN …-----"} value={value} onValue={onValue} />
      ) : (
        <SecretInput what={info.label.toLowerCase()} placeholder={isSet ? "Set" : undefined} value={value} onValue={onValue} />
      )}
    </Field>
  );
}
