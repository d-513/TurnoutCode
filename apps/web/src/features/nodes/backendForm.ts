// The add / change sandbox backend form, without React: draft ⇄ backend, checks, request bodies,
// and structured configuration summaries for the Nodes page.
// Secrets are write-only: the Hub only says which are set; an empty field keeps them.
import type {
  BackendRoute,
  CreateSandboxBackendRequest,
  IncusSettings,
  Node,
  OciSettings,
  SandboxBackend,
  SandboxBackendKind,
  TartSettings,
  UpdateSandboxBackendRequest,
} from "../../bindings";
import { builtinLabel } from "./nodeTree";

/** The backends the Hub can drive through an API (`POST /sandbox-backends`). */
export type ApiKind = Extract<SandboxBackendKind, "incus" | "oci">;

export const BACKEND_LABEL: Record<SandboxBackendKind, string> = {
  incus: "Incus",
  oci: "Docker / Podman",
  tart: "macOS VMs (Tart)",
};

/** Any kind in words, also one this page doesn't know yet (a newer daemon's built-in type). */
export const backendLabel = (kind: string): string =>
  (BACKEND_LABEL as Record<string, string | undefined>)[kind] ?? builtinLabel(kind);

/** Secret names (`crates/protocol/src/sandboxes.rs::secrets`). */
export const SECRET = { clientCert: "client_cert", clientKey: "client_key" } as const;

export const INCUS_SOCKET = "/var/lib/incus/unix.socket";
export const DOCKER_SOCKET = "/var/run/docker.sock";
export const DEFAULT_INCUS_VM_IMAGE = "images:fedora/45/cloud";
export const DEFAULT_INCUS_CONTAINER_IMAGE = "images:fedora/45/cloud";
export const DEFAULT_OCI_IMAGE = "registry.fedoraproject.org/fedora:45";
export const DEFAULT_TART_IMAGE = "ghcr.io/cirruslabs/macos-sequoia-base:latest";

/** How the Hub talks to a direct connected backend. */
export type DirectLink = "socket" | "url";

/** Tri-state Secure Boot setting for Incus VMs (`null` / `true` / `false`). */
export type SecureBootChoice = "inherit" | "enabled" | "disabled";

export type BackendDraft = {
  family: "connected" | "built_in";
  kind: SandboxBackendKind;
  name: string;
  route: "direct" | "via_node";
  routeNode: string | null;
  target: string;
  link: DirectLink;
  incus: {
    url: string;
    socket: string;
    project: string;
    profile: string;
    image: string;
    vm_image: string;
    default_vm: boolean;
    cpus: string;
    memory: string;
    disk_size: string;
    storage_pool: string;
    cloud_init: string;
    secure_boot: SecureBootChoice;
    extra_config: string;
    server_cert: string;
    insecure_tls: boolean;
    hub_url: string;
  };
  oci: {
    url: string;
    socket: string;
    image: string;
    default_vm: boolean;
    runtime: string;
    cpus: string;
    mem_mib: string;
    network: string;
    server_cert: string;
    insecure_tls: boolean;
    hub_url: string;
  };
  tart: {
    image: string;
    cpus: string;
    mem_mib: string;
    hub_url: string;
  };
  /** Newly typed secret values; empty = keep what is set. */
  secrets: Record<string, string>;
  /** Set secrets the user removes. */
  remove: string[];
};

export function emptyDraft(kind: SandboxBackendKind = "incus", family: "connected" | "built_in" = "connected"): BackendDraft {
  return {
    family,
    kind,
    name: "",
    route: "direct",
    routeNode: null,
    target: "",
    link: "socket",
    incus: {
      url: "",
      socket: "",
      project: "",
      profile: "",
      image: "",
      vm_image: "",
      default_vm: true,
      cpus: "",
      memory: "",
      disk_size: "",
      storage_pool: "",
      cloud_init: "",
      secure_boot: "inherit",
      extra_config: "",
      server_cert: "",
      insecure_tls: false,
      hub_url: "",
    },
    oci: {
      url: "",
      socket: "",
      image: "",
      default_vm: false,
      runtime: "",
      cpus: "",
      mem_mib: "",
      network: "",
      server_cert: "",
      insecure_tls: false,
      hub_url: "",
    },
    tart: {
      image: "",
      cpus: "",
      mem_mib: "",
      hub_url: "",
    },
    secrets: {},
    remove: [],
  };
}

const str = (v: unknown) => (typeof v === "string" ? v : "");
const numStr = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? String(v) : "");

/** Format a `Record<string, string>` as sorted `key=value` lines. */
export function formatExtraConfig(raw: unknown): string {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return "";
  return Object.entries(raw as Record<string, unknown>)
    .filter(([, v]) => typeof v === "string")
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v as string}`)
    .join("\n");
}

/** Parse newline-separated `key=value` lines into an Incus `extra_config` map. */
export function parseExtraConfig(raw: string): { entries: Record<string, string>; error?: string } {
  const entries: Record<string, string> = {};
  for (const line of raw.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const eq = line.indexOf("=");
    if (eq === -1) return { entries, error: "Each line must be key=value" };
    const key = line.slice(0, eq).trim();
    const value = line.slice(eq + 1).trim();
    if (!key || /[\s\x00-\x1f\x7f]/.test(key)) {
      return { entries, error: `Invalid Incus config key \`${key}\`` };
    }
    if (key.startsWith("user.turnout.")) {
      return { entries, error: `Incus config key \`${key}\` is reserved for Turnout` };
    }
    entries[key] = value;
  }
  return { entries };
}

export function draftOf(b: SandboxBackend): BackendDraft {
  const d = emptyDraft(b.kind, b.family);
  const s = (b.settings ?? {}) as Record<string, unknown>;
  d.name = b.name;
  if (b.route?.kind === "via_node") {
    d.route = "via_node";
    d.routeNode = b.route.node_id;
    d.target = b.route.target;
  }
  if (d.kind === "incus") {
    d.incus = {
      url: str(s.url),
      socket: str(s.socket),
      project: str(s.project),
      profile: str(s.profile),
      image: str(s.image),
      vm_image: str(s.vm_image),
      default_vm: s.default_vm !== false,
      cpus: numStr(s.cpus),
      memory: str(s.memory),
      disk_size: str(s.disk_size),
      storage_pool: str(s.storage_pool),
      cloud_init: str(s.cloud_init),
      secure_boot: s.secure_boot === true ? "enabled" : s.secure_boot === false ? "disabled" : "inherit",
      extra_config: formatExtraConfig(s.extra_config),
      server_cert: str(s.server_cert),
      insecure_tls: s.insecure_tls === true,
      hub_url: str(s.hub_url),
    };
    d.link = d.incus.url ? "url" : "socket";
  } else if (d.kind === "oci") {
    d.oci = {
      url: str(s.url),
      socket: str(s.socket),
      image: str(s.image),
      default_vm: s.default_vm === true,
      runtime: str(s.runtime),
      cpus: numStr(s.cpus),
      mem_mib: numStr(s.mem_mib),
      network: str(s.network),
      server_cert: str(s.server_cert),
      insecure_tls: s.insecure_tls === true,
      hub_url: str(s.hub_url),
    };
    d.link = d.oci.url ? "url" : "socket";
  } else if (d.kind === "tart") {
    d.tart = {
      image: str(s.image),
      cpus: numStr(s.cpus),
      mem_mib: numStr(s.mem_mib),
      hub_url: str(s.hub_url),
    };
  }
  return d;
}

/** A Unix socket path (as a route target or setting), not `host:port`. */
export const isSocketPath = (t: string) => /^(unix:)?\//.test(t.trim());

/** Incus over HTTPS needs a client certificate. */
export function incusOverHttps(d: BackendDraft): boolean {
  if (d.kind !== "incus" || d.family !== "connected") return false;
  return d.route === "via_node" ? d.target.trim() !== "" && !isSocketPath(d.target) : d.link === "url";
}

/** Connected Docker/Podman over HTTPS may optionally carry TLS certs. */
export function ociOverHttps(d: BackendDraft): boolean {
  if (d.kind !== "oci" || d.family !== "connected") return false;
  if (d.route === "direct") return d.link === "url" && /^https:\/\//i.test(d.oci.url.trim());
  const t = d.target.trim();
  return /^https:\/\//i.test(t) || t.endsWith(":2376");
}

/** Forwarding a root socket gives the Hub root on that computer. */
export const forwardsHostSocket = (d: BackendDraft) =>
  d.family === "connected" && d.route === "via_node" && isSocketPath(d.target);

/** Secrets this kind can have, in the order the form shows them. */
export function secretNames(d: BackendDraft): string[] {
  if (d.family !== "connected") return [];
  if (incusOverHttps(d) || ociOverHttps(d)) return [SECRET.clientCert, SECRET.clientKey];
  return [];
}

const MASKED = "•••";
const httpsUrlOk = (u: string) => /^https:\/\/[^/\s]+/i.test(u.trim());
const httpUrlOk = (u: string) => /^https?:\/\/[^/\s]+/i.test(u.trim());
const hostPortOk = (t: string) => /^(https?:\/\/)?(\[[0-9a-f:.]+\]|[^\s/:[\]]+):\d{1,5}\/?$/i.test(t.trim());
const posIntOk = (v: string) => !v.trim() || (/^\d+$/.test(v.trim()) && Number(v.trim()) > 0);

export type DraftErrors = Partial<Record<string, string>>;

/** Problems per field; empty = it can be saved. `set` = secrets the backend already has. */
export function draftErrors(d: BackendDraft, set: string[] = []): DraftErrors {
  const e: DraftErrors = {};
  if (d.family === "connected") {
    if (!d.name.trim()) e.name = "Give it a name";
    if (d.route === "via_node") {
      if (!d.routeNode) e.routeNode = "Pick the computer that forwards";
      const t = d.target.trim();
      if (!t) e.target = "Where it forwards to";
      else if (!isSocketPath(t) && !hostPortOk(t)) e.target = "host:port, or the path of a Unix socket";
    }
  }

  const hubUrl = d.kind === "incus" ? d.incus.hub_url : d.kind === "oci" ? d.oci.hub_url : d.tart.hub_url;
  if (hubUrl.trim() && !httpUrlOk(hubUrl)) e.hub_url = "An address starting with http:// or https://";

  if (d.kind === "incus") {
    if (d.route === "direct" && d.link === "url") {
      if (!d.incus.url.trim()) e.url = "The address of the Incus API";
      else if (!httpsUrlOk(d.incus.url)) e.url = "An address starting with https://";
    }
    if (d.route === "direct" && d.link === "socket" && d.incus.socket.trim() && !isSocketPath(d.incus.socket)) {
      e.socket = "An absolute path";
    }
    if (!posIntOk(d.incus.cpus)) e.cpus = "Must be a positive whole number";
    const extraErr = parseExtraConfig(d.incus.extra_config).error;
    if (extraErr) e.extra_config = extraErr;
  } else if (d.kind === "oci") {
    if (d.family === "connected") {
      if (d.route === "direct" && d.link === "url") {
        if (!d.oci.url.trim()) e.url = "The address of the Docker / Podman API";
        else if (!httpUrlOk(d.oci.url)) e.url = "An address starting with http:// or https://";
      }
      if (d.route === "direct" && d.link === "socket" && d.oci.socket.trim() && !isSocketPath(d.oci.socket)) {
        e.socket = "An absolute path";
      }
    }
    if (!posIntOk(d.oci.cpus)) e.cpus = "Must be a positive whole number";
    if (!posIntOk(d.oci.mem_mib)) e.mem_mib = "Must be a positive whole number (MiB)";
    const net = d.oci.network.trim();
    if (net === "host" || net === "none" || net.includes(":")) {
      e.network = "Sandboxes need their own network (`host` and `none` are not allowed)";
    }
  } else if (d.kind === "tart") {
    if (!posIntOk(d.tart.cpus)) e.cpus = "Must be a positive whole number";
    if (!posIntOk(d.tart.mem_mib)) e.mem_mib = "Must be a positive whole number (MiB)";
  }

  for (const name of secretNames(d)) {
    const v = d.secrets[name] ?? "";
    if (v.includes(MASKED)) e[name] = "That is a hidden value, not the real one: paste the value itself";
    else if (incusOverHttps(d) && !v.trim() && (!set.includes(name) || d.remove.includes(name))) e[name] = "Needed";
  }
  return e;
}

const opt = (s: string) => s.trim() || null;
const optNum = (s: string) => (s.trim() ? Number(s.trim()) : null);

function route(d: BackendDraft): BackendRoute {
  return d.route === "via_node" && d.routeNode ? { kind: "via_node", node_id: d.routeNode, target: d.target.trim() } : { kind: "direct" };
}

export function settingsOf(d: BackendDraft): IncusSettings | OciSettings | TartSettings {
  if (d.kind === "incus") {
    const i = d.incus;
    const https = incusOverHttps(d);
    const direct = d.route === "direct";
    return {
      url: direct && https ? opt(i.url) : null,
      socket: direct && !https ? opt(i.socket) : null,
      project: opt(i.project),
      profile: opt(i.profile),
      image: opt(i.image),
      vm_image: opt(i.vm_image),
      default_vm: i.default_vm,
      cpus: optNum(i.cpus),
      memory: opt(i.memory),
      disk_size: opt(i.disk_size),
      storage_pool: opt(i.storage_pool),
      cloud_init: i.cloud_init.trim() ? i.cloud_init : null,
      secure_boot: i.secure_boot === "enabled" ? true : i.secure_boot === "disabled" ? false : null,
      extra_config: parseExtraConfig(i.extra_config).entries,
      server_cert: https ? opt(i.server_cert) : null,
      insecure_tls: https && i.insecure_tls,
      hub_url: opt(i.hub_url),
    };
  }
  if (d.kind === "oci") {
    const o = d.oci;
    const direct = d.family === "connected" && d.route === "direct";
    const https = ociOverHttps(d);
    return {
      url: direct && d.link === "url" ? opt(o.url) : null,
      socket: direct && d.link === "socket" ? opt(o.socket) : null,
      image: opt(o.image),
      default_vm: o.default_vm,
      runtime: opt(o.runtime),
      cpus: optNum(o.cpus),
      mem_mib: optNum(o.mem_mib),
      network: opt(o.network),
      server_cert: https ? opt(o.server_cert) : null,
      insecure_tls: https && o.insecure_tls,
      hub_url: opt(o.hub_url),
    };
  }
  return {
    image: opt(d.tart.image),
    cpus: optNum(d.tart.cpus),
    mem_mib: optNum(d.tart.mem_mib),
    hub_url: opt(d.tart.hub_url),
  };
}

/** Secret values typed into the form for this kind (others are dropped). */
function typedSecrets(d: BackendDraft): Record<string, string> {
  const out: Record<string, string> = {};
  for (const name of secretNames(d)) {
    const v = (d.secrets[name] ?? "").trim();
    if (v) out[name] = v;
  }
  return out;
}

export function createBody(d: BackendDraft): CreateSandboxBackendRequest {
  return { name: d.name.trim(), kind: d.kind, route: route(d), settings: settingsOf(d), secrets: typedSecrets(d) };
}

/** Built-in backends only update `settings`; connected backends update name, route, settings, secrets. */
export function updateBody(d: BackendDraft, b: SandboxBackend): UpdateSandboxBackendRequest {
  if (b.family === "built_in") {
    return { settings: settingsOf(d) };
  }
  const secrets: Record<string, string | null> = {};
  const wanted = secretNames(d);
  for (const name of b.secrets_set) if (d.remove.includes(name) || !wanted.includes(name)) secrets[name] = null;
  Object.assign(secrets, typedSecrets(d));
  return { name: d.name.trim(), route: route(d), settings: settingsOf(d), secrets };
}

/** Compact configuration facts shown directly on the Nodes page so settings are never hidden. */
export function configSummary(b: SandboxBackend): { label: string; value: string; mono?: boolean }[] {
  const s = (b.settings ?? {}) as Record<string, unknown>;
  const out: { label: string; value: string; mono?: boolean }[] = [];
  if (b.kind === "incus") {
    const vm = s.default_vm !== false;
    out.push({ label: "Default", value: vm ? "VM" : "Container" });
    out.push({
      label: "Image",
      value: vm ? str(s.vm_image) || DEFAULT_INCUS_VM_IMAGE : str(s.image) || DEFAULT_INCUS_CONTAINER_IMAGE,
      mono: true,
    });
    const cpus = numStr(s.cpus) || "4";
    const mem = str(s.memory) || "4GiB";
    const disk = str(s.disk_size) || "30GiB";
    out.push({ label: "Sizing", value: `${cpus} vCPU · ${mem} · ${disk}` });
    if (str(s.storage_pool)) out.push({ label: "Storage pool", value: str(s.storage_pool), mono: true });
    if (str(s.project)) out.push({ label: "Project", value: str(s.project), mono: true });
    if (str(s.hub_url)) out.push({ label: "Hub URL", value: str(s.hub_url), mono: true });
  } else if (b.kind === "oci") {
    if (s.default_vm === true) out.push({ label: "Default", value: "KVM microVM" });
    out.push({ label: "Image", value: str(s.image) || DEFAULT_OCI_IMAGE, mono: true });
    if (str(s.runtime)) out.push({ label: "Runtime", value: str(s.runtime), mono: true });
    const cpus = numStr(s.cpus) || "2";
    const mem = numStr(s.mem_mib) ? `${Math.round((Number(s.mem_mib) / 1024) * 10) / 10} GiB` : "4 GiB";
    out.push({ label: "Limits", value: `${cpus} vCPU · ${mem}` });
    if (str(s.network)) out.push({ label: "Network", value: str(s.network), mono: true });
    if (str(s.hub_url)) out.push({ label: "Hub URL", value: str(s.hub_url), mono: true });
  } else if (b.kind === "tart") {
    out.push({ label: "Image", value: str(s.image) || DEFAULT_TART_IMAGE, mono: true });
    const cpus = numStr(s.cpus) || "4";
    const mem = numStr(s.mem_mib) ? `${Math.round((Number(s.mem_mib) / 1024) * 10) / 10} GiB` : "4 GiB";
    out.push({ label: "Sizing", value: `${cpus} vCPU · ${mem}` });
    if (str(s.hub_url)) out.push({ label: "Hub URL", value: str(s.hub_url), mono: true });
  }
  return out;
}

/** What a route looks like in a sentence. */
export function routeWords(b: SandboxBackend, nodes: Node[]): string {
  if (b.family === "built_in") {
    const host = nodes.find((n) => n.id === b.host_node);
    return `Runs on ${host?.name ?? "a computer the Hub no longer knows"}`;
  }
  if (b.route?.kind !== "via_node") return "Direct from Hub";
  const via = b.route.node_id;
  return `Via ${nodes.find((n) => n.id === via)?.name ?? "a computer the Hub no longer knows"}`;
}

/** The state of a backend in words. */
export function statusWords(b: SandboxBackend, nodes: Node[]): string {
  switch (b.status) {
    case "ok":
      return "Ready";
    case "unreachable":
      return "Unreachable";
    case "misconfigured":
      return "Needs setup";
    case "route_offline": {
      const id = b.route?.kind === "via_node" ? b.route.node_id : b.host_node;
      const n = nodes.find((x) => x.id === id);
      return n ? `${n.name} is ${n.status === "draining" ? "draining" : "offline"}` : "Host offline";
    }
  }
}
