// The add / change sandbox backend form, without React: draft ⇄ backend, checks, request bodies.
// Secrets are write-only: the Hub only says which are set; an empty field keeps them.
import type {
  BackendRoute,
  CreateSandboxBackendRequest,
  IncusSettings,
  Node,
  ProxmoxSettings,
  SandboxBackend,
  SandboxBackendKind,
  UpdateSandboxBackendRequest,
} from "../../bindings";
import { builtinLabel } from "./nodeTree";

/** The backends the Hub drives itself and the user configures. */
export type ApiKind = Extract<SandboxBackendKind, "incus" | "proxmox">;

export const BACKEND_LABEL: Record<SandboxBackendKind, string> = {
  incus: "Incus",
  proxmox: "Proxmox VE",
  firecracker: "Firecracker",
  oci: "Podman / Docker",
};

/** Any kind in words, also one this page doesn't know yet (a newer daemon's built-in type). */
export const backendLabel = (kind: string): string => (BACKEND_LABEL as Record<string, string | undefined>)[kind] ?? builtinLabel(kind);

/** Secret names (`crates/protocol/src/sandboxes.rs::secrets`). */
export const SECRET = { incusCert: "client_cert", incusKey: "client_key", proxmoxToken: "token_secret" } as const;

export const INCUS_SOCKET = "/var/lib/incus/unix.socket";

/** How the Hub talks to Incus when it connects itself. */
export type IncusLink = "socket" | "https";

export type BackendDraft = {
  kind: ApiKind;
  name: string;
  route: "direct" | "via_node";
  routeNode: string | null;
  target: string;
  incusLink: IncusLink;
  incus: {
    url: string;
    socket: string;
    project: string;
    profile: string;
    image: string;
    vm_image: string;
    server_cert: string;
    insecure_tls: boolean;
    hub_url: string;
  };
  proxmox: {
    url: string;
    token_id: string;
    node: string;
    template: string;
    full_clone: boolean;
    insecure_tls: boolean;
    hub_url: string;
  };
  /** Newly typed secret values; empty = keep what is set. */
  secrets: Record<string, string>;
  /** Set secrets the user removes. */
  remove: string[];
};

export function emptyDraft(kind: ApiKind = "incus"): BackendDraft {
  return {
    kind,
    name: "",
    route: "direct",
    routeNode: null,
    target: "",
    incusLink: "socket",
    incus: { url: "", socket: "", project: "", profile: "", image: "", vm_image: "", server_cert: "", insecure_tls: false, hub_url: "" },
    proxmox: { url: "", token_id: "", node: "", template: "", full_clone: false, insecure_tls: false, hub_url: "" },
    secrets: {},
    remove: [],
  };
}

const str = (v: unknown) => (typeof v === "string" ? v : "");

export function draftOf(b: SandboxBackend): BackendDraft {
  const d = emptyDraft(b.kind === "proxmox" ? "proxmox" : "incus");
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
      server_cert: str(s.server_cert),
      insecure_tls: s.insecure_tls === true,
      hub_url: str(s.hub_url),
    };
    d.incusLink = d.incus.url ? "https" : "socket";
  } else {
    d.proxmox = {
      url: str(s.url),
      token_id: str(s.token_id),
      node: str(s.node),
      template: str(s.template),
      full_clone: s.full_clone === true,
      insecure_tls: s.insecure_tls === true,
      hub_url: str(s.hub_url),
    };
  }
  return d;
}

/** A Unix socket path (as a route target or setting), not `host:port`. */
export const isSocketPath = (t: string) => /^(unix:)?\//.test(t.trim());

/** Incus is spoken over HTTPS (and needs a client certificate) unless it is a socket. */
export function incusOverHttps(d: BackendDraft): boolean {
  return d.route === "via_node" ? d.target.trim() !== "" && !isSocketPath(d.target) : d.incusLink === "https";
}

/** Forwarding the Incus socket gives the Hub root on that computer. */
export const forwardsIncusSocket = (d: BackendDraft) => d.kind === "incus" && d.route === "via_node" && isSocketPath(d.target);

/** Secrets this kind can have, in the order the form shows them. */
export function secretNames(d: BackendDraft): string[] {
  if (d.kind === "proxmox") return [SECRET.proxmoxToken];
  return incusOverHttps(d) ? [SECRET.incusCert, SECRET.incusKey] : [];
}

const MASKED = "•••";
const urlOk = (u: string) => /^https:\/\/[^/\s]+/i.test(u.trim());
const hostPortOk = (t: string) => /^(https?:\/\/)?(\[[0-9a-f:.]+\]|[^\s/:[\]]+):\d{1,5}\/?$/i.test(t.trim());

export type DraftErrors = Partial<Record<string, string>>;

/** Problems per field; empty = it can be saved. `set` = secrets the backend already has. */
export function draftErrors(d: BackendDraft, set: string[] = []): DraftErrors {
  const e: DraftErrors = {};
  if (!d.name.trim()) e.name = "Give it a name";
  if (d.route === "via_node") {
    if (!d.routeNode) e.routeNode = "Pick the computer that forwards";
    const t = d.target.trim();
    if (!t) e.target = "Where it forwards to";
    else if (!isSocketPath(t) && !hostPortOk(t)) e.target = "host:port, or the path of a Unix socket";
  }
  if (d.kind === "incus") {
    if (d.route === "direct" && d.incusLink === "https") {
      if (!d.incus.url.trim()) e.url = "The address of the Incus API";
      else if (!urlOk(d.incus.url)) e.url = "An address starting with https://";
    }
    if (d.route === "direct" && d.incusLink === "socket" && d.incus.socket.trim() && !isSocketPath(d.incus.socket)) e.socket = "An absolute path";
  } else {
    if (!d.proxmox.url.trim()) e.url = "The address of the Proxmox API";
    else if (!urlOk(d.proxmox.url)) e.url = "An address starting with https://";
    if (!d.proxmox.token_id.trim()) e.token_id = "The API token's ID";
    else if (!/^[^@\s]+@[^!\s]+![^\s]+$/.test(d.proxmox.token_id.trim())) e.token_id = "Like user@pam!turnout";
    if (!d.proxmox.node.trim()) e.node = "The Proxmox node the VMs go on";
    if (!/^\d+$/.test(d.proxmox.template.trim())) e.template = "The VM ID of a template, a number";
  }
  for (const name of secretNames(d)) {
    const v = d.secrets[name] ?? "";
    if (v.includes(MASKED)) e[name] = "That is a hidden value, not the real one: paste the value itself";
    else if (!v.trim() && (!set.includes(name) || d.remove.includes(name))) e[name] = "Needed";
  }
  return e;
}

const opt = (s: string) => s.trim() || null;

function route(d: BackendDraft): BackendRoute {
  return d.route === "via_node" && d.routeNode ? { kind: "via_node", node_id: d.routeNode, target: d.target.trim() } : { kind: "direct" };
}

export function settingsOf(d: BackendDraft): IncusSettings | ProxmoxSettings {
  if (d.kind === "proxmox") {
    const p = d.proxmox;
    return {
      url: p.url.trim(),
      token_id: p.token_id.trim(),
      node: p.node.trim(),
      template: p.template.trim(),
      full_clone: p.full_clone,
      insecure_tls: p.insecure_tls,
      hub_url: opt(p.hub_url),
    };
  }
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
    server_cert: https ? opt(i.server_cert) : null,
    insecure_tls: https && i.insecure_tls,
    hub_url: opt(i.hub_url),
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

/** Everything but secrets is sent whole; secrets only when typed (new value) or removed (`null`). */
export function updateBody(d: BackendDraft, b: SandboxBackend): UpdateSandboxBackendRequest {
  const secrets: Record<string, string | null> = {};
  const wanted = secretNames(d);
  for (const name of b.secrets_set) if (d.remove.includes(name) || !wanted.includes(name)) secrets[name] = null;
  Object.assign(secrets, typedSecrets(d));
  return { name: d.name.trim(), route: route(d), settings: settingsOf(d), secrets };
}

/** What a route looks like in a sentence. */
export function routeWords(b: SandboxBackend, nodes: Node[]): string {
  if (b.family === "built_in") {
    const host = nodes.find((n) => n.id === b.host_node);
    return `Runs on ${host?.name ?? "a computer the Hub no longer knows"}`;
  }
  if (b.route?.kind !== "via_node") return "Reached directly";
  const via = b.route.node_id;
  return `Reached via ${nodes.find((n) => n.id === via)?.name ?? "a computer the Hub no longer knows"}`;
}

/** The state of a backend in words. */
export function statusWords(b: SandboxBackend, nodes: Node[]): string {
  switch (b.status) {
    case "ok":
      return "Ready";
    case "unreachable":
      return "Unreachable";
    case "misconfigured":
      return "Needs settings";
    case "route_offline": {
      const id = b.route?.kind === "via_node" ? b.route.node_id : b.host_node;
      const n = nodes.find((x) => x.id === id);
      return n ? `${n.name} is ${n.status === "draining" ? "draining" : "offline"}` : "Its computer is offline";
    }
  }
}
