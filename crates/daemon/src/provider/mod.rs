//! `provider` role (blueprint §3): `ComputeProvider` over local/LAN hypervisors.
//! OWNER: W1. The trait + `ProvisionSpec` + `detect` signature are a contract with W4
//! (`hub_client` dispatches `HubRequest::Provision` / `ProviderOp` here).

pub mod firecracker;
pub mod incus;
pub mod proxmox;

use crate::config::DaemonConfig;
use std::sync::Arc;
use turnout_protocol::{
    api::ProviderDiagnostic,
    ids::NodeId,
    model::{NodeStatus, ProviderCapability, ProviderKind},
};

/// Input for [`ComputeProvider::provision`]. The guest must boot `turnoutd --no-provider
/// --isolation-tier sandboxed --hub <hub_endpoint_id> --join-token <join_token>`
/// (via cloud-init / MMDS / Incus `user.*` config).
#[derive(Clone, Debug)]
pub struct ProvisionSpec {
    pub child_node_id: NodeId,
    pub name: String,
    pub template: Option<String>,
    pub join_token: String,
    pub hub_endpoint_id: String,
}

#[async_trait::async_trait]
pub trait ComputeProvider: Send + Sync + 'static {
    fn kind(&self) -> ProviderKind;
    fn capability(&self) -> ProviderCapability;
    /// Can this provider create virtual machines (own kernel), as opposed to containers?
    fn supports_vms(&self) -> bool {
        true
    }
    /// Create + start the guest. Returns the provider instance id (`nodes.provider_instance`).
    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String>;
    async fn start(&self, instance: &str) -> anyhow::Result<()>;
    async fn stop(&self, instance: &str) -> anyhow::Result<()>;
    async fn destroy(&self, instance: &str) -> anyhow::Result<()>;
    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus>;
}

/// Why a provider can't be used on this node, in words a user can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: String,
    pub hint: String,
    /// Something is installed/configured but doesn't work (worth a warning in the log).
    pub broken: bool,
}

impl Unavailable {
    pub fn absent(reason: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            hint: hint.into(),
            broken: false,
        }
    }
    pub fn broken(reason: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            broken: true,
            ..Self::absent(reason, hint)
        }
    }
}

/// Outcome of probing every provider once at startup.
#[derive(Default)]
pub struct Detected {
    pub providers: Vec<Arc<dyn ComputeProvider>>,
    /// One entry per provider kind, available or not (`HubRequest::ProviderDiagnostics`).
    pub diagnostics: Vec<ProviderDiagnostic>,
}

/// Detect available providers on this host (Incus socket, Proxmox API/`pvesh`, `/dev/kvm`
/// + firecracker/jailer). Probes nothing and finds nothing when `cfg.no_provider`.
pub async fn detect(cfg: &DaemonConfig) -> Detected {
    if cfg.no_provider {
        let off = |kind| ProviderDiagnostic {
            kind,
            available: false,
            vms: false,
            detail: "Launching sandboxes is turned off on this node".into(),
            hint: Some(
                "Turn it on under Settings, This computer, or start turnoutd without \
                 --no-provider."
                    .into(),
            ),
        };
        return Detected {
            providers: Vec::new(),
            diagnostics: [
                ProviderKind::Incus,
                ProviderKind::Firecracker,
                ProviderKind::Proxmox,
            ]
            .map(off)
            .into(),
        };
    }
    let state_dir = cfg.state_dir();
    let (incus, proxmox, fc) = tokio::join!(
        incus::IncusProvider::detect(),
        proxmox::ProxmoxProvider::detect(),
        firecracker::FirecrackerProvider::detect(&state_dir),
    );
    let mut out = Detected::default();
    out.record(ProviderKind::Incus, incus);
    out.record(ProviderKind::Firecracker, fc);
    out.record(ProviderKind::Proxmox, proxmox);
    out
}

impl Detected {
    fn record<P: ComputeProvider>(&mut self, kind: ProviderKind, found: Result<P, Unavailable>) {
        self.diagnostics.push(match found {
            Ok(p) => {
                let cap = p.capability();
                tracing::info!(%kind, detail = ?cap.detail, vms = p.supports_vms(),
                    "compute provider detected");
                let d = ProviderDiagnostic {
                    kind,
                    available: true,
                    vms: p.supports_vms(),
                    detail: cap.detail.unwrap_or_default(),
                    hint: None,
                };
                self.providers.push(Arc::new(p));
                d
            }
            Err(u) => {
                if u.broken {
                    tracing::warn!(%kind, reason = %u.reason, "compute provider not usable");
                } else {
                    tracing::debug!(%kind, reason = %u.reason, "compute provider not present");
                }
                ProviderDiagnostic {
                    kind,
                    available: false,
                    vms: false,
                    detail: u.reason,
                    hint: Some(u.hint),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn switched_off_says_so() {
        let mut cfg = DaemonConfig::for_home("/tmp/x");
        cfg.no_provider = true;
        let d = detect(&cfg).await;
        assert!(d.providers.is_empty());
        assert_eq!(d.diagnostics.len(), 3);
        assert!(
            d.diagnostics
                .iter()
                .all(|d| !d.available && d.detail.contains("turned off"))
        );
    }
}
