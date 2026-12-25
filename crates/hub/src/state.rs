//! Shared Hub state and the W2 <-> W3 seam. **Frozen contract** during Phase 2: changing a
//! signature here requires updating both workstreams (and AGENTS.md).
//!
//! * W3 (`transport`) owns connections and calls [`DaemonHandler`] for every inbound
//!   daemon message.
//! * W2 (`scheduler`) implements [`DaemonHandler`] and drives nodes through
//!   [`crate::transport::NodeRegistry`].

use crate::{
    branches::Branches, config::HubConfig, git::RepoStore, live::Live, transport::NodeRegistry,
};
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::broadcast;
use turnout_cas::BlobStore;
use turnout_protocol::{
    events::ServerEvent,
    ids::NodeId,
    rpc::{DaemonEvent, DaemonRequest, Hello, HubResponse, RpcResult, Welcome},
};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<HubConfig>,
    pub db: SqlitePool,
    /// Fan-out to `/api/v1/ws` subscribers. Send errors (no subscribers) are fine to ignore.
    pub events: broadcast::Sender<ServerEvent>,
    /// Connected daemons (W3).
    pub nodes: NodeRegistry,
    /// Bare Git mirrors (W3).
    pub repos: RepoStore,
    /// Authoritative BLAKE3 CAS vault (`<data_dir>/vault`).
    pub vault: BlobStore,
    /// Branch bookkeeping that needn't survive a restart.
    pub branches: Branches,
    /// What agents are writing right now.
    pub live: Live,
    /// What each chat's browser shows (`docs/Browser.md`).
    pub browsers: crate::browser::Browsers,
    /// What each chat's screen shows (`docs/Computer_Use.md`).
    pub desktops: crate::desktop::Desktops,
    /// What listens on each chat's ports; also the ports tunnels may reach.
    pub ports: crate::ports::Ports,
    /// The commands running on nodes, with their output (`docs/Applications.md`).
    pub apps: crate::apps::Apps,
    /// The terminals on nodes (`protocol/src/terminals.rs`).
    pub terminals: crate::terminals::Terminals,
    /// Pages agents make, and their backends (`docs/Dashboards.md`).
    pub dashboards: crate::dashboards::Dashboards,
    /// Native opt-in Code Graph per project (`<data_dir>/codegraph/<project_id>.db`).
    pub codegraph: crate::codegraph::CodeGraph,
}

impl AppState {
    pub fn emit(&self, ev: ServerEvent) {
        let _ = self.events.send(ev);
    }
}

/// Implemented by W2 (`scheduler::Scheduler`), called by W3 (`transport`).
#[async_trait::async_trait]
pub trait DaemonHandler: Send + Sync + 'static {
    /// Handshake. Validate `join_token` (table `join_tokens`) or known `node_id` +
    /// `endpoint_id`, upsert the `nodes` row (status `online`), return `Welcome`.
    /// `Err(reason)` -> transport sends `HubToDaemon::Rejected` and closes.
    async fn node_connected(&self, hello: Hello, endpoint_id: String) -> Result<Welcome, String>;

    /// Connection lost: mark node `offline`, keep leases (offline mode / epochs).
    async fn node_disconnected(&self, node_id: NodeId);

    async fn on_event(&self, node_id: NodeId, event: DaemonEvent);

    async fn on_request(&self, node_id: NodeId, request: DaemonRequest) -> RpcResult<HubResponse>;
}
