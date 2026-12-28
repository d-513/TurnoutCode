// Add or configure a sandbox backend:
//  * Connected: Incus (VMs & containers) or Docker / Podman Engine API
//  * Built-in: override Hub URL, image, runtime, CPU/RAM/network for a computer's local Docker/Podman or Tart
import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import type { BackendTestResult, Node, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { notify } from "../../store/app";
import { Button, ErrorLine, Modal } from "../../components/ui";
import { Checkbox, Field, RadioCards, SecretInput, Select, TextArea, TextField } from "../../components/form";
import { routeNodes } from "./nodeTree";
import {
  BACKEND_LABEL,
  DEFAULT_INCUS_CONTAINER_IMAGE,
  DEFAULT_INCUS_VM_IMAGE,
  DEFAULT_OCI_IMAGE,
  DEFAULT_TART_IMAGE,
  DOCKER_SOCKET,
  INCUS_SOCKET,
  SECRET,
  createBody,
  draftErrors,
  draftOf,
  emptyDraft,
  forwardsHostSocket,
  incusOverHttps,
  ociOverHttps,
  secretNames,
  updateBody,
  type ApiKind,
  type BackendDraft,
  type SecureBootChoice,
} from "./backendForm";

const SECRET_INFO: Record<string, { label: string; hint: string; pem: boolean }> = {
  [SECRET.clientCert]: {
    label: "Client certificate",
    hint: "PEM. For Incus, trust it with `incus config trust add-certificate`.",
    pem: true,
  },
  [SECRET.clientKey]: { label: "Client key", hint: "PEM private key of that certificate.", pem: true },
};

/** `backend` = configure it (connected or built-in); without one a new connected backend is added. */
export function BackendDialog({
  backend,
  nodes,
  onClose,
  onSaved,
}: {
  backend?: SandboxBackend;
  nodes: Node[];
  onClose: () => void;
  onSaved: (b: SandboxBackend | null) => void;
}) {
  const [saved, setSaved] = useState<SandboxBackend | undefined>(backend);
  const [draft, setDraft] = useState<BackendDraft>(() => (backend ? draftOf(backend) : emptyDraft()));
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState<"save" | "test" | "delete" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [test, setTest] = useState<BackendTestResult | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [more, setMore] = useState(false);

  const builtIn = draft.family === "built_in";
  const set = saved?.secrets_set ?? [];
  const errors = draftErrors(draft, set);
  const ok = Object.keys(errors).length === 0;
  const err = (k: string) => (shown ? errors[k] : undefined);
  const update = (f: (d: BackendDraft) => BackendDraft) => {
    setDraft(f);
    setTest(null);
  };
  const incus = <K extends keyof BackendDraft["incus"]>(k: K) => (v: BackendDraft["incus"][K]) =>
    update((d) => ({ ...d, incus: { ...d.incus, [k]: v } }));
  const oci = <K extends keyof BackendDraft["oci"]>(k: K) => (v: BackendDraft["oci"][K]) =>
    update((d) => ({ ...d, oci: { ...d.oci, [k]: v } }));
  const tart = <K extends keyof BackendDraft["tart"]>(k: K) => (v: BackendDraft["tart"][K]) =>
    update((d) => ({ ...d, tart: { ...d.tart, [k]: v } }));

  const routes = useMemo(() => {
    const list = routeNodes(nodes);
    const current = nodes.find((n) => n.id === draft.routeNode);
    return current && !list.includes(current) ? [current, ...list] : list;
  }, [nodes, draft.routeNode]);
  const via = nodes.find((n) => n.id === draft.routeNode);

  async function save(): Promise<SandboxBackend | null> {
    setShown(true);
    if (!ok) return null;
    setError(null);
    try {
      const b = saved
        ? await api.updateSandboxBackend(saved.id, updateBody(draft, saved))
        : await api.createSandboxBackend(createBody(draft));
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
    if (!saved || builtIn) return;
    setBusy("delete");
    setError(null);
    try {
      await api.deleteSandboxBackend(saved.id);
      onSaved(null);
      notify("info", `${saved.name} disconnected`);
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(null);
      setConfirmDelete(false);
    }
  }

  const deleteBlocked =
    saved && !builtIn && saved.sandbox_count > 0
      ? `It still has ${saved.sandbox_count === 1 ? "a sandbox" : `${saved.sandbox_count} sandboxes`}. Destroy them first.`
      : null;
  const label = BACKEND_LABEL[draft.kind];
  const hubUrl = draft.kind === "incus" ? draft.incus.hub_url : draft.kind === "oci" ? draft.oci.hub_url : draft.tart.hub_url;
  const setHubUrl = (v: string) => (draft.kind === "incus" ? incus("hub_url")(v) : draft.kind === "oci" ? oci("hub_url")(v) : tart("hub_url")(v));
  const showMore = more || (shown && Boolean(errors.cpus || errors.extra_config));

  return (
    <Modal
      title={saved ? `Configure ${saved.name}` : "Connect sandbox provider"}
      description={
        builtIn
          ? "Override the Hub URL, base image, or resource limits for sandboxes created on this computer."
          : saved
            ? undefined
            : "Connect Incus (VMs & containers) or a Docker / Podman daemon API, directly or through a computer."
      }
      onClose={onClose}
      size="lg"
      footer={
        confirmDelete && saved && !builtIn ? (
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
            {saved && !builtIn ? (
              <Button variant="ghost" className="mr-auto" disabled={!!deleteBlocked || !!busy} title={deleteBlocked ?? undefined} onClick={() => setConfirmDelete(true)}>
                Disconnect
              </Button>
            ) : null}
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            {!builtIn ? (
              <Button busy={busy === "test"} disabled={!!busy} onClick={() => void runTest()}>
                {saved ? "Test connection" : "Connect and test"}
              </Button>
            ) : null}
            <Button variant="primary" type="submit" form="sandbox-backend" busy={busy === "save"} disabled={!!busy}>
              {saved ? "Save" : "Connect"}
            </Button>
          </>
        )
      }
    >
      <form id="sandbox-backend" noValidate onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        {deleteBlocked ? <p className="mb-4 text-xs text-muted">Can't disconnect now: {deleteBlocked}</p> : null}

        {!saved && !builtIn ? (
          <Field label="Provider" group>
            <RadioCards<ApiKind>
              label="Provider"
              columns={2}
              value={draft.kind === "oci" ? "oci" : "incus"}
              onChange={(kind) => update((d) => ({ ...emptyDraft(kind, "connected"), name: d.name, route: d.route, routeNode: d.routeNode }))}
              options={[
                { value: "incus", title: "Incus", description: "VMs (default) and containers from Incus or OCI images." },
                { value: "oci", title: "Docker / Podman", description: "OCI containers and KVM microVMs (with krun / kata)." },
              ]}
            />
          </Field>
        ) : null}

        {!builtIn ? (
          <>
            <Field label="Name" error={err("name")} hint="Shown on the Nodes page and in every project's sandbox selector.">
              <TextField
                autoFocus={!saved}
                placeholder={draft.kind === "incus" ? "local-incus" : "docker-host"}
                autoComplete="off"
                value={draft.name}
                onValue={(name) => update((d) => ({ ...d, name }))}
              />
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
                    description: "A connected computer forwards the Hub's connection to one address and nothing else.",
                  },
                ]}
              />
            </Field>

            {draft.route === "via_node" ? (
              <>
                <Field label="Computer" error={err("routeNode")} hint={routes.length ? "Only online computers; never a sandbox." : undefined}>
                  {routes.length ? (
                    <Select
                      label="Computer"
                      value={draft.routeNode}
                      placeholder="Choose a computer…"
                      options={routes.map((n) => ({
                        value: n.id,
                        label: n.name,
                        hint: n.status === "online" ? undefined : `${n.status}: forwards again once it is back`,
                        disabled: n.status !== "online",
                      }))}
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
                      ? `As seen from ${via?.name ?? "that computer"}: the Incus socket (${INCUS_SOCKET} or unix.socket.user), or host:port of its HTTPS API.`
                      : `As seen from ${via?.name ?? "that computer"}: Podman/Docker socket (${DOCKER_SOCKET}), or host:port (like 10.0.0.2:2375).`
                  }
                >
                  <TextField
                    mono
                    placeholder={draft.kind === "incus" ? INCUS_SOCKET : DOCKER_SOCKET}
                    value={draft.target}
                    onValue={(target) => update((d) => ({ ...d, target }))}
                  />
                </Field>
                {forwardsHostSocket(draft) ? (
                  <p role="note" className="-mt-1 mb-4 rounded-md bg-warn/10 px-2.5 py-2 text-sm text-pretty text-warn">
                    Forwarding a root daemon socket gives the Hub broad control on {via?.name ?? "that computer"}. Prefer a user-restricted socket (like Incus{" "}
                    <span className="font-mono text-xs">unix.socket.user</span> or rootless Podman) or a scoped HTTPS API.
                  </p>
                ) : null}
              </>
            ) : (
              <DirectConnectionFields draft={draft} err={err} onLink={(link) => update((d) => ({ ...d, link }))} onIncus={incus} onOci={oci} />
            )}
          </>
        ) : null}

        <Field
          label="Hub URL for sandboxes"
          optional
          error={err("hub_url")}
          hint="Address guests use to download turnoutd and connect to this Hub (e.g. http://10.169.184.1:7878). Empty uses Settings → Hub."
        >
          <TextField mono placeholder="http://10.169.184.1:7878" value={hubUrl} onValue={setHubUrl} />
        </Field>

        {draft.kind === "oci" ? (
          <div className="grid gap-x-4 sm:grid-cols-3">
            <Field label="Base image" optional className="sm:col-span-3" hint="Any pullable OCI image. Empty uses Hub default or Fedora 45.">
              <TextField mono placeholder={DEFAULT_OCI_IMAGE} value={draft.oci.image} onValue={oci("image")} />
            </Field>
            <Checkbox
              className="mb-3 sm:col-span-3"
              label="Default to KVM microVMs when available"
              description="Run OCI images inside a lightweight KVM microVM (krun / kata-runtime) when this host supports it."
              checked={draft.oci.default_vm}
              onValue={oci("default_vm")}
            />
            <Field label="OCI runtime" optional className="sm:col-span-3" hint="Leave empty for the default runtime (or auto-detected krun / kata-runtime for microVMs).">
              <TextField mono placeholder="krun or kata-runtime" value={draft.oci.runtime} onValue={oci("runtime")} />
            </Field>
            <Field label="vCPUs" optional error={err("cpus")}>
              <TextField mono inputMode="numeric" placeholder="2" value={draft.oci.cpus} onValue={oci("cpus")} />
            </Field>
            <Field label="Memory (MiB)" optional error={err("mem_mib")}>
              <TextField mono inputMode="numeric" placeholder="4096" value={draft.oci.mem_mib} onValue={oci("mem_mib")} />
            </Field>
            <Field label="Network" optional error={err("network")}>
              <TextField mono placeholder="default" value={draft.oci.network} onValue={oci("network")} />
            </Field>
          </div>
        ) : null}

        {draft.kind === "tart" ? (
          <div className="grid gap-x-4 sm:grid-cols-2">
            <Field
              label="Base VM image"
              optional
              className="sm:col-span-2"
              hint="Local Tart VM name or OCI reference. Empty uses Hub default or macOS Sequoia base."
            >
              <TextField mono placeholder={DEFAULT_TART_IMAGE} value={draft.tart.image} onValue={tart("image")} />
            </Field>
            <Field label="vCPUs" optional error={err("cpus")}>
              <TextField mono inputMode="numeric" placeholder="4" value={draft.tart.cpus} onValue={tart("cpus")} />
            </Field>
            <Field label="Memory (MiB)" optional error={err("mem_mib")}>
              <TextField mono inputMode="numeric" placeholder="4096" value={draft.tart.mem_mib} onValue={tart("mem_mib")} />
            </Field>
          </div>
        ) : null}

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

        {incusOverHttps(draft) || ociOverHttps(draft) ? (
          <>
            <Field label="Server certificate" optional hint="PEM, for a server with a self-signed certificate. Not secret.">
              <TextArea
                mono
                rows={2}
                placeholder="-----BEGIN CERTIFICATE-----"
                value={draft.kind === "incus" ? draft.incus.server_cert : draft.oci.server_cert}
                onValue={draft.kind === "incus" ? incus("server_cert") : oci("server_cert")}
              />
            </Field>
            <Checkbox
              className="mb-4"
              label="Accept any server certificate"
              description="Only on a private network you trust, for testing."
              checked={draft.kind === "incus" ? draft.incus.insecure_tls : draft.oci.insecure_tls}
              onValue={draft.kind === "incus" ? incus("insecure_tls") : oci("insecure_tls")}
            />
          </>
        ) : null}

        {draft.kind === "incus" ? (
          <>
            <Button size="sm" variant="ghost" className="-ml-2 mb-2" aria-expanded={showMore} onClick={() => setMore((m) => !m)}>
              {showMore ? "Fewer Incus settings" : "Image, project, sizing & cloud-init"}
            </Button>
            {showMore ? (
              <div className="border-t border-line pt-3">
                <Checkbox
                  className="mb-3"
                  label="Default to VMs"
                  description="One isolated VM per project by default. Turn off to default to containers."
                  checked={draft.incus.default_vm}
                  onValue={incus("default_vm")}
                />
                <div className="grid gap-x-4 sm:grid-cols-2">
                  <Field label="VM image" optional hint="Incus image ref, alias, or copy:. Empty uses Hub default.">
                    <TextField mono placeholder={DEFAULT_INCUS_VM_IMAGE} value={draft.incus.vm_image} onValue={incus("vm_image")} />
                  </Field>
                  <Field label="Container image" optional hint="Incus ref, oci:<ref>, or alias. Empty uses Hub default.">
                    <TextField mono placeholder={DEFAULT_INCUS_CONTAINER_IMAGE} value={draft.incus.image} onValue={incus("image")} />
                  </Field>
                  <Field label="Incus project" optional>
                    <TextField mono placeholder="default (or user-1000)" value={draft.incus.project} onValue={incus("project")} />
                  </Field>
                  <Field label="Profile" optional>
                    <TextField mono placeholder="default" value={draft.incus.profile} onValue={incus("profile")} />
                  </Field>
                  <Field label="Storage pool" optional hint="Root disk pool override. Empty uses the profile default.">
                    <TextField mono placeholder="default (or zfs-fast)" value={draft.incus.storage_pool} onValue={incus("storage_pool")} />
                  </Field>
                  <Field label="Secure Boot" optional hint="VM security.secureboot setting.">
                    <Select<SecureBootChoice>
                      label="Secure Boot"
                      value={draft.incus.secure_boot}
                      onChange={incus("secure_boot")}
                      options={[
                        { value: "inherit", label: "Inherit" },
                        { value: "enabled", label: "Enabled" },
                        { value: "disabled", label: "Disabled" },
                      ]}
                    />
                  </Field>
                </div>
                <div className="grid gap-x-4 sm:grid-cols-3">
                  <Field label="VM vCPUs" optional error={err("cpus")}>
                    <TextField mono inputMode="numeric" placeholder="4" value={draft.incus.cpus} onValue={incus("cpus")} />
                  </Field>
                  <Field label="VM memory" optional>
                    <TextField mono placeholder="4GiB" value={draft.incus.memory} onValue={incus("memory")} />
                  </Field>
                  <Field label="VM root disk" optional>
                    <TextField mono placeholder="30GiB" value={draft.incus.disk_size} onValue={incus("disk_size")} />
                  </Field>
                </div>
                <Field
                  label="Cloud-init user-data"
                  optional
                  hint="Merged/overridable per-repo in .turnout.toml. Never needed for turnoutd itself."
                >
                  <TextArea
                    mono
                    rows={3}
                    placeholder={"#cloud-config\npackages:\n  - ripgrep"}
                    value={draft.incus.cloud_init}
                    onValue={incus("cloud_init")}
                  />
                </Field>
                <Field
                  label="Extra Incus config"
                  optional
                  error={err("extra_config")}
                  hint="One key=value per line (e.g. security.nesting=true). user.turnout.* keys are reserved."
                >
                  <TextArea
                    mono
                    rows={2}
                    placeholder={"security.nesting=true\nlimits.cpu.allowance=80%"}
                    value={draft.incus.extra_config}
                    onValue={incus("extra_config")}
                  />
                </Field>
              </div>
            ) : null}
          </>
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
  if (c.containers && c.vms) return "VMs & containers";
  if (c.vms) return "VMs";
  if (c.containers) return "Containers";
  return "Unavailable";
}

function DirectConnectionFields({
  draft,
  err,
  onLink,
  onIncus,
  onOci,
}: {
  draft: BackendDraft;
  err: (k: string) => string | undefined;
  onLink: (l: BackendDraft["link"]) => void;
  onIncus: <K extends keyof BackendDraft["incus"]>(k: K) => (v: BackendDraft["incus"][K]) => void;
  onOci: <K extends keyof BackendDraft["oci"]>(k: K) => (v: BackendDraft["oci"][K]) => void;
}) {
  const isIncus = draft.kind === "incus";
  return (
    <>
      <Field label="Connect with" group>
        <RadioCards<BackendDraft["link"]>
          label="Connect with"
          columns={2}
          value={draft.link}
          onChange={onLink}
          options={[
            { value: "socket", title: "Local socket", description: `${isIncus ? "Incus" : "Podman / Docker"} runs on the Hub's computer.` },
            { value: "url", title: isIncus ? "HTTPS API" : "HTTP(S) API", description: isIncus ? "With a client certificate." : "Remote Docker / Podman TCP endpoint." },
          ]}
        />
      </Field>
      {draft.link === "socket" ? (
        <Field label="Socket" optional error={err("socket")} hint={isIncus ? "Leave empty to auto-detect local Incus (including user-1000)." : "Leave empty to auto-detect rootless Podman or Docker."}>
          <TextField
            mono
            placeholder={isIncus ? INCUS_SOCKET : DOCKER_SOCKET}
            value={isIncus ? draft.incus.socket : draft.oci.socket}
            onValue={isIncus ? onIncus("socket") : onOci("socket")}
          />
        </Field>
      ) : (
        <Field label="API address" error={err("url")}>
          <TextField
            mono
            placeholder={isIncus ? "https://incus.example:8443" : "http://10.0.0.2:2375"}
            value={isIncus ? draft.incus.url : draft.oci.url}
            onValue={isIncus ? onIncus("url") : onOci("url")}
          />
        </Field>
      )}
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
