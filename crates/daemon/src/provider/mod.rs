//! `provider` role (blueprint §3): `ComputeProvider` over local/LAN hypervisors.
//! OWNER: W1. The trait + `ProvisionSpec` + `detect` signature are a contract with W4
//! (`hub_client` dispatches `HubRequest::Provision` / `ProviderOp` here).

pub mod firecracker;
pub mod incus;
pub mod proxmox;

use crate::config::DaemonConfig;
use std::sync::Arc;
use turnout_protocol::{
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
    /// Create + start the guest. Returns the provider instance id (`nodes.provider_instance`).
    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String>;
    async fn start(&self, instance: &str) -> anyhow::Result<()>;
    async fn stop(&self, instance: &str) -> anyhow::Result<()>;
    async fn destroy(&self, instance: &str) -> anyhow::Result<()>;
    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus>;
}

/// Detect available providers on this host (Incus socket, Proxmox API/`pvesh`, `/dev/kvm`
/// + firecracker/jailer). Returns empty when `cfg.no_provider`.
pub async fn detect(cfg: &DaemonConfig) -> Vec<Arc<dyn ComputeProvider>> {
    if cfg.no_provider {
        return Vec::new();
    }
    let mut out: Vec<Arc<dyn ComputeProvider>> = Vec::new();
    let (incus, proxmox, fc) = tokio::join!(
        incus::IncusProvider::detect(),
        proxmox::ProxmoxProvider::detect(),
        firecracker::FirecrackerProvider::detect(&cfg.home),
    );
    if let Some(p) = incus {
        out.push(Arc::new(p));
    }
    if let Some(p) = proxmox {
        out.push(Arc::new(p));
    }
    if let Some(p) = fc {
        out.push(Arc::new(p));
    }
    for p in &out {
        tracing::info!(kind = %p.kind(), detail = ?p.capability().detail, "compute provider detected");
    }
    out
}
