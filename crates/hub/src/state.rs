//! Shared Hub state and the W2 <-> W3 seam.
//!
//! * W3 (`transport`) owns connections and calls [`DaemonHandler`] for every inbound
//!   daemon message.
//! * W2 (`scheduler`) implements [`DaemonHandler`] and drives nodes through
//!   [`crate::transport::NodeRegistry`].

use crate::{
    branches::Branches, config::HubConfig, db, git::RepoStore, live::Live, oidc::OidcRuntime,
    transport::NodeRegistry,
};
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use tokio::sync::broadcast;
use turnout_cas::BlobStore;
use turnout_protocol::{
    events::ServerEvent,
    ids::{BlockId, NodeId, ProjectId, UserId},
    rpc::{DaemonEvent, DaemonRequest, Hello, HubResponse, RpcResult, Welcome},
};

/// A broadcast item on `AppState::events`, tagged with its target user so `/api/v1/ws` never
/// leaks one user's events to another.
#[derive(Clone, Debug)]
pub enum ScopedEvent {
    /// `owner_user_id: Some(uid)` delivers only to `uid`; `None` delivers to every connected user.
    Event {
        owner_user_id: Option<UserId>,
        event: Box<ServerEvent>,
    },
    /// Immediately close all active WebSocket connections belonging to this user.
    DisconnectUser(UserId),
}

impl ScopedEvent {
    pub fn event(&self) -> Option<&ServerEvent> {
        match self {
            Self::Event { event, .. } => Some(event.as_ref()),
            Self::DisconnectUser(_) => None,
        }
    }
}

#[derive(Default)]
struct OwnershipCache {
    projects: HashMap<ProjectId, UserId>,
    blocks: HashMap<BlockId, UserId>,
    nodes: HashMap<NodeId, UserId>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<HubConfig>,
    pub db: SqlitePool,
    /// User-scoped fan-out to `/api/v1/ws` subscribers.
    pub events: broadcast::Sender<ScopedEvent>,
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
    /// Chat-scoped ad-hoc background commands (`bg_start`…).
    pub bg: crate::bg::BgRegistry,
    /// The commands running on nodes, with their output (`docs/Applications.md`).
    pub apps: crate::apps::Apps,
    /// The terminals on nodes (`protocol/src/terminals.rs`).
    pub terminals: crate::terminals::Terminals,
    /// Pages agents make, and their backends (`docs/Dashboards.md`).
    pub dashboards: crate::dashboards::Dashboards,
    /// OIDC discovery/JWKS cache + in-memory single-use auth states.
    pub oidc: OidcRuntime,
    /// In-memory Streamable HTTP MCP sessions served at `/mcp`.
    pub mcp: crate::mcp::McpSessions,
    /// Native opt-in Code Graph per project (`<data_dir>/codegraph/<project_id>.db`).
    pub codegraph: crate::codegraph::CodeGraph,
    /// In-flight deduplication and backoff state for commit-level CI polling.
    pub commit_ci: crate::forge::sync::CommitCiTracker,
    /// Per-user short-TTL cache of harness usage snapshots (`GET /api/v1/usage`).
    pub usage: crate::usage::UsageCache,
    /// Lightweight owner lookup cache for hot-path event scoping.
    owners: Arc<RwLock<OwnershipCache>>,
}

impl AppState {
    /// Build a new `AppState` with empty runtime caches (used by `hub::run` and tests).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: Arc<HubConfig>,
        db: SqlitePool,
        events: broadcast::Sender<ScopedEvent>,
        nodes: NodeRegistry,
        repos: RepoStore,
        vault: BlobStore,
        dashboards: crate::dashboards::Dashboards,
    ) -> Self {
        let codegraph = crate::codegraph::CodeGraph::new(config.hub_data_dir.join("codegraph"));
        Self {
            config,
            db,
            events,
            nodes,
            repos,
            vault,
            branches: Default::default(),
            live: Default::default(),
            browsers: Default::default(),
            desktops: Default::default(),
            ports: Default::default(),
            bg: Default::default(),
            apps: Default::default(),
            terminals: Default::default(),
            dashboards,
            oidc: OidcRuntime::new(),
            mcp: crate::mcp::McpSessions::new(),
            codegraph,
            commit_ci: Default::default(),
            usage: Default::default(),
            owners: Default::default(),
        }
    }

    /// Emit a `ServerEvent` strictly to `owner`.
    pub fn emit_to(&self, owner: UserId, event: ServerEvent) {
        let _ = self.events.send(ScopedEvent::Event {
            owner_user_id: Some(owner),
            event: Box::new(event),
        });
    }

    /// Emit a `ServerEvent` if `owner` is known; silently drops if unowned (never leaks globally).
    pub fn emit_opt(&self, owner: Option<UserId>, event: ServerEvent) {
        if let Some(uid) = owner {
            self.emit_to(uid, event);
        }
    }

    /// Emit a hub-global event to all connected users.
    pub fn emit_global(&self, event: ServerEvent) {
        let _ = self.events.send(ScopedEvent::Event {
            owner_user_id: None,
            event: Box::new(event),
        });
    }

    /// Close all active WebSocket connections for `user_id` (e.g. on disable/delete).
    pub fn disconnect_user(&self, user_id: UserId) {
        let _ = self.events.send(ScopedEvent::DisconnectUser(user_id));
    }

    pub fn remember_project_owner(&self, id: ProjectId, owner: UserId) {
        self.owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .projects
            .insert(id, owner);
        self.repos.set_project_owner(id, owner);
    }

    pub fn forget_project_owner(&self, id: ProjectId) {
        self.owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .projects
            .remove(&id);
        self.repos.forget_project_owner(id);
    }

    pub fn remember_block_owner(&self, id: BlockId, owner: UserId) {
        self.owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .blocks
            .insert(id, owner);
    }

    pub fn remember_node_owner(&self, id: NodeId, owner: UserId) {
        self.owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .insert(id, owner);
    }

    pub fn forget_node_owner(&self, id: NodeId) {
        self.owners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .remove(&id);
    }

    pub async fn project_owner(&self, id: ProjectId) -> Option<UserId> {
        if let Some(u) = self
            .owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .projects
            .get(&id)
            .copied()
        {
            return Some(u);
        }
        let u = db::projects::owner_of(&self.db, id).await.ok().flatten()?;
        self.remember_project_owner(id, u);
        Some(u)
    }

    pub async fn block_owner(&self, id: BlockId) -> Option<UserId> {
        if let Some(u) = self
            .owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .blocks
            .get(&id)
            .copied()
        {
            return Some(u);
        }
        let u = db::blocks::owner_of(&self.db, id).await.ok().flatten()?;
        self.remember_block_owner(id, u);
        Some(u)
    }

    pub async fn node_owner(&self, id: NodeId) -> Option<UserId> {
        if let Some(u) = self
            .owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .get(&id)
            .copied()
        {
            return Some(u);
        }
        let u = db::nodes::owner_of(&self.db, id).await.ok().flatten()?;
        self.remember_node_owner(id, u);
        Some(u)
    }

    pub fn cached_project_owner(&self, id: ProjectId) -> Option<UserId> {
        self.owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .projects
            .get(&id)
            .copied()
    }

    pub fn cached_block_owner(&self, id: BlockId) -> Option<UserId> {
        self.owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .blocks
            .get(&id)
            .copied()
    }

    pub fn cached_node_owner(&self, id: NodeId) -> Option<UserId> {
        self.owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .get(&id)
            .copied()
    }

    pub async fn emit_for_project(&self, project_id: ProjectId, event: ServerEvent) {
        self.emit_opt(self.project_owner(project_id).await, event);
    }

    pub async fn emit_for_block(&self, block_id: BlockId, event: ServerEvent) {
        self.emit_opt(self.block_owner(block_id).await, event);
    }

    pub async fn emit_for_node(&self, node_id: NodeId, event: ServerEvent) {
        self.emit_opt(self.node_owner(node_id).await, event);
    }

    /// Best-effort synchronous emit for hot paths (`Live`, `branches::changed`): uses cache,
    /// else resolves owner on a spawned task so events are never leaked across users.
    pub fn emit_project_sync(&self, project_id: ProjectId, event: ServerEvent) {
        if let Some(owner) = self.cached_project_owner(project_id) {
            self.emit_to(owner, event);
        } else {
            let state = self.clone();
            tokio::spawn(async move {
                state.emit_for_project(project_id, event).await;
            });
        }
    }

    pub fn emit_block_sync(&self, block_id: BlockId, event: ServerEvent) {
        if let Some(owner) = self.cached_block_owner(block_id) {
            self.emit_to(owner, event);
        } else {
            let state = self.clone();
            tokio::spawn(async move {
                state.emit_for_block(block_id, event).await;
            });
        }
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
