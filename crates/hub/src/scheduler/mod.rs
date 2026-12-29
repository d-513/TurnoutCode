//! Two-layer scheduler (blueprint §6) + `DaemonHandler` implementation. OWNER: W2.
//!
//! * Layer 1 — logical DAG over `block_dependencies`. A child is `blocked` until every parent
//!   is `completed`/`merged`. **Approval gates:** when a block that has a
//!   `require_approval` child edge (or any `merge` block) reports `completed`, it is parked in
//!   `needs_approval`; `BlockAction::Approve` completes it (unblocking children),
//!   `Reject` fails it.
//! * Layer 2 — `(project_id, branch)` leases ([`engine`]): same branch + same node ->
//!   parallel (one `lease_holds` row per block, `active_count` = COUNT); same branch +
//!   different node -> FIFO `lease_queue`; once `active_count == 0` the old holder gets
//!   `HubRequest::FlushAndRelease` and the lease moves to the queue head (which receives the
//!   latest CAS manifest as `restore_snapshot`).
//! * Force Unlock ([`ops`]) bumps `lease_epoch`, drops all holds, sends
//!   `HubRequest::RevokeLease` to the old holder and re-queues its blocks (directly on
//!   `grant_to` if given). Stale epochs are rejected with `rpc_error_codes::STALE_EPOCH`.
//! * Offline reconciliation (`DaemonRequest::ReconcileOffline`, [`daemon`]): new branch ->
//!   `Merged`; same epoch & seq -> `FastForwarded`; otherwise quarantine into
//!   `<branch>-offline-<node>` plus a `planned` Agent-Managed Merge block.
//!
//! * Deleting branches and folders ([`cleanup`]).
//!
//! Concurrency: one async mutex (`Scheduler::lock`) serializes every lease/state transition.
//! RPCs to daemons are never awaited while holding it (a `FlushAndRelease` makes the daemon
//! call back into `CommitCasSnapshot`). Daemon RPCs go through the [`Dispatch`] trait so
//! tests can inject a recorder instead of the iroh `NodeRegistry`.

mod agents;
mod apps;
mod archive;
mod cleanup;
mod collab;
mod commands;
mod commit;
mod conversation;
mod credentials;
mod daemon;
mod edit;
pub mod engine;
mod merge;
mod moves;
pub mod ops;
mod plans;
mod questions;
mod sandboxes;
mod steer;
mod steps;
mod sync;
mod tasks;
mod terminals;
mod tidy;
mod titles;
mod transcript;
mod undo;

pub(crate) use merge::refusal;

use crate::{
    branches,
    error::ApiErr,
    state::{AppState, DaemonHandler},
    transport::NodeRegistry,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;
use turnout_protocol::{
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::BlockStatus,
    now_ms,
    rpc::{
        DaemonEvent, DaemonRequest, DaemonResponse, Hello, HubRequest, HubResponse, RpcError,
        RpcResult, Welcome, rpc_error_codes,
    },
};

pub(crate) use agents::{Delivery, finished};
pub use ops::NewBlock;

/// Sends Hub -> daemon requests. Production: [`RegistryDispatch`] (iroh control stream).
#[async_trait::async_trait]
pub trait Dispatch: Send + Sync + 'static {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse>;
}

pub struct RegistryDispatch(pub NodeRegistry);

#[async_trait::async_trait]
impl Dispatch for RegistryDispatch {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        match req {
            HubRequest::ExecutorProvision { .. } => {
                self.0
                    .request_with_timeout(node_id, req, PROVISION_TIMEOUT)
                    .await
            }
            HubRequest::DeleteFolder(_) => {
                self.0
                    .request_with_timeout(node_id, req, DELETE_TIMEOUT)
                    .await
            }
            HubRequest::RunScipIndex { .. } => {
                self.0
                    .request_with_timeout(node_id, req, Duration::from_secs(190))
                    .await
            }
            HubRequest::GetHarnessUsage { .. } => {
                self.0
                    .request_with_timeout(node_id, req, Duration::from_secs(12))
                    .await
            }
            req => self.0.request(node_id, req).await,
        }
    }
}

#[derive(Clone)]
pub struct Scheduler {
    pub state: AppState,
    dispatch: Arc<dyn Dispatch>,
    /// Serializes scheduling passes and lease/state transitions.
    lock: Arc<Mutex<()>>,
    /// Branches whose previous holder is currently flushing (`FlushAndRelease` in flight), or
    /// deleting their folder ([`cleanup`]).
    transfers: Arc<std::sync::Mutex<HashSet<(ProjectId, String)>>>,
    /// Blocks whose `StartBlock` dispatch failed: retry not before this time (ms).
    backoff: Arc<std::sync::Mutex<HashMap<BlockId, i64>>>,
    /// Failed blocks the user retried: send the last prompt again even if the agent had
    /// started answering it.
    replay: Arc<std::sync::Mutex<HashSet<BlockId>>>,
    /// One merge at a time ([`merge`]). Held across daemon RPCs, unlike `lock`.
    merge_lock: Arc<Mutex<()>>,
    /// See [`edit`].
    writing: Arc<std::sync::Mutex<edit::Writing>>,
    /// Chats whose Reconcile step the Hub is settling right now ([`merge`]).
    finishing: Arc<std::sync::Mutex<HashSet<BlockId>>>,
    /// When branches kept up to date with another were last looked at (ms).
    last_follow: Arc<std::sync::Mutex<Option<i64>>>,
    /// Chats being moved ([`moves`]): their agent is being stopped, which is no outcome.
    moving: Arc<std::sync::Mutex<HashSet<BlockId>>>,
    /// Chats that are going back to an earlier message ([`conversation`]).
    rewinding: Arc<std::sync::Mutex<HashSet<BlockId>>>,
    /// Branches being deleted, not only their folders. They are in `transfers` too.
    deleting: Arc<std::sync::Mutex<HashSet<cleanup::Key>>>,
    /// When a node was last asked for what it was too busy or offline for (ms).
    removal_tries: Arc<std::sync::Mutex<HashMap<crate::db::deleted::Removal, i64>>>,
    /// See [`crate::artifacts`].
    pub(crate) artifacts: Arc<crate::artifacts::Artifacts>,
    /// What nodes have not synced yet ([`sync`]).
    sync_states: sync::SyncStates,
    /// Tasks that Turnout is moving on right now ([`tasks`]).
    advancing: Arc<std::sync::Mutex<HashSet<BlockId>>>,
    /// One chat that an agent starts at a time, so that the limits hold ([`agents`]).
    agent_lock: Arc<Mutex<()>>,
    /// How long a `wait` of an agent holds the call (ms).
    agent_wait_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Branches of finished one-shot subagents ([`tidy`]).
    tidy: Arc<std::sync::Mutex<tidy::Tidy>>,
    /// When each online sandbox was first seen with no active work (ms), for idle auto-stop.
    sandbox_idle: Arc<std::sync::Mutex<HashMap<NodeId, i64>>>,
}

/// Creating a guest pulls an image and installs tools into it.
const PROVISION_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Saving the work in a folder first, and then hundreds of thousands of files.
const DELETE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Retry delay after a failed `StartBlock` dispatch.
const DISPATCH_BACKOFF_MS: i64 = 5_000;
/// Background tick period.
const TICK: Duration = Duration::from_secs(2);
/// How often branches kept up to date with another are looked at.
const FOLLOW_EVERY_MS: i64 = 10_000;
/// `online` nodes silent for longer than this (and not connected) are marked `offline`.
const NODE_STALE_MS: i64 = 120_000;

impl Scheduler {
    pub fn new(state: AppState) -> Self {
        let dispatch = Arc::new(RegistryDispatch(state.nodes.clone()));
        Self::with_dispatch(state, dispatch)
    }

    pub fn with_dispatch(state: AppState, dispatch: Arc<dyn Dispatch>) -> Self {
        Self {
            state,
            dispatch,
            lock: Arc::new(Mutex::new(())),
            transfers: Default::default(),
            backoff: Default::default(),
            replay: Default::default(),
            merge_lock: Default::default(),
            writing: Default::default(),
            finishing: Default::default(),
            last_follow: Default::default(),
            moving: Default::default(),
            rewinding: Default::default(),
            deleting: Default::default(),
            removal_tries: Default::default(),
            artifacts: Default::default(),
            sync_states: Default::default(),
            advancing: Default::default(),
            agent_lock: Default::default(),
            agent_wait_ms: Arc::new(agents::WAIT_MS.into()),
            tidy: Default::default(),
            sandbox_idle: Default::default(),
        }
    }

    // ---- event helpers -------------------------------------------------------------------

    pub(crate) async fn emit_block(&self, id: BlockId) {
        if let Ok(Some(block)) = crate::db::blocks::get(&self.state.db, id).await {
            if !matches!(
                block.status,
                BlockStatus::Running | BlockStatus::NeedsApproval
            ) {
                self.state.live.clear(id);
            }
            let pid = block.project_id;
            if let Some(owner) = self.state.project_owner(pid).await {
                self.state.remember_block_owner(id, owner);
                self.state
                    .emit_to(owner, ServerEvent::BlockUpserted { block });
            }
        }
    }

    pub(crate) async fn emit_lease(&self, project_id: ProjectId, branch: &str) {
        if let Ok(Some(lease)) = crate::db::leases::get(&self.state.db, project_id, branch).await {
            self.state
                .emit_for_project(project_id, ServerEvent::LeaseChanged { lease })
                .await;
            // Whether it can be edited by hand.
            branches::changed(&self.state, project_id);
        }
    }

    pub(crate) async fn emit_node(&self, id: NodeId) {
        if let Ok(Some(node)) = crate::db::nodes::get(&self.state.db, id).await {
            self.state
                .emit_for_node(id, ServerEvent::NodeUpserted { node })
                .await;
        }
        // Same here: not while its node is offline.
        for p in crate::db::leases::projects_on(&self.state.db, id)
            .await
            .unwrap_or_default()
        {
            branches::changed(&self.state, p);
        }
    }

    pub(crate) fn notice_for(
        &self,
        owner: turnout_protocol::ids::UserId,
        level: NoticeLevel,
        message: impl Into<String>,
    ) {
        self.state.emit_to(
            owner,
            ServerEvent::Notice {
                level,
                message: message.into(),
            },
        );
    }

    pub(crate) async fn notice_project(
        &self,
        project_id: ProjectId,
        level: NoticeLevel,
        message: impl Into<String>,
    ) {
        self.state
            .emit_for_project(
                project_id,
                ServerEvent::Notice {
                    level,
                    message: message.into(),
                },
            )
            .await;
    }

    pub(crate) async fn notice_block(
        &self,
        block_id: BlockId,
        level: NoticeLevel,
        message: impl Into<String>,
    ) {
        self.state
            .emit_for_block(
                block_id,
                ServerEvent::Notice {
                    level,
                    message: message.into(),
                },
            )
            .await;
    }

    /// Ask a node something on behalf of the user; failures become API errors.
    pub async fn ask_node(
        &self,
        node_id: NodeId,
        req: HubRequest,
    ) -> Result<DaemonResponse, ApiErr> {
        crate::db::nodes::get(&self.state.db, node_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {node_id}")))?;
        self.dispatch
            .request(node_id, req)
            .await
            .map_err(|e| match e.code.as_str() {
                rpc_error_codes::NODE_OFFLINE => ApiErr::NodeOffline("this node is offline".into()),
                _ => ApiErr::Conflict(e.message),
            })
    }

    /// Fire a request at a daemon, logging (not propagating) failures.
    pub(crate) async fn best_effort(&self, node_id: NodeId, req: HubRequest) -> bool {
        match self.dispatch.request(node_id, req).await {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(%node_id, code = %e.code, msg = %e.message, "daemon request failed");
                false
            }
        }
    }

    /// Run a scheduling pass in the background after `delay` (e.g. after a handshake, so the
    /// transport has registered the connection before we dispatch to it).
    pub fn schedule_soon(&self, delay: Duration) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Err(e) = me.schedule().await {
                tracing::warn!(error = %e, "scheduling pass failed");
            }
        });
    }

    /// One maintenance tick: scheduling pass + liveness + expiry housekeeping.
    pub async fn tick(&self) -> anyhow::Result<()> {
        let now = now_ms();
        let db = &self.state.db;
        let mut live =
            crate::db::nodes::list_by_status(db, turnout_protocol::model::NodeStatus::Online)
                .await?;
        live.extend(
            crate::db::nodes::list_by_status(db, turnout_protocol::model::NodeStatus::Draining)
                .await?,
        );
        for node in live {
            if node.last_seen_at < now - NODE_STALE_MS && !self.state.nodes.is_online(node.id).await
            {
                crate::db::nodes::set_status(
                    db,
                    node.id,
                    turnout_protocol::model::NodeStatus::Offline,
                    node.last_seen_at,
                )
                .await?;
                self.emit_node(node.id).await;
            }
        }
        crate::db::sessions::delete_expired(db, now).await?;
        crate::db::join_tokens::delete_expired(db, now).await?;
        self.expire_edits()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.finish_removals()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.finish_credential_removals()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.notice_finished_steps()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.tidy_subagent_branches()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        if let Err(e) = self.stop_idle_sandboxes(now).await {
            tracing::warn!(error = %e, "idle sandbox check failed");
        }
        let due = {
            let mut last = self.last_follow.lock().unwrap();
            let due = last.is_none_or(|t| now - t >= FOLLOW_EVERY_MS);
            if due {
                *last = Some(now);
            }
            due
        };
        if due {
            self.follow_bases()
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        self.schedule().await.map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    }
}

pub(crate) fn rpc_err(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.into(),
        message: message.into(),
    }
}

pub(crate) fn api_to_rpc(e: ApiErr) -> RpcError {
    let code = match &e {
        ApiErr::NotFound(_) => rpc_error_codes::NOT_FOUND,
        ApiErr::Rejected(_) => rpc_error_codes::REJECTED,
        ApiErr::Busy(_) => rpc_error_codes::BUSY,
        ApiErr::Unauthorized
        | ApiErr::Forbidden(_)
        | ApiErr::BadRequest(_)
        | ApiErr::Conflict(_)
        | ApiErr::Elsewhere(_)
        | ApiErr::Stale(_) => rpc_error_codes::UNSUPPORTED,
        ApiErr::NodeOffline(_) | ApiErr::PortClosed { .. } | ApiErr::Internal(_) => {
            rpc_error_codes::INTERNAL
        }
    };
    rpc_err(code, e.to_string())
}

#[async_trait::async_trait]
impl DaemonHandler for Scheduler {
    async fn node_connected(&self, hello: Hello, endpoint_id: String) -> Result<Welcome, String> {
        self.handle_hello(hello, endpoint_id).await
    }

    async fn node_disconnected(&self, node_id: NodeId) {
        self.handle_disconnect(node_id).await
    }

    async fn on_event(&self, node_id: NodeId, event: DaemonEvent) {
        self.handle_event(node_id, event).await
    }

    async fn on_request(&self, node_id: NodeId, request: DaemonRequest) -> RpcResult<HubResponse> {
        self.handle_request(node_id, request).await
    }
}

/// Periodic work: dispatch runnable blocks, lease queue promotion, node liveness.
/// (Uses a fresh [`Scheduler`]; prefer [`run_background`] with the shared instance.)
pub async fn spawn_background(state: AppState) {
    run_background(Arc::new(Scheduler::new(state))).await
}

pub async fn run_background(sched: Arc<Scheduler>) {
    if let Err(e) = sched.resume_merges().await {
        tracing::warn!(error = %e, "resuming merges failed");
    }
    if let Err(e) = sched.resume_tasks().await {
        tracing::warn!(error = %e, "resuming tasks failed");
    }
    if let Err(e) = sched.resume_deletions().await {
        tracing::warn!(error = %e, "resuming deletions failed");
    }
    // Editors couldn't reach the Hub while it was down.
    let now = now_ms();
    if let Err(e) = crate::db::edits::touch_all(&sched.state.db, now).await {
        tracing::warn!(error = %e, "keeping edit sessions failed");
    }
    let mut iv = tokio::time::interval(TICK);
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        iv.tick().await;
        if let Err(e) = sched.tick().await {
            tracing::warn!(error = %e, "scheduler tick failed");
        }
    }
}
