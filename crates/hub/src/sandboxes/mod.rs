//! Sandbox backends (`turnout_protocol::sandboxes`): where sandboxes are made.
//!
//! * [`SandboxBackend`] is all the scheduler sees: create, start, stop, destroy, status, probe.
//! * Connected backends (Incus [`incus`], Docker/Podman [`docker`]) are driven from here, over a
//!   [`route`]: directly, or through a computer that forwards the bytes.
//! * Built-in backends (Docker/Podman containers & krun/kata microVMs, Tart macOS VMs) run on a
//!   computer; `scheduler/sandboxes.rs` wraps them and merges Hub-stored overrides
//!   (`built_in_backend_settings`).
//! * Guests bootstrap the same way for every backend ([`guest`]).
//!
//! Connected backends live in `sandbox_backends` (`db::sandboxes`); their secrets are sealed
//! with `TURNOUT_SECRET_KEY` and never leave the Hub.

pub mod docker;
pub mod guest;
pub mod incus;
pub mod route;

use crate::{
    credentials,
    db::{self, sandboxes::BackendRow},
    error::{ApiErr, ApiResult},
    settings,
    state::AppState,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use turnout_protocol::{
    ids::NodeId,
    model::{IsolationTier, NodeStatus},
    sandboxes::{
        BackendRoute, BackendStatus, GuestBootstrap, IncusSettings, OciSettings,
        SandboxBackendKind, SandboxCapabilities, TartSettings, parse_target, secrets,
        validate_incus_extra_config,
    },
};

/// Why a backend can't be used right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub status: BackendStatus,
    pub reason: String,
}

impl Problem {
    pub fn misconfigured(reason: impl Into<String>) -> Self {
        Self {
            status: BackendStatus::Misconfigured,
            reason: reason.into(),
        }
    }
    pub fn unreachable(reason: impl Into<String>) -> Self {
        Self {
            status: BackendStatus::Unreachable,
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl From<Problem> for ApiErr {
    fn from(p: Problem) -> Self {
        match p.status {
            BackendStatus::RouteOffline => ApiErr::NodeOffline(p.reason),
            _ => ApiErr::Conflict(p.reason),
        }
    }
}

/// Per-provision Incus overrides merged from `.turnout.toml` (`[sandbox.incus]` / `[sandbox]`)
/// and Hub global sandbox defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncusOverrides {
    pub memory: Option<String>,
    pub disk_size: Option<String>,
    pub storage_pool: Option<String>,
    pub profile: Option<String>,
    pub project: Option<String>,
    pub cloud_init: Option<String>,
    pub secure_boot: Option<bool>,
    pub extra_config: BTreeMap<String, String>,
    pub default_vm_image: Option<String>,
    pub default_container_image: Option<String>,
}

/// What a backend needs to make one sandbox.
#[derive(Clone, Debug)]
pub struct CreateSpec {
    pub child: NodeId,
    pub name: String,
    pub template: Option<String>,
    /// `None`: let the backend choose its opinionated default (VM for Incus, container for OCI).
    pub vm: Option<bool>,
    pub guest: GuestBootstrap,
    pub cpus: Option<u32>,
    pub mem_mib: Option<u32>,
    pub network: Option<String>,
    /// Optional explicit OCI runtime override (e.g. `"krun"`, `"kata"`).
    pub runtime: Option<String>,
    /// Optional Incus-specific overrides (`.turnout.toml` + Hub global defaults).
    pub incus: IncusOverrides,
}

#[async_trait::async_trait]
pub trait SandboxBackend: Send + Sync {
    fn kind(&self) -> SandboxBackendKind;
    /// Does it answer, and what can it make?
    async fn probe(&self) -> Result<SandboxCapabilities, Problem>;
    /// Create and start the sandbox, and set it up so its `turnoutd` joins. Returns the
    /// instance id. Leaves nothing behind when it fails.
    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String>;
    async fn start(&self, instance: &str) -> anyhow::Result<()>;
    async fn stop(&self, instance: &str) -> anyhow::Result<()>;
    async fn destroy(&self, instance: &str) -> anyhow::Result<()>;
    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus>;
}

/// Secret names a kind accepts.
pub fn secret_names(kind: SandboxBackendKind) -> &'static [&'static str] {
    match kind {
        SandboxBackendKind::Incus | SandboxBackendKind::Oci => {
            &[secrets::INCUS_CLIENT_CERT, secrets::INCUS_CLIENT_KEY]
        }
        SandboxBackendKind::Tart => &[],
    }
}

/// Settings of a kind, checked and normalized (for connected or built-in backends).
pub fn normalize_settings(
    kind: SandboxBackendKind,
    v: serde_json::Value,
) -> ApiResult<serde_json::Value> {
    let v = if v.is_null() {
        serde_json::json!({})
    } else {
        v
    };
    let bad = |e: serde_json::Error| ApiErr::BadRequest(format!("settings: {e}"));
    match kind {
        SandboxBackendKind::Incus => {
            let mut s = serde_json::from_value::<IncusSettings>(v).map_err(bad)?;
            validate_incus_extra_config(&s.extra_config).map_err(ApiErr::BadRequest)?;
            s.storage_pool = s
                .storage_pool
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty());
            s.cloud_init = s.cloud_init.filter(|c| !c.trim().is_empty());
            if let Some(ci) = &s.cloud_init {
                if ci.len() > 65_536 {
                    return Err(ApiErr::BadRequest(
                        "cloud_init must be 65536 bytes or fewer".into(),
                    ));
                }
                if ci.bytes().any(|b| b == 0) {
                    return Err(ApiErr::BadRequest(
                        "cloud_init must not contain NUL bytes".into(),
                    ));
                }
            }
            serde_json::to_value(s)
        }
        SandboxBackendKind::Oci => {
            let mut s = serde_json::from_value::<OciSettings>(v).map_err(bad)?;
            if let Some(n) = s
                .network
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                && (n == "host" || n == "none" || n.contains(':'))
            {
                return Err(ApiErr::BadRequest(format!(
                    "network `{n}` is not allowed: sandboxes need their own network"
                )));
            }
            s.runtime = s
                .runtime
                .map(|r| r.trim().to_owned())
                .filter(|r| !r.is_empty());
            if let Some(rt) = &s.runtime
                && rt
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            {
                return Err(ApiErr::BadRequest(format!(
                    "runtime `{rt}` contains invalid characters"
                )));
            }
            serde_json::to_value(s)
        }
        SandboxBackendKind::Tart => {
            serde_json::to_value(serde_json::from_value::<TartSettings>(v).map_err(bad)?)
        }
    }
    .map_err(|e| ApiErr::Internal(e.into()))
}

/// A route must go through a computer, to a target that makes sense.
pub async fn check_route(state: &AppState, route: &BackendRoute) -> ApiResult<()> {
    if let BackendRoute::ViaNode { node_id, target } = route {
        let n = db::nodes::get(&state.db, *node_id)
            .await?
            .ok_or_else(|| ApiErr::BadRequest(format!("no node {node_id}")))?;
        if n.isolation_tier == IsolationTier::Sandboxed {
            return Err(ApiErr::BadRequest(
                "a sandbox can't be a route; pick a computer".into(),
            ));
        }
        if parse_target(target).is_none() {
            return Err(ApiErr::BadRequest(format!(
                "`{target}` is neither host:port nor a socket path"
            )));
        }
    }
    Ok(())
}

fn aad(id: &str) -> Vec<u8> {
    format!("turnout/sandbox_backend/v1/{id}").into_bytes()
}

pub fn seal_secrets(
    state: &AppState,
    id: &str,
    values: &BTreeMap<String, String>,
) -> ApiResult<Option<Vec<u8>>> {
    if values.is_empty() {
        return Ok(None);
    }
    let json = serde_json::to_vec(values).map_err(|e| ApiErr::Internal(e.into()))?;
    credentials::key(state)?
        .seal(&aad(id), &json)
        .map(Some)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))
}

pub fn open_secrets(
    state: &AppState,
    row: &BackendRow,
) -> Result<BTreeMap<String, String>, Problem> {
    let Some(sealed) = &row.sealed_secrets else {
        return Ok(BTreeMap::new());
    };
    let key = credentials::key(state).map_err(|e| Problem::misconfigured(e.to_string()))?;
    let plain = key.open(&aad(&row.id), sealed).map_err(|e| {
        Problem::misconfigured(format!(
            "its secrets can't be decrypted ({e}); was TURNOUT_SECRET_KEY changed? Enter them again"
        ))
    })?;
    serde_json::from_slice(&plain).map_err(|e| Problem::misconfigured(e.to_string()))
}

/// The Hub's address for guests of this backend.
///
/// Precedence:
/// 1. Per-backend `hub_url` override
/// 2. Global Hub setting `hub_guest_url` (Settings → Hub)
/// 3. `TURNOUT_HUB_GUEST_URL` env / `hub.toml`
/// 4. `http://<hub_http_addr>` (for local OCI containers, loopback is also accepted because the
///    container runtime rewrites it to `host.containers.internal` / `host.docker.internal`).
pub async fn guest_url(
    state: &AppState,
    backend_hub_url: Option<&str>,
    allow_loopback: bool,
) -> Result<String, Problem> {
    let global = settings::hub_guest_url(state).await;
    if let Some(u) = backend_hub_url
        .or(global.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Ok(u.trim_end_matches('/').to_owned());
    }
    let addr: Option<std::net::SocketAddr> = state.config.hub_http_addr.parse().ok();
    match addr {
        Some(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => Ok(format!("http://{a}")),
        Some(a) if allow_loopback && a.ip().is_loopback() => Ok(format!("http://{a}")),
        Some(a) if allow_loopback && a.ip().is_unspecified() => {
            Ok(format!("http://127.0.0.1:{}", a.port()))
        }
        _ => Err(Problem::misconfigured(format!(
            "sandboxes can't reach the Hub at {}: set the Sandbox Hub URL in Settings → Hub \
             (or this backend's hub_url, or TURNOUT_HUB_GUEST_URL)",
            state.config.hub_http_addr
        ))),
    }
}

/// Open a connected (Hub-driven) backend.
pub fn open_configured(
    state: &AppState,
    row: &BackendRow,
) -> Result<Arc<dyn SandboxBackend>, Problem> {
    let secrets = open_secrets(state, row)?;
    Ok(match row.kind {
        SandboxBackendKind::Incus => {
            let s: IncusSettings = serde_json::from_value(row.settings.clone())
                .map_err(|e| Problem::misconfigured(format!("settings: {e}")))?;
            Arc::new(incus::Incus::new(
                state.clone(),
                row.route.clone(),
                s,
                secrets,
            ))
        }
        SandboxBackendKind::Oci => {
            let s: OciSettings = serde_json::from_value(row.settings.clone())
                .map_err(|e| Problem::misconfigured(format!("settings: {e}")))?;
            Arc::new(docker::Docker::new(
                state.clone(),
                row.route.clone(),
                s,
                secrets,
            ))
        }
        k => {
            return Err(Problem::misconfigured(format!(
                "{} isn't driven by the Hub",
                k.label()
            )));
        }
    })
}

/// The `hub_url` setting inside any settings JSON object.
pub fn hub_url_from_settings(settings: &serde_json::Value) -> Option<String> {
    settings
        .get("hub_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Probes: remembered for a while, so listing backends stays quick.
// ---------------------------------------------------------------------------

type Probe = Result<SandboxCapabilities, Problem>;
static PROBES: Mutex<Option<HashMap<String, (Instant, Probe)>>> = Mutex::new(None);
const PROBE_TTL: Duration = Duration::from_secs(30);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

pub fn forget_probe(id: &str) {
    if let Some(m) = PROBES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(id);
    }
}

pub fn forget_all_probes() {
    *PROBES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn cached_probe(id: &str) -> Option<Probe> {
    PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(id)
        .filter(|(at, _)| at.elapsed() < PROBE_TTL)
        .map(|(_, p)| p.clone())
}

pub async fn probe(id: &str, backend: &dyn SandboxBackend) -> Probe {
    let p = match tokio::time::timeout(PROBE_TIMEOUT, backend.probe()).await {
        Ok(p) => p,
        Err(_) => Err(Problem::unreachable(format!(
            "no answer within {}s",
            PROBE_TIMEOUT.as_secs()
        ))),
    };
    PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(id.to_owned(), (Instant::now(), p.clone()));
    p
}

/// Targets a node forwards to (`Welcome.forward_targets`). Sandboxes route nothing.
pub async fn forward_targets(state: &AppState, node: NodeId) -> ApiResult<Vec<String>> {
    if let Some(n) = db::nodes::get(&state.db, node).await?
        && n.isolation_tier == IsolationTier::Sandboxed
    {
        return Ok(Vec::new());
    }
    let Some(owner) = db::nodes::owner_of(&state.db, node).await? else {
        return Ok(Vec::new());
    };
    let mut out: Vec<String> = db::sandboxes::list_for_user(&state.db, owner)
        .await?
        .into_iter()
        .filter_map(|b| match b.route {
            BackendRoute::ViaNode { node_id, target } if node_id == node => Some(target),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}
