//! `executor` role: the **built-in** sandbox backends this computer runs itself (OCI containers
//! with Podman or Docker, Firecracker microVMs). Connected backends (Incus, remote Docker/Podman)
//! are driven by the Hub (`hub/src/sandboxes/`); a node only forwards bytes to them when it is a
//! route (`StreamHeader::Forward`, [`forward`]).

pub mod firecracker;
pub mod forward;
pub mod oci;
pub mod tart;
pub mod uds;

use crate::config::DaemonConfig;
use std::sync::Arc;
use turnout_protocol::{
    ids::NodeId,
    model::NodeStatus,
    sandboxes::{BuiltInCapability, GuestBootstrap, SandboxBackendKind, SandboxCapabilities},
};

/// Input for [`Executor::provision`]. The guest's `turnoutd` joins with `guest`.
#[derive(Clone, Debug)]
pub struct ProvisionSpec {
    pub child_node_id: NodeId,
    pub name: String,
    pub template: Option<String>,
    pub vm: bool,
    pub guest: GuestBootstrap,
    pub cpus: Option<u32>,
    pub mem_mib: Option<u32>,
    pub network: Option<String>,
}

#[async_trait::async_trait]
pub trait Executor: Send + Sync + 'static {
    fn kind(&self) -> SandboxBackendKind;
    fn capabilities(&self) -> SandboxCapabilities;
    /// Where it was found (binary path, …).
    fn detail(&self) -> String;
    /// Create + start the guest. Returns the instance id (`nodes.provider_instance`).
    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String>;
    async fn start(&self, instance: &str) -> anyhow::Result<()>;
    async fn stop(&self, instance: &str) -> anyhow::Result<()>;
    async fn destroy(&self, instance: &str) -> anyhow::Result<()>;
    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus>;
}

/// Why a built-in backend can't be used on this node, in words a user can act on.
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

/// Outcome of probing every executor once at startup.
#[derive(Default)]
pub struct Detected {
    pub executors: Vec<Arc<dyn Executor>>,
    /// One entry per executor kind, available or not (advertised in `NodeCapabilities`).
    pub capabilities: Vec<BuiltInCapability>,
}

/// Detect the built-in backends on this host. Probes nothing and finds nothing with `host_sandboxes` off
/// (and on sandboxes, which never run sandboxes).
pub async fn detect(cfg: &DaemonConfig) -> Detected {
    if !cfg.host_sandboxes {
        return Detected::default();
    }
    let mut out = Detected::default();
    out.record(
        SandboxBackendKind::Firecracker,
        firecracker::FirecrackerProvider::detect(&cfg.state_dir()).await,
    );
    out.record(SandboxBackendKind::Oci, oci::OciProvider::detect().await);
    #[cfg(target_os = "macos")]
    out.record(
        SandboxBackendKind::Tart,
        tart::TartProvider::detect(&cfg.state_dir()).await,
    );
    out
}

impl Detected {
    fn record<P: Executor>(&mut self, kind: SandboxBackendKind, found: Result<P, Unavailable>) {
        self.capabilities.push(match found {
            Ok(p) => {
                tracing::info!(%kind, detail = %p.detail(), "built-in sandboxes available");
                let c = BuiltInCapability {
                    kind,
                    available: true,
                    capabilities: p.capabilities(),
                    detail: p.detail(),
                    hint: None,
                };
                self.executors.push(Arc::new(p));
                c
            }
            Err(u) => {
                if u.broken {
                    tracing::warn!(%kind, reason = %u.reason, "built-in sandboxes not usable");
                } else {
                    tracing::debug!(%kind, reason = %u.reason, "built-in sandboxes not present");
                }
                BuiltInCapability {
                    kind,
                    available: false,
                    capabilities: SandboxCapabilities::default(),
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
    async fn switched_off_finds_nothing() {
        let mut cfg = DaemonConfig::for_home("/tmp/x");
        cfg.host_sandboxes = false;
        let d = detect(&cfg).await;
        assert!(d.executors.is_empty() && d.capabilities.is_empty());
    }
}
