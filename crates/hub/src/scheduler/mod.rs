//! Two-layer scheduler (blueprint §6) + `DaemonHandler` implementation. OWNER: W2.
//!
//! * Layer 1 — logical DAG over `block_dependencies` (`require_approval` gates).
//! * Layer 2 — `(project_id, branch)` leases: same branch + same node -> parallel
//!   (`active_count`); same branch + different node -> FIFO `lease_queue`; lease transfer
//!   via `HubRequest::FlushAndRelease`; Force Unlock bumps `lease_epoch` and sends
//!   `HubRequest::RevokeLease`.
//! * Offline reconciliation (`DaemonRequest::ReconcileOffline`) incl. quarantine branches
//!   `<branch>-offline-<node>` + Agent-Managed Merge block.

use crate::state::{AppState, DaemonHandler};
use turnout_protocol::{
    ids::NodeId,
    rpc::{
        DaemonEvent, DaemonRequest, Hello, HubResponse, RpcError, RpcResult, Welcome,
        rpc_error_codes,
    },
};

pub struct Scheduler {
    pub state: AppState,
}

impl Scheduler {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl DaemonHandler for Scheduler {
    async fn node_connected(&self, hello: Hello, endpoint_id: String) -> Result<Welcome, String> {
        let _ = (hello, endpoint_id);
        Err("TODO(W2): node handshake not implemented".into())
    }

    async fn node_disconnected(&self, node_id: NodeId) {
        tracing::info!(%node_id, "node disconnected (TODO W2)");
    }

    async fn on_event(&self, node_id: NodeId, event: DaemonEvent) {
        tracing::debug!(%node_id, ?event, "daemon event (TODO W2)");
    }

    async fn on_request(&self, node_id: NodeId, request: DaemonRequest) -> RpcResult<HubResponse> {
        let _ = (node_id, request);
        Err(RpcError {
            code: rpc_error_codes::UNSUPPORTED.into(),
            message: "TODO(W2)".into(),
        })
    }
}

/// Periodic work: dispatch runnable blocks, lease queue promotion, node liveness.
pub async fn spawn_background(state: AppState) {
    let _ = state;
}
