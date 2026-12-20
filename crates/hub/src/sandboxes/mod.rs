//! Sandbox backends (`turnout_protocol::sandboxes`): where sandboxes are made.
//!
//! * [`SandboxBackend`] is all the scheduler sees: create, destroy, status, probe.
//! * Connected backends (Incus [`incus`], Proxmox [`proxmox`]) are driven from here, over a
//!   [`route`]: directly, or through a computer that forwards the bytes.
//! * Built-in backends (Firecracker, OCI containers) run on a computer; `scheduler/sandboxes.rs`
//!   wraps them.
//! * Guests bootstrap the same way for every backend ([`guest`]).
//!
//! Connected backends live in `sandbox_backends` (`db::sandboxes`); their secrets are sealed
//! with `TURNOUT_SECRET_KEY` and never leave the Hub.

pub mod guest;
pub mod incus;
pub mod proxmox;
pub mod route;

use crate::{
    credentials,
    db::{self, sandboxes::BackendRow},
    error::{ApiErr, ApiResult},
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
        BackendRoute, BackendStatus, GuestBootstrap, IncusSettings, ProxmoxSettings,
        SandboxBackendKind, SandboxCapabilities, parse_target, secrets,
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

/// What a backend needs to make one sandbox.
#[derive(Clone, Debug)]
pub struct CreateSpec {
    pub child: NodeId,
    pub name: String,
    pub template: Option<String>,
    pub vm: bool,
    pub guest: GuestBootstrap,
}

#[async_trait::async_trait]
pub trait SandboxBackend: Send + Sync {
    fn kind(&self) -> SandboxBackendKind;
    /// Does it answer, and what can it make?
    async fn probe(&self) -> Result<SandboxCapabilities, Problem>;
    /// Create and start the sandbox, and set it up so its `turnoutd` joins. Returns the
    /// instance id. Leaves nothing behind when it fails.
    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String>;
    async fn destroy(&self, instance: &str) -> anyhow::Result<()>;
    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus>;
}

/// Secret names a kind accepts.
pub fn secret_names(kind: SandboxBackendKind) -> &'static [&'static str] {
    match kind {
        SandboxBackendKind::Incus => &[secrets::INCUS_CLIENT_CERT, secrets::INCUS_CLIENT_KEY],
        SandboxBackendKind::Proxmox => &[secrets::PROXMOX_TOKEN_SECRET],
        _ => &[],
    }
}

/// Settings of a kind, checked and normalized.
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
            serde_json::to_value(serde_json::from_value::<IncusSettings>(v).map_err(bad)?)
        }
        SandboxBackendKind::Proxmox => {
            serde_json::to_value(serde_json::from_value::<ProxmoxSettings>(v).map_err(bad)?)
        }
        k => {
            return Err(ApiErr::BadRequest(format!(
                "{} is built in: it comes from the node, it isn't configured here",
                k.label()
            )));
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
pub fn guest_url(state: &AppState, backend_hub_url: Option<&str>) -> Result<String, Problem> {
    if let Some(u) = backend_hub_url
        .or(state.config.hub_guest_url.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Ok(u.trim_end_matches('/').to_owned());
    }
    let addr: Option<std::net::SocketAddr> = state.config.hub_http_addr.parse().ok();
    match addr {
        Some(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => Ok(format!("http://{a}")),
        _ => Err(Problem::misconfigured(format!(
            "sandboxes can't reach the Hub at {}: set TURNOUT_HUB_GUEST_URL (or the backend's \
             hub_url) to the Hub's address as guests see it",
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
        SandboxBackendKind::Proxmox => {
            let s: ProxmoxSettings = serde_json::from_value(row.settings.clone())
                .map_err(|e| Problem::misconfigured(format!("settings: {e}")))?;
            Arc::new(proxmox::Proxmox::new(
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

/// The `hub_url` setting of a configured backend.
pub fn backend_hub_url(row: &BackendRow) -> Option<String> {
    row.settings
        .get("hub_url")
        .and_then(|v| v.as_str())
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
    let mut out: Vec<String> = db::sandboxes::list(&state.db)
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
