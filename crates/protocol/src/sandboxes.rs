//! Sandbox backends: where sandboxes (sandboxed child nodes) are made. Two families
//! ([`BackendFamily`]):
//!
//! * **Built-in** (`oci`, `firecracker`): Turnout runs them itself on one of your computers. The
//!   node finds what it can run ([`BuiltInCapability`] in `NodeCapabilities.built_in`, set up with
//!   `TURNOUT_OCI_*` / `TURNOUT_FC_*` on that computer); the Hub lists one backend per computer and
//!   type, with id [`built_in_id`], and lets you override its settings (such as `hub_url` or
//!   `image`) from the Hub UI. Firecracker makes microVMs (own kernel); `oci` makes containers with
//!   Podman or Docker using the shared Fedora bootc base image.
//! * **Connected** (`incus`, `oci`): a system Turnout talks to through its API, driven by the
//!   **Hub** (an Incus server, or a Docker/Podman daemon API). They are configured on the Hub
//!   (`POST /sandbox-backends`); secrets (Incus client certificate and key) are sealed on the Hub
//!   and only their names are ever returned. Each has a [`BackendRoute`]: the Hub connects itself
//!   (`direct`), or through a computer it trusts (`via_node`): the Hub opens a `Forward` stream to
//!   that node, which pipes bytes to exactly the configured target and refuses anything else.
//!   Sandboxes are never routes.
//!
//! Every backend uses the same shared Fedora bootc base (`sandboxes/Containerfile`) by default and
//! bootstraps guests with [`bootstrap_script`], fetching `turnoutd` from
//! `GET /api/v1/guest/turnoutd?arch=`.
//!
//! Routes (relative to `/api/v1`):
//!
//! | Method | Path | Request | Response |
//! |---|---|---|---|
//! | GET    | `/sandbox-backends`                        | –                                             | `Vec<SandboxBackend>` (connected + built-in) |
//! | POST   | `/sandbox-backends`                        | `CreateSandboxBackendRequest`                 | `SandboxBackend` |
//! | PATCH  | `/sandbox-backends/{backend_id}`           | `UpdateSandboxBackendRequest`                 | `SandboxBackend` (connected or built-in overrides) |
//! | DELETE | `/sandbox-backends/{backend_id}`           | –                                             | `SandboxBackend` (409 while it has sandboxes) |
//! | POST   | `/sandbox-backends/{backend_id}/test`      | –                                             | `BackendTestResult` |
//! | POST   | `/sandbox-backends/{backend_id}/provision` | `ProvisionSandboxRequest`                     | `Node` (provisioning) |
//! | GET    | `/guest/turnoutd`                          | `?arch=x86_64\|aarch64` (join token as Bearer) | the `turnoutd` binary |

use crate::ids::{NodeId, ProjectId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default shared Fedora bootc OCI image for Docker/Podman containers (`make sandbox-image`).
pub const DEFAULT_SANDBOX_OCI_IMAGE: &str = "localhost/turnout-sandbox:latest";
/// Default Fedora bootc VM image alias in Incus (`make sandbox-vm-image`).
pub const DEFAULT_INCUS_VM_IMAGE: &str = "turnout-sandbox";
/// Default Fedora bootc container image alias in Incus (`make sandbox-container-image`).
pub const DEFAULT_INCUS_CONTAINER_IMAGE: &str = "turnout-sandbox-container";
/// Default macOS base image for Tart Apple Virtualization VMs.
pub const DEFAULT_TART_IMAGE: &str = "ghcr.io/cirruslabs/macos-sequoia-base:latest";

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
    /// Incus / TLS-authenticated Docker/Podman: PEM client certificate.
    pub const INCUS_CLIENT_CERT: &str = "client_cert";
    /// Incus / TLS-authenticated Docker/Podman: PEM private key of that certificate.
    pub const INCUS_CLIENT_KEY: &str = "client_key";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    Incus,
    /// OCI containers through Podman (preferred, rootless) or Docker, built-in on a computer or
    /// connected through the Docker/Podman HTTP API.
    Oci,
    Firecracker,
    /// macOS (and Linux) VMs via Tart (Apple `Virtualization.framework`), built-in on Apple Silicon Macs.
    Tart,
}

impl SandboxBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incus => "incus",
            Self::Oci => "oci",
            Self::Firecracker => "firecracker",
            Self::Tart => "tart",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Incus => "Incus",
            Self::Oci => "Docker / Podman",
            Self::Firecracker => "MicroVMs (Firecracker)",
            Self::Tart => "macOS VMs (Tart)",
        }
    }

    /// Whether this kind can be configured on the Hub as a connected backend.
    pub fn supports_connected(self) -> bool {
        matches!(self, Self::Incus | Self::Oci)
    }

    /// Whether this kind can run as a built-in executor on a computer.
    pub fn supports_built_in(self) -> bool {
        matches!(self, Self::Oci | Self::Firecracker | Self::Tart)
    }

    /// One honest sentence on what it makes and how well it keeps agents apart.
    pub fn description(self) -> &'static str {
        match self {
            Self::Incus => {
                "Fedora bootc VMs (default) and containers on an Incus server, through its API."
            }
            Self::Oci => {
                "Containers using the shared Fedora bootc base image, via Podman (rootless \
                 preferred) or Docker. Shares the host kernel; weaker isolation than a VM."
            }
            Self::Firecracker => {
                "MicroVMs Turnout starts on this computer: each has its own kernel. Needs KVM, \
                 a guest kernel and a root filesystem."
            }
            Self::Tart => {
                "Apple Virtualization macOS (and Linux) VMs via Tart on Apple Silicon Macs: \
                 instant APFS copy-on-write clones with full kernel and session isolation."
            }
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
            "oci" => Self::Oci,
            "firecracker" => Self::Firecracker,
            "tart" => Self::Tart,
            other => return Err(format!("unknown sandbox backend kind `{other}`")),
        })
    }
}

/// Where sandboxes of a backend come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendFamily {
    /// Turnout runs them itself on one of your computers (Docker/Podman, Firecracker).
    BuiltIn,
    /// A system the Hub drives through its API (Incus, remote/socket Docker or Podman).
    Connected,
}

/// How the Hub reaches a connected backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendRoute {
    /// The Hub connects itself (the URL in the settings, or local Unix socket).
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
    /// The node it goes through (or, for a built-in one, the computer it runs on) is not online.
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
    /// A UUID for connected backends; [`built_in_id`] for built-in ones.
    pub id: String,
    pub name: String,
    pub kind: SandboxBackendKind,
    pub family: BackendFamily,
    /// [`SandboxBackendKind::description`].
    pub description: String,
    /// `None` for built-in backends.
    pub route: Option<BackendRoute>,
    /// The computer a built-in backend runs on; `None` for connected ones.
    pub host_node: Option<NodeId>,
    pub status: BackendStatus,
    /// Why it isn't `ok`, in words a user can act on.
    pub reason: Option<String>,
    pub capabilities: SandboxCapabilities,
    /// Non-secret settings ([`IncusSettings`], [`OciSettings`], [`FirecrackerSettings`]).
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
    /// `incus` or `oci` (built-in backends come from nodes).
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProvisionSandboxRequest {
    /// Sandbox name. Optional when `project_id` is given: defaults to `<project-slug>` (or
    /// `<project-slug>-2`, … for additional sandboxes of the same project).
    #[serde(default)]
    pub name: Option<String>,
    /// Project this sandbox belongs to (opinionated default: one sandbox per project, with
    /// optional additional ones nested under the same provider).
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    /// Backend-specific image / template (Incus image, OCI image reference, Firecracker rootfs
    /// path). `None`: the backend's default.
    #[serde(default)]
    pub template: Option<String>,
    /// `Some(true)` = virtual machine, `Some(false)` = container, `None` = backend default
    /// (Fedora bootc VM on Incus when supported, container on Docker/Podman, VM on Firecracker).
    #[serde(default)]
    pub vm: Option<bool>,
}

fn default_true() -> bool {
    true
}

/// Incus settings. Without `url` the Hub talks to the Unix socket: `socket` (default
/// `/var/lib/incus/unix.socket` or `unix.socket.user`, also for `via_node`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct IncusSettings {
    /// `https://host:8443` (needs the client certificate secrets).
    #[serde(default)]
    pub url: Option<String>,
    /// Local socket for `direct` without `url`.
    #[serde(default)]
    pub socket: Option<String>,
    /// Incus project (default `default`, or `user-<uid>` on `unix.socket.user`).
    #[serde(default)]
    pub project: Option<String>,
    /// Container image (default [`DEFAULT_INCUS_CONTAINER_IMAGE`]). Also supports
    /// `copy:<instance>[/<snapshot>]`, `images:<alias>`, a local alias, or a 64-hex fingerprint.
    #[serde(default)]
    pub image: Option<String>,
    /// VM image (default [`DEFAULT_INCUS_VM_IMAGE`], Fedora bootc VM).
    #[serde(default)]
    pub vm_image: Option<String>,
    /// Opinionated default: provision Fedora bootc VMs unless overridden per request.
    #[serde(default = "default_true")]
    pub default_vm: bool,
    /// vCPU limit for VMs (default `4`).
    #[serde(default)]
    pub cpus: Option<u32>,
    /// Memory limit for VMs (default `"4GiB"`).
    #[serde(default)]
    pub memory: Option<String>,
    /// Root disk size for VMs (default `"30GiB"`).
    #[serde(default)]
    pub disk_size: Option<String>,
    /// Profile applied to new instances (default `default`).
    #[serde(default)]
    pub profile: Option<String>,
    /// PEM certificate of the server to trust instead of the system roots (self-signed Incus).
    #[serde(default)]
    pub server_cert: Option<String>,
    /// Accept any server certificate. Only for tests on a private network.
    #[serde(default)]
    pub insecure_tls: bool,
    /// The Hub's address as guests reach it (overrides global `hub_guest_url`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

impl Default for IncusSettings {
    fn default() -> Self {
        Self {
            url: None,
            socket: None,
            project: None,
            image: None,
            vm_image: None,
            default_vm: true,
            cpus: None,
            memory: None,
            disk_size: None,
            profile: None,
            server_cert: None,
            insecure_tls: false,
            hub_url: None,
        }
    }
}

/// Docker / Podman settings — used for both Connected Docker/Podman API backends and Hub-stored
/// overrides on Built-in OCI backends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct OciSettings {
    /// Connected only: Docker/Podman HTTP(S) API URL (`http://host:2375` or `https://host:2376`).
    #[serde(default)]
    pub url: Option<String>,
    /// Connected only: local Unix socket path (default: Podman user socket, else `/var/run/docker.sock`).
    #[serde(default)]
    pub socket: Option<String>,
    /// OCI image for new containers (default [`DEFAULT_SANDBOX_OCI_IMAGE`], shared Fedora bootc base).
    #[serde(default)]
    pub image: Option<String>,
    /// CPU limit per container (default `2`).
    #[serde(default)]
    pub cpus: Option<u32>,
    /// Memory limit per container in MiB (default `4096`).
    #[serde(default)]
    pub mem_mib: Option<u32>,
    /// Docker/Podman network to attach containers to (`host` and `none` are refused).
    #[serde(default)]
    pub network: Option<String>,
    /// PEM server certificate for TLS-enabled Docker/Podman endpoints.
    #[serde(default)]
    pub server_cert: Option<String>,
    /// Accept any server certificate. Only for tests on a private network.
    #[serde(default)]
    pub insecure_tls: bool,
    /// The Hub's address as guests reach it (overrides global `hub_guest_url`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

/// Hub-stored overrides for Built-in Firecracker microVM backends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct FirecrackerSettings {
    /// Optional override rootfs path on the host node.
    #[serde(default)]
    pub rootfs: Option<String>,
    /// The Hub's address as guests reach it (overrides global `hub_guest_url`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

/// Hub-stored overrides for Built-in Tart macOS VM backends (Apple Silicon Macs).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct TartSettings {
    /// Base Tart VM image name or OCI reference (default [`DEFAULT_TART_IMAGE`]).
    #[serde(default)]
    pub image: Option<String>,
    /// vCPU limit per VM (default `4`).
    #[serde(default)]
    pub cpus: Option<u32>,
    /// Memory limit per VM in MiB (default `4096`).
    #[serde(default)]
    pub mem_mib: Option<u32>,
    /// The Hub's address as guests reach it (overrides global `hub_guest_url`).
    #[serde(default)]
    pub hub_url: Option<String>,
}

/// A built-in sandbox type a computer knows (`NodeCapabilities.built_in`), available or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BuiltInCapability {
    pub kind: SandboxBackendKind,
    pub available: bool,
    pub capabilities: SandboxCapabilities,
    /// Where it was found, or why it can't be used.
    pub detail: String,
    /// What to do about it.
    pub hint: Option<String>,
}

/// The backend id of a built-in backend: `<node id>/<kind>`.
pub fn built_in_id(node: NodeId, kind: SandboxBackendKind) -> String {
    format!("{node}/{kind}")
}

/// Parses [`built_in_id`].
pub fn parse_built_in_id(id: &str) -> Option<(NodeId, SandboxBackendKind)> {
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
    /// Git identity for commits made in the sandbox (the Hub user's, else "Turnout").
    pub git_name: String,
    pub git_email: String,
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

/// Where the guest unpacks the download.
pub const GUEST_DIR: &str = "/opt/turnout";
pub const GUEST_UNIT: &str = "/etc/systemd/system/turnoutd.service";
pub const GUEST_SCRIPT: &str = "/etc/turnout/bootstrap.sh";
/// Default PATH inside Turnout's Fedora bootc sandboxes (includes Rust, Nix, and /usr/local/bin).
pub const GUEST_PATH: &str = "/usr/local/cargo/bin:/nix/var/nix/profiles/default/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub fn systemd_unit() -> String {
    format!(
        "[Unit]\n\
         Description=Turnout node daemon (sandbox)\n\
         Wants=network-online.target\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         Environment=HOME=/root IS_SANDBOX=1 RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo\n\
         Environment=PATH={GUEST_PATH}\n\
         EnvironmentFile={GUEST_ENV_FILE}\n\
         ExecStart=/usr/local/bin/turnoutd --host-sandboxes off\n\
         RuntimeDirectory=turnout\n\
         RuntimeDirectoryMode=0700\n\
         Restart=always\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

/// How the guest's `turnoutd` is kept running once [`bootstrap_script`] has set it up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestStart {
    /// A systemd service ([`systemd_unit`] at [`GUEST_UNIT`]): VMs and system containers.
    Systemd,
    /// Nothing: the caller runs `turnoutd` itself (OCI containers have no init system).
    Caller,
}

/// Run as root in the guest after the env file (and for [`GuestStart::Systemd`] the unit) is
/// in place. On Turnout's opinionated Fedora bootc base image (where tools and agents are baked
/// in), this skips all package installs and only downloads `turnoutd` from the Hub. On plain
/// Fedora or Debian/Ubuntu images, it installs the missing prerequisites via `dnf` or `apt-get`.
pub fn bootstrap_script(guest: &GuestBootstrap, start: GuestStart) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        r#"set -e
export DEBIAN_FRONTEND=noninteractive HOME=/root
export PATH="{GUEST_PATH}:$PATH"
set -a; . {GUEST_ENV_FILE}; set +a
has() {{ command -v "$1" >/dev/null 2>&1; }}
has_claude() {{ has claude-agent-acp || has claude-code-acp; }}
has_agent() {{ has_claude || has codex-acp || has codex || has agy || has opencode; }}
apt_updated=0
apt_install() {{
  if [ "$apt_updated" = 0 ]; then apt-get update -qq && apt_updated=1; fi
  apt-get install -y -qq --no-install-recommends "$@"
}}
# Wait for DHCP / networking before hitting packages or the Hub (applies to pre-baked images too).
for i in $(seq 20); do
  if has curl && curl -fsS --connect-timeout 2 --max-time 3 "$TURNOUT_HUB_URL/api/v1/health" >/dev/null 2>&1; then break; fi
  if [ -f /etc/turnout-sandbox-image ] && has ip && ip -4 addr show scope global 2>/dev/null | grep -q 'inet '; then
    [ "$i" -ge 5 ] && break
  elif [ ! -f /etc/turnout-sandbox-image ]; then
    getent hosts fedoraproject.org >/dev/null 2>&1 && break
    getent hosts deb.debian.org >/dev/null 2>&1 && break
  fi
  sleep 1
done
# Pre-baked Fedora bootc image fast path: only fetch turnoutd and configure git.
if [ ! -f /etc/turnout-sandbox-image ]; then
  if ! has git || ! has curl || ! has tar || ! has rg; then
    if has dnf; then
      dnf -y install -q --setopt=install_weak_deps=False git ca-certificates curl tar ripgrep procps-ng >/dev/null
    elif has apt-get; then
      apt_install git ca-certificates curl tar ripgrep procps >/dev/null
    else
      echo "no dnf or apt-get here: use Turnout's Fedora bootc image (make sandbox-image) or bake in git, curl, tar and an agent" >&2
      exit 1
    fi
  fi
  if ! has chromium && ! has chrome-headless-shell; then
    if has dnf; then
      dnf -y install -q --setopt=install_weak_deps=False chromium >/dev/null 2>&1 || echo "chromium not installed: no browser tools here" >&2
    elif has apt-get; then
      apt_install chromium >/dev/null 2>&1 || echo "chromium not installed: no browser tools here" >&2
    fi
  fi
  if ! has sway; then
    if has dnf; then
      dnf -y install -q --setopt=install_weak_deps=False sway wayvnc xorg-x11-server-Xwayland dbus-daemon at-spi2-core >/dev/null 2>&1 || echo "sway not installed: no screen here" >&2
    elif has apt-get; then
      apt_install sway wayvnc xwayland dbus at-spi2-core >/dev/null 2>&1 || echo "sway not installed: no screen here" >&2
    fi
  fi
  major=$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)
  if [ "$major" -lt 22 ] && ! has_agent; then
    case $(uname -m) in x86_64) arch=x64 ;; aarch64) arch=arm64 ;; *) echo "no Node build for $(uname -m)" >&2; exit 1 ;; esac
    base=https://nodejs.org/dist/latest-v24.x
    tmp=$(mktemp -d); cd "$tmp"
    curl -fsSL --connect-timeout 10 --max-time 60 --retry 3 -o sums $base/SHASUMS256.txt
    file=$(sed -n "s/^[0-9a-f]*  \(node-v[0-9.]*-linux-$arch.tar.gz\)$/\1/p" sums)
    curl -fsSL --connect-timeout 10 --max-time 120 --retry 3 -O "$base/$file"
    grep "  $file$" sums | sha256sum -c - >/dev/null
    tar -xzf "$file" -C /usr/local --strip-components=1 --no-same-owner
    cd /; rm -rf "$tmp"
  fi
  has_agent || npm install -g --silent --no-fund --no-audit @agentclientprotocol/claude-agent-acp
  if ! has agy && has bash; then
    tmp=$(mktemp -d)
    {{ curl -fsSL --connect-timeout 10 --max-time 60 --retry 3 -o "$tmp/install.sh" https://antigravity.google/cli/install.sh &&
      timeout 300 bash "$tmp/install.sh" --dir /usr/local/bin >/dev/null 2>&1; }} ||
      echo "Antigravity could not be installed" >&2
    rm -rf "$tmp"
  fi
fi
# turnoutd from the Hub, with the join token this guest is about to use.
target_dir="{GUEST_DIR}"
if [ -L "{GUEST_DIR}" ]; then target_dir="$(readlink -f "{GUEST_DIR}")"; fi
mkdir -p "$(dirname "$target_dir")"
rm -rf "${{target_dir}}.new" && mkdir -p "${{target_dir}}.new"
tarball="${{target_dir}}.tar"
rm -f "$tarball"
if ! curl -fsSL --connect-timeout 5 --max-time 60 --retry 3 --retry-delay 2 --retry-all-errors \
  -H "Authorization: Bearer $TURNOUT_JOIN_TOKEN" \
  -o "$tarball" "$TURNOUT_HUB_URL/api/v1/guest/turnoutd?arch=$(uname -m)"; then
  rm -f "$tarball"
  echo "failed to download turnoutd from $TURNOUT_HUB_URL (check Hub URL in Settings or sandbox backend, and host firewall rules)" >&2
  exit 1
fi
tar -xf "$tarball" -C "${{target_dir}}.new"
rm -f "$tarball"
rm -rf "$target_dir" && mv "${{target_dir}}.new" "$target_dir"
mkdir -p /usr/local/bin
ln -sf "{GUEST_DIR}/turnoutd" /usr/local/bin/turnoutd
if has git; then
  git config --file /root/.gitconfig user.name {name}
  git config --file /root/.gitconfig user.email {email}
fi
{start}"#,
        name = q(&guest.git_name),
        email = q(&guest.git_email),
        start = match start {
            GuestStart::Systemd =>
                "systemctl daemon-reload\nsystemctl enable --now turnoutd.service\n",
            GuestStart::Caller => "",
        },
    )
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
    fn kinds_and_built_in_ids() {
        let n = NodeId::new();
        assert!(SandboxBackendKind::Incus.supports_connected());
        assert!(!SandboxBackendKind::Incus.supports_built_in());
        assert!(SandboxBackendKind::Oci.supports_connected());
        assert!(SandboxBackendKind::Oci.supports_built_in());
        assert!(!SandboxBackendKind::Firecracker.supports_connected());
        assert!(SandboxBackendKind::Firecracker.supports_built_in());
        assert!("proxmox".parse::<SandboxBackendKind>().is_err());

        for kind in [SandboxBackendKind::Firecracker, SandboxBackendKind::Oci] {
            let id = built_in_id(n, kind);
            assert_eq!(parse_built_in_id(&id), Some((n, kind)));
        }
        assert_eq!(parse_built_in_id("0193abcd"), None);
        assert_eq!(
            serde_json::to_value(BackendFamily::BuiltIn).unwrap(),
            "built_in"
        );
    }

    #[test]
    fn incus_settings_default_to_vm() {
        let s: IncusSettings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(s.default_vm);
    }

    #[test]
    fn guest_env_refuses_unsafe_values() {
        let mut g = GuestBootstrap {
            hub_url: "http://10.0.0.1:7878/".into(),
            hub_endpoint_id: "f00d".into(),
            join_token: "tok_ABC-1".into(),
            name: "My Box".into(),
            git_name: "O'Brien".into(),
            git_email: "o@x".into(),
        };
        let env = g.env_file().unwrap();
        assert!(env.contains("TURNOUT_HUB_URL=http://10.0.0.1:7878\n"));
        assert!(env.contains("TURNOUT_NODE_NAME=my-box\n"));
        g.join_token = "abc\nExecStart=/bin/evil".into();
        assert!(g.env_file().is_err());
    }

    #[test]
    fn script_supports_fedora_bootc_fast_path_and_fallback() {
        let g = GuestBootstrap {
            hub_url: "http://h:1".into(),
            hub_endpoint_id: "e".into(),
            join_token: "t".into(),
            name: "n".into(),
            git_name: "O'Brien".into(),
            git_email: "o@x".into(),
        };
        let s = bootstrap_script(&g, GuestStart::Systemd);
        assert!(s.contains("/etc/turnout-sandbox-image"));
        assert!(s.contains("--connect-timeout 5"));
        assert!(
            s.find("Wait for DHCP").unwrap()
                < s.find("if [ ! -f /etc/turnout-sandbox-image ]").unwrap(),
            "DHCP wait must run before the pre-baked image fast-path check"
        );
        assert!(s.contains("has dnf"));
        assert!(s.contains("has apt-get"));
        assert!(s.contains("user.name 'O'\\''Brien'"));
        assert!(s.contains("api/v1/guest/turnoutd?arch=$(uname -m)"));
        assert!(s.ends_with("systemctl enable --now turnoutd.service\n"));
        assert!(!bootstrap_script(&g, GuestStart::Caller).contains("systemctl"));
        assert!(systemd_unit().contains("--host-sandboxes off"));
        assert!(systemd_unit().contains("/usr/local/cargo/bin"));
        assert!(systemd_unit().contains("/nix/var/nix/profiles/default/bin"));

        let syntax = std::process::Command::new("sh")
            .args(["-n", "-c", &s])
            .output()
            .unwrap();
        assert!(
            syntax.status.success(),
            "{}",
            String::from_utf8_lossy(&syntax.stderr)
        );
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
            parse_target("https://docker.lan:2376/"),
            Some(ForwardTarget::Tcp("docker.lan:2376".into()))
        );
        assert_eq!(
            parse_target("10.0.0.2:8443"),
            Some(ForwardTarget::Tcp("10.0.0.2:8443".into()))
        );
        assert_eq!(parse_target("incus.lan"), None);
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
