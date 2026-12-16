//! Sandbox backends: where sandboxes (sandboxed child nodes) are made.
//!
//! Two kinds, by where the driver runs ([`BackendDriver`]):
//!
//! * **API backends** (`incus`, `proxmox`) are driven by the **Hub** only. They are configured on
//!   the Hub (`POST /sandbox-backends`); secrets (Incus client certificate and key, Proxmox token
//!   secret) are sealed on the Hub and only their names are ever returned. Each has a
//!   [`BackendRoute`]: the Hub connects itself (`direct`), or through a computer it trusts
//!   (`via_node`): the Hub opens a `Forward` stream to that node, which pipes bytes to exactly the
//!   configured target and refuses anything else. Sandboxes are never routes.
//! * **Executors** (`firecracker`; `docker` later) run on a computer (a node role). Nodes advertise
//!   them ([`ExecutorCapability`] in `NodeCapabilities.executors`); the Hub lists one backend per
//!   node and executor, with id [`executor_id`]. They can't be created, changed or deleted.
//!
//! Every backend bootstraps its guests the same way: the guest gets the Hub's URL, a one-time join
//! token and its arch, and fetches `turnoutd` from `GET /api/v1/guest/turnoutd?arch=`.
//!
//! Routes (relative to `/api/v1`):
//!
//! | Method | Path | Request | Response |
//! |---|---|---|---|
//! | GET    | `/sandbox-backends`                      | –                               | `Vec<SandboxBackend>` (configured + executors) |
//! | POST   | `/sandbox-backends`                      | `CreateSandboxBackendRequest`   | `SandboxBackend` |
//! | PATCH  | `/sandbox-backends/{backend_id}`         | `UpdateSandboxBackendRequest`   | `SandboxBackend` |
//! | DELETE | `/sandbox-backends/{backend_id}`         | –                               | `SandboxBackend` (409 while it has sandboxes) |
//! | POST   | `/sandbox-backends/{backend_id}/test`    | –                               | `BackendTestResult` |
//! | POST   | `/sandbox-backends/{backend_id}/provision` | `ProvisionSandboxRequest`     | `Node` (provisioning) |
//! | GET    | `/guest/turnoutd`                        | `?arch=x86_64\|aarch64` (join token as Bearer) | the `turnoutd` binary |

use crate::ids::NodeId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod routes {
    pub const SANDBOX_BACKENDS: &str = "/sandbox-backends";
    pub const SANDBOX_BACKEND: &str = "/sandbox-backends/{backend_id}";
    pub const SANDBOX_BACKEND_TEST: &str = "/sandbox-backends/{backend_id}/test";
    pub const SANDBOX_BACKEND_PROVISION: &str = "/sandbox-backends/{backend_id}/provision";
    /// `GET ?arch=`: the guest daemon, for a sandbox that is joining. Authorized by the sandbox's
    /// unused join token (`Authorization: Bearer <join token>`), not a login.
    pub const GUEST_TURNOUTD: &str = "/guest/turnoutd";
}

/// Secret names per kind (the keys of `secrets` in create/update requests).
pub mod secrets {
    /// Incus: PEM client certificate the Hub presents (trusted with `incus config trust add`).
    pub const INCUS_CLIENT_CERT: &str = "client_cert";
    /// Incus: PEM private key of that certificate.
    pub const INCUS_CLIENT_KEY: &str = "client_key";
    /// Proxmox: the API token's secret (UUID).
    pub const PROXMOX_TOKEN_SECRET: &str = "token_secret";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    Incus,
    Proxmox,
    Firecracker,
    /// Rootless Podman / Docker on a computer. Not implemented yet.
    Docker,
}

impl SandboxBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incus => "incus",
            Self::Proxmox => "proxmox",
            Self::Firecracker => "firecracker",
            Self::Docker => "docker",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Incus => "Incus",
            Self::Proxmox => "Proxmox VE",
            Self::Firecracker => "Firecracker",
            Self::Docker => "Docker / Podman",
        }
    }

    /// Who drives it: the Hub (API backends) or a node (executors).
    pub fn driver(self) -> BackendDriver {
        match self {
            Self::Incus | Self::Proxmox => BackendDriver::Hub,
            Self::Firecracker | Self::Docker => BackendDriver::Node,
        }
    }
}

impl std::fmt::Display for SandboxBackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for SandboxBackendKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "incus" => Self::Incus,
            "proxmox" => Self::Proxmox,
            "firecracker" => Self::Firecracker,
            "docker" => Self::Docker,
            other => return Err(format!("unknown sandbox backend kind `{other}`")),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendDriver {
    Hub,
    Node,
}

/// How the Hub reaches an API backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendRoute {
    /// The Hub connects itself (the URL in the settings, or Incus' local socket).
    Direct,
    /// Through a computer: it forwards bytes to `target` and nothing else. `target` is
    /// `host:port` (also accepted: `https://host:port`) or a Unix socket path
    /// (`/var/lib/incus/unix.socket`, also `unix:/…`).
    ViaNode { node_id: NodeId, target: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendStatus {
    Ok,
    /// Configured, but it doesn't answer (or answers with an error).
    Unreachable,
    /// Something is missing or invalid in the settings or secrets.
    Misconfigured,
    /// The node it goes through (or, for executors, the host) is not online.
    RouteOffline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SandboxCapabilities {
    pub containers: bool,
    /// Virtual machines (own kernel).
    pub vms: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SandboxBackend {
    /// A UUID for configured backends; [`executor_id`] for executors.
    pub id: String,
    pub name: String,
    pub kind: SandboxBackendKind,
    pub driver: BackendDriver,
    /// `None` for executors.
    pub route: Option<BackendRoute>,
    /// The computer an executor runs on; `None` for API backends.
    pub host_node: Option<NodeId>,
    pub status: BackendStatus,
    /// Why it isn't `ok`, in words a user can act on.
    pub reason: Option<String>,
    pub capabilities: SandboxCapabilities,
    /// Non-secret settings ([`IncusSettings`], [`ProxmoxSettings`]; `{}` for executors).
    #[specta(type = specta_typescript::Unknown)]
    pub settings: serde_json::Value,
    /// Names of the secrets that are set, never values.
    pub secrets_set: Vec<String>,
    /// Sandboxes made with it that still exist.
    pub sandbox_count: u32,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateSandboxBackendRequest {
    pub name: String,
    /// `incus` or `proxmox` (executors come from nodes).
    pub kind: SandboxBackendKind,
    pub route: BackendRoute,
    #[specta(type = specta_typescript::Unknown)]
    pub settings: serde_json::Value,
    /// Secret name → value ([`secrets`]).
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateSandboxBackendRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub route: Option<BackendRoute>,
    /// Replaces all settings.
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Unknown>)]
    pub settings: Option<serde_json::Value>,
    /// Secret name → new value, or `null` to remove it. Names not listed stay as they are.
    #[serde(default)]
    pub secrets: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BackendTestResult {
    pub ok: bool,
    pub reason: Option<String>,
    pub capabilities: SandboxCapabilities,
}

/// `POST /sandbox-backends/{backend_id}/provision`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProvisionSandboxRequest {
    pub name: String,
    /// Backend-specific image / template (Incus image, Proxmox template VMID, rootfs path).
    /// `None`: the backend's default.
    #[serde(default)]
    pub template: Option<String>,
    /// A virtual machine instead of a container (where the backend can do both).
    #[serde(default)]
    pub vm: bool,
}

/// Incus settings. Without `url` the Hub talks to the Unix socket: `socket` (default
/// `/var/lib/incus/unix.socket`, also `/var/lib/incus/unix.socket` of a `via_node` target).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct IncusSettings {
    /// `https://host:8443` (needs the client certificate secrets).
    #[serde(default)]
    pub url: Option<String>,
    /// Local socket for `direct` without `url`.
    #[serde(default)]
    pub socket: Option<String>,
    /// Incus project (default `default`).
    #[serde(default)]
    pub project: Option<String>,
    /// Image (default `images:debian/13`). Also: `copy:<instance>[/<snapshot>]`, a local alias
    /// or a fingerprint; a request's `template` replaces it.
    #[serde(default)]
    pub image: Option<String>,
    /// Image for VMs (default: `image`).
    #[serde(default)]
    pub vm_image: Option<String>,
    /// Profile applied to new instances (default `default`).
    #[serde(default)]
    pub profile: Option<String>,
    /// PEM certificate of the server to trust instead of the system roots (self-signed Incus).
    #[serde(default)]
    pub server_cert: Option<String>,
    /// Accept any server certificate. Only for tests on a private network.
    #[serde(default)]
    pub insecure_tls: bool,
    /// The Hub's address as guests reach it (default: the Hub's `TURNOUT_HUB_GUEST_URL`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

/// Proxmox VE settings. The token secret is the `token_secret` secret. The template needs
/// cloud-init and the QEMU guest agent: the Hub sets the guest up through the agent (the API
/// can't upload cloud-init snippets).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProxmoxSettings {
    /// `https://pve.example:8006`.
    pub url: String,
    /// `user@realm!tokenname`.
    pub token_id: String,
    /// Proxmox node the VMs are made on (`pve`).
    pub node: String,
    /// VMID of the cloud-init template to clone.
    pub template: String,
    /// Full clone instead of a linked clone.
    #[serde(default)]
    pub full_clone: bool,
    #[serde(default)]
    pub insecure_tls: bool,
    /// The Hub's address as guests reach it (default: the Hub's `TURNOUT_HUB_GUEST_URL`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

/// What a computer can run sandboxes with by itself (`NodeCapabilities.executors`): one entry per
/// executor kind it knows, available or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ExecutorCapability {
    pub kind: SandboxBackendKind,
    pub available: bool,
    pub capabilities: SandboxCapabilities,
    /// Where it was found, or why it can't be used.
    pub detail: String,
    /// What to do about it.
    pub hint: Option<String>,
}

/// The backend id of an executor: `<node id>/<kind>`.
pub fn executor_id(node: NodeId, kind: SandboxBackendKind) -> String {
    format!("{node}/{kind}")
}

/// Parses [`executor_id`].
pub fn parse_executor_id(id: &str) -> Option<(NodeId, SandboxBackendKind)> {
    let (node, kind) = id.split_once('/')?;
    Some((node.parse().ok()?, kind.parse().ok()?))
}

/// What every guest is told to join the Hub (env of its `turnoutd`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestBootstrap {
    /// HTTP(S) address of the Hub as the guest reaches it: `turnoutd` comes from there.
    pub hub_url: String,
    pub hub_endpoint_id: String,
    pub join_token: String,
    /// The sandbox's name (`TURNOUT_NODE_NAME`).
    pub name: String,
}

/// Where a guest's `turnoutd` env file lives.
pub const GUEST_ENV_FILE: &str = "/etc/turnout/turnoutd.env";

impl GuestBootstrap {
    /// Env of the guest `turnoutd` (names match the daemon's env vars). Refuses values that
    /// could break out of an env file or a shell line.
    pub fn env_vars(&self) -> Result<Vec<(String, String)>, String> {
        let safe = |what: &str, v: &str, extra: &[u8]| {
            if v.is_empty()
                || !v.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || b"-_.~+/=:".contains(&b) || extra.contains(&b)
                })
            {
                return Err(format!("{what} contains characters unsafe for a guest"));
            }
            Ok(())
        };
        safe("join token", &self.join_token, b"")?;
        safe("hub endpoint id", &self.hub_endpoint_id, b"")?;
        safe("hub url", &self.hub_url, b"[]%@")?;
        let name = sanitize_label(&self.name);
        Ok(vec![
            ("TURNOUT_HOME".into(), "/var/lib/turnout".into()),
            ("TURNOUT_RUNTIME_DIR".into(), "/run/turnout".into()),
            (
                "TURNOUT_HUB_ENDPOINT_ID".into(),
                self.hub_endpoint_id.clone(),
            ),
            (
                "TURNOUT_HUB_URL".into(),
                self.hub_url.trim_end_matches('/').into(),
            ),
            ("TURNOUT_JOIN_TOKEN".into(), self.join_token.clone()),
            ("TURNOUT_ISOLATION_TIER".into(), "sandboxed".into()),
            (
                "TURNOUT_NODE_NAME".into(),
                if name.is_empty() {
                    "sandbox".into()
                } else {
                    name
                },
            ),
            ("TURNOUT_CODE_ROOT".into(), "/var/lib/turnout/code".into()),
        ])
    }

    /// systemd `EnvironmentFile` / `sh` sourceable body.
    pub fn env_file(&self) -> Result<String, String> {
        Ok(self
            .env_vars()?
            .iter()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect())
    }
}

/// Lowercase `[a-z0-9-]`, collapsed dashes, trimmed.
pub fn sanitize_label(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// Hostname-safe unique instance name: `tc-<label>-<last 8 of node id>` (≤ 63 chars, starts
/// with a letter).
pub fn instance_name(name: &str, node: NodeId) -> String {
    let id: String = node
        .to_string()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let suffix = &id[id.len().saturating_sub(8)..];
    let mut label = sanitize_label(name);
    label.truncate(63 - 4 - suffix.len());
    let label = label.trim_matches('-');
    if label.is_empty() {
        format!("tc-{suffix}")
    } else {
        format!("tc-{label}-{suffix}")
    }
}

/// Where a `via_node` target points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardTarget {
    Unix(String),
    /// `host:port`.
    Tcp(String),
}

/// `/path` or `unix:/path` → a Unix socket; `host:port` (also `https://host:port`) → TCP.
pub fn parse_target(t: &str) -> Option<ForwardTarget> {
    let t = t.trim();
    if let Some(p) = t.strip_prefix("unix:") {
        return p
            .starts_with('/')
            .then(|| ForwardTarget::Unix(p.to_owned()));
    }
    if t.starts_with('/') {
        return Some(ForwardTarget::Unix(t.to_owned()));
    }
    let hostport = t.split_once("://").map_or(t, |(_, rest)| rest);
    let hostport = hostport.strip_suffix('/').unwrap_or(hostport);
    let (host, port) = hostport.rsplit_once(':')?;
    (!host.is_empty() && !hostport.contains('/') && port.parse::<u16>().is_ok())
        .then(|| ForwardTarget::Tcp(hostport.to_owned()))
}

/// Guest architectures `GET /guest/turnoutd` serves.
pub const GUEST_ARCHES: [&str; 2] = ["x86_64", "aarch64"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_json_shape() {
        let r = BackendRoute::ViaNode {
            node_id: NodeId::new(),
            target: "/var/lib/incus/unix.socket".into(),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["kind"], "via_node");
        assert_eq!(
            serde_json::to_value(BackendRoute::Direct).unwrap(),
            serde_json::json!({"kind": "direct"})
        );
    }

    #[test]
    fn executor_ids_roundtrip() {
        let n = NodeId::new();
        let id = executor_id(n, SandboxBackendKind::Firecracker);
        assert_eq!(
            parse_executor_id(&id),
            Some((n, SandboxBackendKind::Firecracker))
        );
        assert_eq!(parse_executor_id("0193abcd"), None);
    }

    #[test]
    fn guest_env_refuses_unsafe_values() {
        let mut g = GuestBootstrap {
            hub_url: "http://10.0.0.1:7878/".into(),
            hub_endpoint_id: "f00d".into(),
            join_token: "tok_ABC-1".into(),
            name: "My Box".into(),
        };
        let env = g.env_file().unwrap();
        assert!(env.contains("TURNOUT_HUB_URL=http://10.0.0.1:7878\n"));
        assert!(env.contains("TURNOUT_NODE_NAME=my-box\n"));
        g.join_token = "abc\nExecStart=/bin/evil".into();
        assert!(g.env_file().is_err());
    }

    #[test]
    fn targets() {
        assert_eq!(
            parse_target("/var/lib/incus/unix.socket"),
            Some(ForwardTarget::Unix("/var/lib/incus/unix.socket".into()))
        );
        assert_eq!(
            parse_target("unix:/run/x.sock"),
            Some(ForwardTarget::Unix("/run/x.sock".into()))
        );
        assert_eq!(
            parse_target("https://pve.lan:8006/"),
            Some(ForwardTarget::Tcp("pve.lan:8006".into()))
        );
        assert_eq!(
            parse_target("10.0.0.2:8443"),
            Some(ForwardTarget::Tcp("10.0.0.2:8443".into()))
        );
        assert_eq!(parse_target("pve.lan"), None);
        assert_eq!(parse_target("unix:relative"), None);
        assert_eq!(parse_target("http://a:1/b"), None);
    }

    #[test]
    fn instance_names() {
        let id: NodeId = "0193a0b0-0000-7000-8000-00000a0b0c0d".parse().unwrap();
        assert_eq!(instance_name("Dev Box!", id), "tc-dev-box-0a0b0c0d");
        assert_eq!(instance_name("!!", id), "tc-0a0b0c0d");
        assert!(instance_name(&"x".repeat(200), id).len() <= 63);
    }
}
