//! `DaemonHandler` bodies: handshake, daemon events, daemon requests.

use super::{Scheduler, api_to_rpc, ops::NewBlock, questions, rpc_err};
use crate::{
    branches, crypto, db,
    db::branches::BranchRow,
    error::{ApiErr, ApiResult},
};
use std::time::Duration;
use turnout_protocol::{
    PROTOCOL_VERSION,
    api::CheckResult,
    cas::CasManifest,
    events::{LivePart, NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{
        BlockStatus, BranchLease, CheckState, HarnessKind, IsolationTier, Node, NodeStatus,
        SessionPayload, StepKind,
    },
    now_ms,
    rpc::{
        DaemonEvent, DaemonRequest, Hello, HubResponse, Json, ReconcileOutcome, RpcResult, Turn,
        Welcome, rpc_error_codes as codes,
    },
};

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() { "node".into() } else { out }
}

impl Scheduler {
    pub(crate) async fn handle_hello(
        &self,
        hello: Hello,
        endpoint_id: String,
    ) -> Result<Welcome, String> {
        self.hello_inner(hello, endpoint_id)
            .await
            .map_err(|e| match e {
                ApiErr::Internal(e) => {
                    tracing::error!(error = ?e, "handshake failed");
                    "internal error".to_owned()
                }
                ApiErr::NotFound(m)
                | ApiErr::Forbidden(m)
                | ApiErr::BadRequest(m)
                | ApiErr::Busy(m)
                | ApiErr::Conflict(m)
                | ApiErr::Rejected(m)
                | ApiErr::Stale(m)
                | ApiErr::Elsewhere(m)
                | ApiErr::NodeOffline(m) => m,
                e @ (ApiErr::Unauthorized | ApiErr::PortClosed { .. }) => e.to_string(),
            })
    }

    async fn hello_inner(&self, hello: Hello, endpoint_id: String) -> ApiResult<Welcome> {
        if hello.protocol_version != PROTOCOL_VERSION {
            return Err(ApiErr::BadRequest(format!(
                "protocol version {} unsupported (hub speaks {PROTOCOL_VERSION})",
                hello.protocol_version
            )));
        }
        let db = &self.state.db;
        let now = now_ms();
        let (node_id, parent, token_owner, token_name, existing) = if let Some(tok) =
            hello.join_token.as_deref()
        {
            let grant = db::join_tokens::consume(db, &crypto::hash_token(tok), now)
                .await?
                .ok_or_else(|| ApiErr::BadRequest("invalid, used or expired join token".into()))?;
            let existing = db::nodes::get(db, grant.node_id).await?;
            (
                grant.node_id,
                grant.parent_node_id,
                grant.owner_user_id,
                Some(grant.name),
                existing,
            )
        } else if let Some(id) = hello.node_id {
            let n = db::nodes::get(db, id).await?.ok_or_else(|| {
                ApiErr::BadRequest(format!("unknown node {id}; a join token is required"))
            })?;
            match n.endpoint_id.as_deref() {
                Some(ep) if ep == endpoint_id => {}
                _ => {
                    return Err(ApiErr::BadRequest(
                        "endpoint id does not match the registered node; re-join with a token"
                            .into(),
                    ));
                }
            }
            let owner = db::nodes::owner_of(db, id).await?;
            (id, n.parent_node_id, owner, None, Some(n))
        } else {
            return Err(ApiErr::BadRequest("join token required".into()));
        };

        let name = if hello.name.trim().is_empty() {
            token_name
                .or_else(|| existing.as_ref().map(|n| n.name.clone()))
                .unwrap_or_else(|| "node".into())
        } else {
            hello.name.trim().to_owned()
        };
        let node = Node {
            id: node_id,
            parent_node_id: parent,
            name,
            endpoint_id: Some(endpoint_id.clone()),
            // Sandboxes are sandboxed whatever they say (blueprint §3).
            isolation_tier: if parent.is_some()
                || existing.as_ref().is_some_and(|n| {
                    n.sandbox_backend.is_some() || n.isolation_tier == IsolationTier::Sandboxed
                }) {
                IsolationTier::Sandboxed
            } else {
                hello.isolation_tier
            },
            capabilities: hello.capabilities,
            sandbox_backend: existing.as_ref().and_then(|n| n.sandbox_backend.clone()),
            provider_instance: existing.as_ref().and_then(|n| n.provider_instance.clone()),
            project_id: existing.and_then(|n| n.project_id),
            status: NodeStatus::Online,
            last_seen_at: now,
        };
        let mut tx = db::begin_write(db).await?;
        db::nodes::clear_endpoint_except(&mut *tx, &endpoint_id, node_id).await?;
        db::nodes::upsert(&mut *tx, token_owner, &node).await?;
        // Party trick: when a normal host node connects with a local Git identity,
        // auto-populate the owning user's sandbox Git identity if still undefined.
        if node.isolation_tier == IsolationTier::Host
            && let Some(u) = token_owner
            && (hello.git_name.is_some() || hello.git_email.is_some())
        {
            let _ = db::users::fill_git_identity_if_unset(
                &mut *tx,
                u,
                hello.git_name.as_deref(),
                hello.git_email.as_deref(),
                now,
            )
            .await;
        }
        tx.commit().await?;
        if let Some(u) = token_owner {
            self.state.remember_node_owner(node_id, u);
        }
        self.emit_node(node_id).await;
        tracing::info!(%node_id, name = %node.name, "node online");
        // Let the transport register the connection before dispatching work to it.
        self.schedule_soon(Duration::from_millis(250));
        Ok(Welcome {
            node_id,
            parent_node_id: parent,
            hub_version: env!("CARGO_PKG_VERSION").into(),
            forward_targets: crate::sandboxes::forward_targets(&self.state, node_id).await?,
            sync_mode: crate::settings::sync_mode(&self.state).await,
        })
    }

    pub(crate) async fn handle_disconnect(&self, node_id: NodeId) {
        self.artifacts.forget(node_id);
        let owner = self.state.node_owner(node_id).await;
        for block_id in self.state.browsers.forget_node(node_id) {
            self.state.emit_opt(
                owner,
                ServerEvent::BrowserChanged {
                    block_id,
                    state: None,
                },
            );
        }
        for block_id in self.state.desktops.forget_node(node_id) {
            self.state.emit_opt(
                owner,
                ServerEvent::DesktopChanged {
                    block_id,
                    state: None,
                },
            );
        }
        self.apps_forget_node(node_id);
        self.terminals_forget_node(node_id);
        for block_id in self.state.ports.forget_node(node_id) {
            self.state.emit_opt(
                owner,
                ServerEvent::PortsChanged {
                    block_id,
                    ports: None,
                },
            );
        }
        for block_id in self.state.bg.forget_node(node_id) {
            self.state.emit_opt(
                owner,
                ServerEvent::BgCommandsChanged {
                    block_id,
                    commands: Vec::new(),
                },
            );
        }
        let db = &self.state.db;
        match db::nodes::get(db, node_id).await {
            Ok(Some(n)) if n.status != NodeStatus::Destroying => {
                if let Err(e) =
                    db::nodes::set_status(db, node_id, NodeStatus::Offline, now_ms()).await
                {
                    tracing::warn!(%node_id, error = %e, "mark offline failed");
                }
                self.emit_node(node_id).await;
            }
            _ => {}
        }
        tracing::info!(%node_id, "node offline (leases kept)");
    }

    pub(crate) async fn handle_event(&self, node_id: NodeId, event: DaemonEvent) {
        if let Err(e) = self.event_inner(node_id, event).await {
            tracing::warn!(%node_id, error = %e, "daemon event rejected");
        }
    }

    /// Whether `node_id` and `project_id` belong to the same user.
    pub(crate) async fn node_owns_project(
        &self,
        node_id: NodeId,
        project_id: ProjectId,
    ) -> ApiResult<bool> {
        let Some(node_owner) = self.state.node_owner(node_id).await else {
            return Ok(false);
        };
        let Some(project_owner) = self.state.project_owner(project_id).await else {
            return Ok(false);
        };
        Ok(node_owner == project_owner)
    }

    /// Whether `node_id` may report on block `bid` (fencing after Force Unlock / moves, AND
    /// same-user ownership enforcement).
    pub(crate) async fn owns_block(&self, node_id: NodeId, bid: BlockId) -> ApiResult<bool> {
        let db = &self.state.db;
        let Some(b) = db::blocks::get(db, bid).await? else {
            return Ok(false);
        };
        if !self.node_owns_project(node_id, b.project_id).await? {
            return Ok(false);
        }
        if let Some(h) = db::leases::get_hold(db, bid).await? {
            return Ok(h.node_id == node_id);
        }
        Ok(b.target_node_id == Some(node_id) && b.status != BlockStatus::QueuedForLease)
    }

    async fn event_inner(&self, node_id: NodeId, event: DaemonEvent) -> ApiResult<()> {
        let db = &self.state.db;
        let now = now_ms();
        match event {
            DaemonEvent::Heartbeat { .. } => {
                let n = db::nodes::get(db, node_id).await?;
                db::nodes::touch(db, node_id, now).await?;
                if n.is_some_and(|n| n.status == NodeStatus::Offline) {
                    db::nodes::set_status(db, node_id, NodeStatus::Online, now).await?;
                    self.emit_node(node_id).await;
                }
            }
            DaemonEvent::BlockStatus {
                block_id,
                status,
                detail,
                turn,
            } => {
                self.apply_block_status(node_id, block_id, status, detail, turn)
                    .await?;
            }
            DaemonEvent::SessionEvent(Json(ev)) => {
                let Some(b) = db::blocks::get(db, ev.block_id).await? else {
                    return Err(ApiErr::NotFound(format!("block {}", ev.block_id)));
                };
                if !self.owns_block(node_id, b.id).await? {
                    return Err(ApiErr::Conflict(format!(
                        "node does not own block {}",
                        b.id
                    )));
                }
                // The agent withdrew a question the user (or the Hub) has closed already.
                if let SessionPayload::Answer { request_id, .. } = &ev.payload
                    && self.answered(b.id, request_id).await?
                {
                    return Ok(());
                }
                if self.plan_unchanged(b.id, &ev.payload).await? {
                    return Ok(());
                }
                let Some(stored) =
                    db::events::append(db, ev.id, b.id, &ev.payload, ev.created_at, ev.turn)
                        .await?
                else {
                    // Duplicate (daemon retry / outbox replay), or the user went back.
                    return Ok(());
                };
                self.state.live.settle(&stored);
                self.state
                    .emit_for_project(
                        b.project_id,
                        ServerEvent::SessionEventAppended { event: stored },
                    )
                    .await;
                match &ev.payload {
                    SessionPayload::Diff {
                        files_changed,
                        lines_added,
                        lines_deleted,
                        ..
                    } => {
                        db::blocks::set_diff_stats(
                            db,
                            b.id,
                            *files_changed,
                            *lines_added,
                            *lines_deleted,
                            now,
                        )
                        .await?;
                        self.emit_block(b.id).await;
                    }
                    SessionPayload::ApprovalReq { .. } | SessionPayload::Question { .. }
                        if b.status == BlockStatus::Running =>
                    {
                        let _g = self.lock.lock().await;
                        db::blocks::set_status(db, b.id, BlockStatus::NeedsApproval, now).await?;
                        self.emit_block(b.id).await;
                        self.dashboard_chat_event(&b, BlockStatus::NeedsApproval);
                    }
                    SessionPayload::ApprovalRes { .. }
                        if b.status == BlockStatus::NeedsApproval
                            && db::leases::get_hold(db, b.id).await?.is_some() =>
                    {
                        let _g = self.lock.lock().await;
                        db::blocks::set_status(db, b.id, BlockStatus::Running, now).await?;
                        self.emit_block(b.id).await;
                    }
                    SessionPayload::Answer { .. } => self.back_to_work(b.id).await?,
                    SessionPayload::Check {
                        command,
                        state,
                        exit_code,
                        duration_ms,
                        commit,
                        snapshot,
                        ..
                    } => {
                        let (p, branch) = (b.project_id, b.branch.as_str());
                        match state {
                            CheckState::Running => db::checks::started(db, p, branch, now).await?,
                            CheckState::Stopped => db::checks::stopped(db, p, branch).await?,
                            CheckState::Passed | CheckState::Failed | CheckState::TimedOut => {
                                let r = CheckResult {
                                    state: *state,
                                    command: command.clone(),
                                    exit_code: *exit_code,
                                    duration_ms: *duration_ms,
                                    commit: commit.clone(),
                                    dirty: snapshot.is_some(),
                                    block_id: b.id,
                                    finished_at: now,
                                };
                                db::checks::finished(db, p, branch, &r).await?;
                                self.state.dashboards.fire(crate::dashboards::Fired::new(
                                    p,
                                    turnout_protocol::dashboards::DashboardEvent::CheckFinished,
                                    Some(b.id),
                                    vec![branch.to_owned()],
                                    serde_json::json!({
                                        "state": state.as_str(),
                                        "command": command,
                                        "exit_code": exit_code,
                                        "duration_ms": duration_ms,
                                        "commit": commit,
                                    }),
                                ));
                            }
                        }
                        branches::changed(&self.state, p);
                        if let SessionPayload::Check { output, .. } = &ev.payload {
                            let checked = super::tasks::Checked::Ran {
                                state: *state,
                                command: command.clone(),
                                output: output.clone(),
                            };
                            self.task_checked(b.id, checked);
                        }
                    }
                    SessionPayload::Plan { .. } => self.emit_block(b.id).await,
                    SessionPayload::Verdict { ok, problems } => {
                        self.verdict(b.id, *ok, problems).await?
                    }
                    _ => {}
                }
            }
            DaemonEvent::DiffStats {
                block_id,
                files_changed,
                lines_added,
                lines_deleted,
            } => {
                if self.owns_block(node_id, block_id).await? {
                    db::blocks::set_diff_stats(
                        db,
                        block_id,
                        files_changed,
                        lines_added,
                        lines_deleted,
                        now,
                    )
                    .await?;
                    self.emit_block(block_id).await;
                }
            }
            DaemonEvent::Live { chunk, turn } => {
                // The check and commands in the background run after the turn, when the chat no
                // longer holds its branch.
                let reports = match chunk.part {
                    LivePart::Check | LivePart::Background => {
                        self.owns_block(node_id, chunk.block_id).await?
                    }
                    _ => db::leases::get_hold(db, chunk.block_id)
                        .await?
                        .is_some_and(|h| h.node_id == node_id),
                };
                if reports
                    && self.still_said(chunk.block_id, turn).await?.is_some()
                    && self.state.live.append(&chunk)
                {
                    let bid = chunk.block_id;
                    self.state.emit_block_sync(bid, ServerEvent::Live { chunk });
                }
            }
            DaemonEvent::BranchClosed { block_id, branch } => {
                {
                    let _g = self.lock.lock().await;
                    let locks = db::leases::locks_of(db, block_id).await?;
                    let Some(l) = locks
                        .iter()
                        .find(|l| l.branch == branch && l.node_id == node_id)
                    else {
                        return Ok(()); // unlocked by the user in the meantime
                    };
                    self.unlock(l).await?;
                }
                self.schedule().await?;
            }
            DaemonEvent::WorkspaceReady(mut w) => {
                if !self.node_owns_project(node_id, w.project_id).await? {
                    return Err(ApiErr::NotFound(format!("project {}", w.project_id)));
                }
                if let Some(node) = db::nodes::get(db, node_id).await?
                    && node.isolation_tier == IsolationTier::Sandboxed
                    && !db::blocks::node_works_on(db, node_id, w.project_id).await?
                {
                    return Err(ApiErr::Forbidden(format!(
                        "sandbox {node_id} is not assigned to project {}",
                        w.project_id
                    )));
                }
                w.node_id = node_id; // a node only reports its own workspaces
                w.updated_at = now;
                db::workspaces::upsert(db, &w).await?;
            }
            DaemonEvent::Browser { block_id, state } => {
                if self.owns_block(node_id, block_id).await?
                    && self.state.browsers.set(block_id, node_id, state.clone())
                {
                    self.state
                        .emit_for_block(block_id, ServerEvent::BrowserChanged { block_id, state })
                        .await;
                }
            }
            // A GUI app run's screen comes with its owner id, which no chat has.
            DaemonEvent::Desktop { block_id, state } if self.state.apps.is_run(block_id) => {
                if let Some(run) = self.state.apps.set_desktop(node_id, block_id, state) {
                    let pid = run.project_id;
                    self.state
                        .emit_for_project(pid, ServerEvent::AppChanged { run })
                        .await;
                }
            }
            DaemonEvent::Desktop { block_id, state } => {
                if self.owns_block(node_id, block_id).await?
                    && self.state.desktops.set(block_id, node_id, state.clone())
                {
                    self.state
                        .emit_for_block(block_id, ServerEvent::DesktopChanged { block_id, state })
                        .await;
                }
            }
            DaemonEvent::App(_) | DaemonEvent::AppOutput { .. } | DaemonEvent::AppGone { .. } => {
                self.app_event(node_id, event).await?;
            }
            DaemonEvent::Terminal(_) | DaemonEvent::TerminalGone { .. } => {
                self.terminal_event(node_id, event).await?;
            }
            // A terminal's ports come with its owner id, which no chat has.
            DaemonEvent::Ports { block_id, ports }
                if self.state.terminals.is_terminal(block_id) =>
            {
                if let Some(terminal) = self.state.terminals.set_ports(node_id, block_id, ports) {
                    let pid = terminal.project_id;
                    self.state
                        .emit_for_project(pid, ServerEvent::TerminalChanged { terminal })
                        .await;
                }
            }
            // A run's ports come with its owner id, which no chat has.
            DaemonEvent::Ports { block_id, ports } if self.state.apps.is_run(block_id) => {
                if let Some(run) = self.state.apps.set_ports(node_id, block_id, ports) {
                    let pid = run.project_id;
                    self.state
                        .emit_for_project(pid, ServerEvent::AppChanged { run })
                        .await;
                }
            }
            DaemonEvent::Ports { block_id, ports } => {
                if self.owns_block(node_id, block_id).await?
                    && self.state.ports.set(block_id, node_id, ports.clone())
                {
                    self.state
                        .emit_for_block(block_id, ServerEvent::PortsChanged { block_id, ports })
                        .await;
                }
            }
            DaemonEvent::BgCommands { block_id, commands } => {
                if self.owns_block(node_id, block_id).await?
                    && self.state.bg.set(block_id, node_id, commands.clone())
                {
                    self.state
                        .emit_for_block(
                            block_id,
                            ServerEvent::BgCommandsChanged { block_id, commands },
                        )
                        .await;
                }
            }
            DaemonEvent::ChatTitle { block_id, title } => {
                if self.owns_block(node_id, block_id).await? {
                    self.agent_titled(block_id, &title).await?;
                }
            }
            DaemonEvent::Commands { harness, commands } => {
                self.commands_reported(node_id, harness, commands).await?;
            }
            DaemonEvent::Models { harness, models } => {
                self.models_reported(node_id, harness, models).await?;
            }
            DaemonEvent::Steering {
                block_id,
                supported,
            } => {
                if self.owns_block(node_id, block_id).await? {
                    let _g = self.lock.lock().await;
                    if let Some(mut w) = self.block(block_id).await?.work
                        && w.can_steer != Some(supported)
                    {
                        w.can_steer = Some(supported);
                        db::blocks::set_work(db, block_id, Some(&w)).await?;
                        self.emit_block(block_id).await;
                    }
                }
            }
            DaemonEvent::CheckSkipped { block_id, passed } => {
                if self.owns_block(node_id, block_id).await? {
                    let checked = match passed {
                        true => super::tasks::Checked::Unchanged,
                        false => super::tasks::Checked::None,
                    };
                    self.task_checked(block_id, checked);
                }
            }
            DaemonEvent::Sync(s) => self.node_synced(node_id, s).await?,
            DaemonEvent::OriginMoved { project_id } => {
                // Only for projects it has folders of; the fetch itself is harmless.
                let has = db::workspaces::list_for_node(db, node_id)
                    .await?
                    .iter()
                    .any(|w| w.project_id == project_id);
                if has {
                    crate::branches::refresh_now(&self.state, project_id);
                }
            }
            DaemonEvent::ChildNodeStatus {
                child_node_id,
                status,
                provider_instance,
            } => {
                let child = db::nodes::get(db, child_node_id)
                    .await?
                    .ok_or_else(|| ApiErr::NotFound(format!("node {child_node_id}")))?;
                if child.parent_node_id != Some(node_id) {
                    return Err(ApiErr::Conflict("not the parent of that node".into()));
                }
                if let Some(pi) = provider_instance.as_deref() {
                    db::nodes::set_provider_instance(db, child_node_id, Some(pi)).await?;
                }
                if child.status == NodeStatus::Destroying && status == NodeStatus::Offline {
                    self.remove_node(child_node_id).await?;
                    return Ok(());
                }
                // A connected child reports itself; the parent only fills non-online states.
                if child.status != NodeStatus::Online || status != NodeStatus::Online {
                    db::nodes::set_status(db, child_node_id, status, child.last_seen_at.max(now))
                        .await?;
                }
                self.emit_node(child_node_id).await;
            }
        }
        Ok(())
    }

    /// `seq` of the message that a report is about (0: none). `None`: the user has gone back to
    /// before it, so the report doesn't count any more.
    async fn still_said(&self, bid: BlockId, turn: Turn) -> ApiResult<Option<i64>> {
        Ok(match turn {
            None => Some(0),
            Some(t) => db::events::get(&self.state.db, bid, t)
                .await?
                .map(|e| e.seq),
        })
    }

    /// Apply a daemon-reported block status (fenced to the owning node and to messages that are
    /// still there).
    pub async fn apply_block_status(
        &self,
        node_id: NodeId,
        bid: BlockId,
        status: BlockStatus,
        detail: Option<String>,
        turn: Turn,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        let mut finish = false;
        let changed = {
            let _g = self.lock.lock().await;
            let b = db::blocks::get(db, bid)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("block {bid}")))?;
            if !self.owns_block(node_id, bid).await? {
                tracing::warn!(%node_id, %bid, %status, "ignoring status from non-owner (fenced)");
                return Ok(());
            }
            if self.moving.lock().unwrap().contains(&bid) {
                return Ok(()); // stopped for the move, see `moves`
            }
            let Some(turn) = self.still_said(bid, turn).await? else {
                return Ok(());
            };
            if b.status.is_terminal() {
                return Ok(());
            }
            let now = now_ms();
            let delivered = db::blocks::delivered(db, bid).await?;
            if status == BlockStatus::Completed
                && db::events::prompts_after(db, bid, turn)
                    .await?
                    .iter()
                    .any(|p| p.seq <= delivered)
            {
                return Ok(()); // the agent has been given another message in the meantime
            }
            if matches!(status, BlockStatus::Completed | BlockStatus::Failed) {
                self.close_questions(bid, false, questions::GONE).await?;
            }
            // What the user has written meanwhile. It goes on with that, however this turn ended.
            let waiting = matches!(status, BlockStatus::Completed | BlockStatus::Failed)
                && db::leases::get_hold(db, bid).await?.is_some()
                && !self.undelivered(bid).await?.is_empty();
            if status == BlockStatus::Failed {
                // Whatever it was given may never have been worked on.
                let answered = db::events::answered(db, bid).await?;
                db::blocks::set_delivered(db, bid, delivered.min(answered)).await?;
            }
            let next = match status {
                BlockStatus::Completed | BlockStatus::Failed if waiting => {
                    match status {
                        BlockStatus::Completed => self.release_hold(bid).await?,
                        _ => self.release_all(bid).await?,
                    };
                    Some(BlockStatus::QueuedForLease)
                }
                BlockStatus::Running | BlockStatus::NeedsApproval => Some(status),
                BlockStatus::Completed => {
                    // Waiting for the user while it worked isn't parked: that is over now.
                    let parked = b.status == BlockStatus::NeedsApproval
                        && db::leases::get_hold(db, bid).await?.is_none();
                    self.release_hold(bid).await?;
                    if parked {
                        None // already parked at an approval gate
                    } else if b.reconciling {
                        // Stays `running` until its Reconcile step is settled.
                        finish = true;
                        Some(BlockStatus::Running)
                    } else if self.task_turn_ended(&b).await? {
                        // Turnout checks, and maybe reviews: the task goes on by itself.
                        Some(BlockStatus::Running)
                    } else {
                        // Also when a question of `ask` is still open: its answer goes on.
                        let gated =
                            self.gated(&b).await? || !self.open_questions(bid).await?.is_empty();
                        Some(if gated {
                            BlockStatus::NeedsApproval
                        } else {
                            BlockStatus::Completed
                        })
                    }
                }
                BlockStatus::Failed => {
                    self.release_all(bid).await?;
                    if status == BlockStatus::Failed {
                        self.task_interrupted(bid, "The agent failed.").await?;
                    }
                    Some(status)
                }
                // Scheduler-owned states are never set by daemons.
                BlockStatus::Planned
                | BlockStatus::Blocked
                | BlockStatus::QueuedForLease
                | BlockStatus::Stopped => None,
            };
            if let Some(s) = next
                && s != b.status
            {
                db::blocks::set_status(db, bid, s, now).await?;
                self.emit_block(bid).await;
                self.dashboard_chat_event(&b, s);
            }
            next.is_some()
        };
        if status == BlockStatus::Failed
            && let Some(d) = detail
        {
            let title = db::blocks::get(db, bid)
                .await?
                .map_or_else(|| "A chat".into(), |b| b.title);
            self.notice_block(bid, NoticeLevel::Error, format!("\"{title}\" stopped: {d}"))
                .await;
        }
        if changed && b_reviewer(db, bid).await? {
            self.reviewer_ended(bid).await?;
        }
        if changed {
            // Whoever started it hears how it went, and it hears from those it started.
            self.turn_ended(bid).await?;
        }
        if finish {
            // Asks the node that is waiting for this very event to be handled.
            self.finish_merge_soon(bid, Duration::ZERO);
        }
        if changed {
            self.schedule().await?;
        }
        Ok(())
    }

    pub(crate) async fn handle_request(
        &self,
        node_id: NodeId,
        req: DaemonRequest,
    ) -> RpcResult<HubResponse> {
        let db = &self.state.db;
        // Enforce strict per-user isolation: a node may only touch projects/blocks of its owner.
        let target_project = match &req {
            DaemonRequest::FollowArtifacts { project_id }
            | DaemonRequest::ArtifactsChanged { project_id, .. }
            | DaemonRequest::CommitCasSnapshot { project_id, .. }
            | DaemonRequest::LatestCasSnapshot { project_id, .. }
            | DaemonRequest::ReconcileOffline { project_id, .. } => Some(*project_id),
            _ => None,
        };
        if let Some(pid) = target_project {
            match self.node_owns_project(node_id, pid).await {
                Ok(true) => {}
                Ok(false) => {
                    return Err(rpc_err(
                        codes::NOT_FOUND,
                        format!("project {pid} not accessible to node {node_id}"),
                    ));
                }
                Err(e) => return Err(api_to_rpc(e)),
            }
            if matches!(
                req,
                DaemonRequest::LatestCasSnapshot { .. } | DaemonRequest::ReconcileOffline { .. }
            ) {
                match db::nodes::get(db, node_id).await {
                    Ok(Some(n)) if n.isolation_tier == IsolationTier::Sandboxed => {
                        match db::blocks::node_works_on(db, node_id, pid).await {
                            Ok(true) => {}
                            Ok(false) => {
                                return Err(rpc_err(
                                    codes::NOT_FOUND,
                                    format!("sandbox {node_id} is not assigned to project {pid}"),
                                ));
                            }
                            Err(e) => return Err(rpc_err(codes::INTERNAL, e.to_string())),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => return Err(rpc_err(codes::INTERNAL, e.to_string())),
                }
            }
        }
        let target_block = match &req {
            DaemonRequest::SwitchBranch { block_id, .. }
            | DaemonRequest::OpenBranch { block_id, .. }
            | DaemonRequest::MoveToNode { block_id, .. }
            | DaemonRequest::Answers { block_id, .. }
            | DaemonRequest::RenameBranch { block_id, .. }
            | DaemonRequest::Overview { block_id }
            | DaemonRequest::DashboardInfo { block_id, .. }
            | DaemonRequest::AgentTool { block_id, .. }
            | DaemonRequest::CatchUp { block_id, .. }
            | DaemonRequest::ChatSetup { block_id, .. }
            | DaemonRequest::Credentials { block_id }
            | DaemonRequest::RequestCredential { block_id, .. } => Some(*block_id),
            DaemonRequest::DashboardPost(post) => Some(post.block_id),
            _ => None,
        };
        if let Some(bid) = target_block {
            let pid = db::blocks::get(db, bid)
                .await
                .map_err(|e| api_to_rpc(e.into()))?
                .map(|b| b.project_id);
            let ok = match pid {
                Some(pid) => self
                    .node_owns_project(node_id, pid)
                    .await
                    .map_err(api_to_rpc)?,
                None => false,
            };
            if !ok {
                return Err(rpc_err(
                    codes::NOT_FOUND,
                    format!("block {bid} not accessible to node {node_id}"),
                ));
            }
        }
        match req {
            DaemonRequest::FollowArtifacts { project_id } => self
                .follow_artifacts(node_id, project_id)
                .await
                .map(|(version, files)| HubResponse::Artifacts { version, files })
                .map_err(api_to_rpc),
            DaemonRequest::ArtifactsChanged {
                project_id,
                block_id,
                changes,
            } => self
                .artifacts_from_node(node_id, project_id, block_id, changes)
                .await
                .map(|(version, files)| HubResponse::Artifacts { version, files })
                .map_err(api_to_rpc),
            DaemonRequest::CommitCasSnapshot {
                project_id,
                lease_epoch,
                manifest,
            } => self
                .commit_cas(node_id, project_id, lease_epoch, manifest)
                .await
                .map(|seq| HubResponse::CasCommitted { seq }),
            DaemonRequest::LatestCasSnapshot { project_id, branch } => {
                let snap = db::leases::latest_snapshot(db, project_id, &branch)
                    .await
                    .map_err(|e| api_to_rpc(e.into()))?;
                Ok(HubResponse::CasSnapshot(snap.map(|(_, m)| m)))
            }
            DaemonRequest::MissingBlobs { hashes } => Ok(HubResponse::MissingBlobs(
                self.state.vault.missing(&hashes).await,
            )),
            DaemonRequest::SwitchBranch {
                block_id,
                branch,
                new_from,
            } => self
                .agent_switch(node_id, block_id, branch, new_from)
                .await
                .map(HubResponse::Switched)
                .map_err(api_to_rpc),
            DaemonRequest::OpenBranch {
                block_id,
                branch,
                new_from,
            } => self
                .agent_open(node_id, block_id, branch, new_from)
                .await
                .map(HubResponse::Switched)
                .map_err(api_to_rpc),
            DaemonRequest::MoveToNode { block_id, node } => self
                .agent_move(node_id, block_id, &node)
                .await
                .map(|()| HubResponse::Ack)
                .map_err(api_to_rpc),
            DaemonRequest::Answers {
                block_id,
                request_ids,
            } => self
                .answers_for(node_id, block_id, &request_ids)
                .await
                .map_err(api_to_rpc),
            DaemonRequest::RenameBranch { block_id, from, to } => self
                .rename_branch(node_id, block_id, &from, &to)
                .await
                .map(|()| HubResponse::Ack)
                .map_err(api_to_rpc),
            DaemonRequest::Overview { block_id } => self
                .overview(node_id, block_id)
                .await
                .map(HubResponse::Overview)
                .map_err(api_to_rpc),
            DaemonRequest::DashboardPost(post) => self
                .dashboard_post(node_id, post)
                .await
                .map(|v| HubResponse::DashboardPosted(turnout_protocol::rpc::Json(v)))
                .map_err(api_to_rpc),
            DaemonRequest::DashboardInfo { block_id, name } => self
                .dashboard_info(node_id, block_id, &name)
                .await
                .map(HubResponse::DashboardInfo)
                .map_err(api_to_rpc),
            DaemonRequest::AgentTool {
                block_id,
                tool,
                call,
                args,
            } => self
                .agent_tool(node_id, block_id, &tool, &call, args.0)
                .await
                .map(HubResponse::Overview)
                .map_err(api_to_rpc),
            DaemonRequest::CatchUp {
                block_id,
                harness,
                known,
                next,
            } => self
                .catch_up(node_id, block_id, harness, &known, &next)
                .await
                .map_err(api_to_rpc),
            DaemonRequest::ChatSetup { block_id, harness } => self
                .chat_setup(node_id, block_id, harness)
                .await
                .map(|s| HubResponse::ChatSetup(Json(s)))
                .map_err(super::credentials::to_rpc),
            DaemonRequest::Credentials { block_id } => self
                .credential_offers(node_id, block_id)
                .await
                .map(HubResponse::Offers)
                .map_err(super::credentials::to_rpc),
            DaemonRequest::RequestCredential {
                block_id,
                name,
                reason,
            } => self
                .request_credential(node_id, block_id, &name, &reason)
                .await
                .map(HubResponse::Requested)
                .map_err(super::credentials::to_rpc),
            DaemonRequest::ReconcileOffline {
                project_id,
                branch,
                base_epoch,
                base_seq,
                head_commit,
                manifest,
            } => self
                .reconcile_offline(
                    node_id,
                    project_id,
                    &branch,
                    base_epoch,
                    base_seq,
                    head_commit,
                    manifest,
                )
                .await
                .map(HubResponse::Reconciled)
                .map_err(api_to_rpc),
        }
    }

    /// Fenced CAS manifest commit. The Hub assigns `seq = latest_seq + 1`.
    pub async fn commit_cas(
        &self,
        node_id: NodeId,
        project_id: ProjectId,
        lease_epoch: i64,
        mut manifest: CasManifest,
    ) -> RpcResult<i64> {
        let hashes: Vec<_> = manifest.blob_hashes().into_iter().cloned().collect();
        let missing = self.state.vault.missing(&hashes).await;
        if !missing.is_empty() {
            return Err(rpc_err(
                codes::NOT_FOUND,
                format!("{} referenced blobs are not in the vault", missing.len()),
            ));
        }
        branches::keep_unfinished(&self.state, project_id, &manifest)
            .await
            .map_err(|e| rpc_err(codes::NOT_FOUND, format!("{e:#}")))?;
        let internal = |e: sqlx::Error| rpc_err(codes::INTERNAL, e.to_string());
        let now = now_ms();
        let mut tx = db::begin_write(&self.state.db).await.map_err(internal)?;
        let mut lease = db::leases::get(&mut *tx, project_id, &manifest.branch)
            .await
            .map_err(internal)?
            // Deleted.
            .ok_or_else(|| rpc_err(codes::STALE_EPOCH, "no lease for branch"))?;
        if lease_epoch != lease.lease_epoch {
            return Err(rpc_err(
                codes::STALE_EPOCH,
                format!("epoch {lease_epoch} != current {}", lease.lease_epoch),
            ));
        }
        if lease.holder_node_id != Some(node_id) {
            return Err(rpc_err(
                codes::NOT_LEASE_HOLDER,
                "node does not hold the lease",
            ));
        }
        manifest.seq = lease.latest_seq + 1;
        db::leases::insert_snapshot(
            &mut *tx,
            project_id,
            lease_epoch,
            &manifest,
            Some(node_id),
            now,
        )
        .await
        .map_err(internal)?;
        lease.latest_seq = manifest.seq;
        lease.base_commit = Some(manifest.base_commit.clone());
        lease.updated_at = now;
        db::leases::save(&mut *tx, &lease).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        if let Err(e) = branches::drop_finished(&self.state, project_id).await {
            tracing::warn!(%project_id, error = %e, "cleaning up finished merges failed");
        }
        self.emit_lease(project_id, &manifest.branch).await;
        branches::changed(&self.state, project_id);
        Ok(manifest.seq)
    }

    /// Offline-mode reconnect reconciliation (blueprint §6).
    #[allow(clippy::too_many_arguments)]
    pub async fn reconcile_offline(
        &self,
        node_id: NodeId,
        project_id: ProjectId,
        branch: &str,
        base_epoch: i64,
        base_seq: i64,
        head_commit: String,
        manifest: Option<CasManifest>,
    ) -> ApiResult<ReconcileOutcome> {
        crate::scheduler::ops::validate_branch(branch)?;
        if !head_commit.is_empty()
            && (head_commit.starts_with('-')
                || head_commit.len() > 64
                || !head_commit.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(ApiErr::BadRequest("head_commit must be a Git SHA".into()));
        }
        let db = &self.state.db;
        let node = db::nodes::get(db, node_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {node_id}")))?;
        let project = db::projects::get(db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        if let Some(m) = &manifest {
            let hashes: Vec<_> = m.blob_hashes().into_iter().cloned().collect();
            if !self.state.vault.missing(&hashes).await.is_empty() {
                return Err(ApiErr::NotFound(
                    "manifest references blobs not in the vault".into(),
                ));
            }
            branches::keep_unfinished(&self.state, project_id, m).await?;
        }
        let now = now_ms();
        let (outcome, notice) = {
            let _g = self.lock.lock().await;
            let lease = db::leases::get(db, project_id, branch).await?;
            let tombstone = db::deleted::get(db, project_id, branch).await?;
            // The node still has a branch that the user deleted.
            let deleted = tombstone.is_some()
                || db::deleted::removal(db, node_id, project_id, branch)
                    .await?
                    .is_some_and(|r| r.branch_too);
            if deleted {
                let clean = manifest.as_ref().is_none_or(|m| {
                    m.files.is_empty() && m.deleted.is_empty() && m.unfinished.is_none()
                });
                let last = tombstone.as_ref().and_then(|d| d.head_commit.as_deref());
                let repos = &self.state.repos;
                if clean
                    && (head_commit.is_empty()
                        || last == Some(head_commit.as_str())
                        || repos.unsaved_commits(project_id, &head_commit).await? == 0
                        || match last {
                            Some(last) => repos.is_ancestor(project_id, &head_commit, last).await?,
                            None => false,
                        })
                {
                    return Ok(ReconcileOutcome::Merged); // nothing that the user hasn't seen
                }
            }
            let accept = match &lease {
                _ if deleted => None,
                None => Some(ReconcileOutcome::Merged),
                Some(l)
                    if base_epoch == l.lease_epoch
                        && (l.holder_node_id.is_none() || l.holder_node_id == Some(node_id)) =>
                {
                    Some(if base_seq == l.latest_seq {
                        ReconcileOutcome::FastForwarded
                    } else {
                        ReconcileOutcome::Merged
                    })
                }
                Some(_) => None,
            };
            if let Some(outcome) = accept {
                let mut l = lease.unwrap_or(BranchLease {
                    project_id,
                    branch: branch.to_owned(),
                    holder_node_id: None,
                    lease_epoch: 1,
                    active_count: 0,
                    latest_seq: 0,
                    base_commit: None,
                    updated_at: now,
                });
                self.store_reconciled(&mut l, Some(node_id), &head_commit, manifest, now)
                    .await?;
                (outcome, None)
            } else {
                // Force Unlock happened (or another node took over): never overwrite.
                let base = format!("{branch}-offline-{}", slug(&node.name));
                let mut q = base.clone();
                let mut i = 2;
                loop {
                    let taken = db::leases::get(db, project_id, &q).await?;
                    // The node asks again when it didn't hear the answer: the same work goes to
                    // the same branch, once.
                    if let Some(l) = &taken
                        && self.handed_over(l, &head_commit, manifest.as_ref()).await?
                    {
                        return Ok(ReconcileOutcome::Quarantined {
                            branch: q,
                            merge_block_id: None,
                        });
                    }
                    if taken.is_none() && self.state.repos.tip(project_id, &q).await?.is_none() {
                        break;
                    }
                    q = format!("{base}-{i}");
                    i += 1;
                }
                let mut l = BranchLease {
                    project_id,
                    branch: q.clone(),
                    holder_node_id: None,
                    lease_epoch: 1,
                    active_count: 0,
                    latest_seq: 0,
                    base_commit: None,
                    updated_at: now,
                };
                let manifest = manifest.map(|mut m| {
                    m.branch = q.clone();
                    m
                });
                // The node has pushed its commits to a side ref: make them a branch.
                if !head_commit.is_empty()
                    && let Err(e) = self
                        .state
                        .repos
                        .create_branch(project_id, &q, &head_commit, false)
                        .await
                {
                    if deleted {
                        // The node deletes its folder once this has gone well.
                        return Err(ApiErr::Conflict(format!("creating {q} failed: {e:#}")));
                    }
                    tracing::warn!(branch = %q, error = %e, "quarantined commits are not on the Hub");
                }
                // On no node: its folder is the one of `branch`.
                self.store_reconciled(&mut l, None, &head_commit, manifest, now)
                    .await?;
                let outcome = ReconcileOutcome::Quarantined {
                    branch: q.clone(),
                    merge_block_id: None, // added below
                };
                (outcome, Some((q, deleted)))
            }
        };
        let Some((q, deleted)) = notice else {
            return Ok(outcome);
        };
        if deleted {
            let row = BranchRow {
                branch: q.clone(),
                parent_branch: Some(project.default_branch.clone()),
                created_at: now,
            };
            db::branches::insert(db, project_id, &row).await?;
            branches::changed(&self.state, project_id);
            self.notice_project(
                project_id,
                NoticeLevel::Warn,
                format!(
                    "{} had work on {branch} that was not synced when you deleted it. It is now \
                     on {q}.",
                    node.name
                ),
            )
            .await;
            return Ok(outcome);
        }
        let harness = db::blocks::list_for_branch(db, project_id, branch)
            .await?
            .last()
            .map_or(HarnessKind::ClaudeCode, |b| b.harness);
        let merge = self
            .create_block(NewBlock {
                project_id,
                title: format!("Agent-Managed Merge: {q} -> {branch}"),
                step: Some(StepKind::Reconcile),
                step_input: None,
                branch: branch.to_owned(),
                parent_branch: Some(q.clone()),
                harness,
                permission_mode: None,
                model: None,
                effort: None,
                use_browser: None,
                desktop_mode: None,
                target_node_id: None,
                sandbox_backend_id: None,
                prompt: Some(format!(
                    "Offline work from node `{}` (base epoch {base_epoch}, seq {base_seq}, head \
                     {head_commit}) was quarantined into `{q}` because `{branch}` was force-unlocked. \
                     Merge `{q}` into `{branch}`: fast-forward if clean, otherwise resolve conflicts \
                     preserving the intent of both sides, run the repo check_cmd, then stop for approval.",
                    node.name
                )),
                attachments: vec![],
                task: None,
                reviews: None,
                depends_on: vec![],
                title_source: turnout_protocol::model::TitleSource::Turnout,
                submit: false,
            })
            .await?;
        self.notice_project(
            project_id,
            NoticeLevel::Warn,
            format!(
                "Offline work from {} on {branch} quarantined into {q}",
                node.name
            ),
        )
        .await;
        Ok(ReconcileOutcome::Quarantined {
            branch: q,
            merge_block_id: Some(merge.id),
        })
    }

    /// `l` is the branch that offline work at `head_commit` with `manifest` was put on already, and
    /// nothing happened on it since.
    async fn handed_over(
        &self,
        l: &BranchLease,
        head_commit: &str,
        manifest: Option<&CasManifest>,
    ) -> ApiResult<bool> {
        if l.holder_node_id.is_some() || l.base_commit.as_deref() != Some(head_commit) {
            return Ok(false);
        }
        let kept = db::leases::latest_snapshot(&self.state.db, l.project_id, &l.branch).await?;
        let plain = |m: &CasManifest| CasManifest {
            seq: 0,
            branch: String::new(),
            ..m.clone()
        };
        Ok(match (kept, manifest) {
            (Some((_, kept)), Some(m)) => plain(&kept) == plain(m) && kept.seq == l.latest_seq,
            (None, None) => l.latest_seq == 0,
            _ => false,
        })
    }

    async fn store_reconciled(
        &self,
        l: &mut BranchLease,
        node_id: Option<NodeId>,
        head_commit: &str,
        manifest: Option<CasManifest>,
        now: i64,
    ) -> ApiResult<()> {
        let mut tx = db::begin_write(&self.state.db).await?;
        // Re-read inside the write transaction to pick up concurrent CAS commits.
        if let Some(cur) = db::leases::get(&mut *tx, l.project_id, &l.branch).await? {
            l.latest_seq = cur.latest_seq;
            l.active_count = cur.active_count;
        }
        if l.holder_node_id.is_none() {
            l.holder_node_id = node_id;
        }
        l.base_commit = Some(head_commit.to_owned());
        l.updated_at = now;
        if let Some(mut m) = manifest {
            m.seq = l.latest_seq + 1;
            m.branch = l.branch.clone();
            // Persist the lease first (FK-free, but keeps seq monotonic).
            db::leases::save(&mut *tx, l).await?;
            db::leases::insert_snapshot(&mut *tx, l.project_id, l.lease_epoch, &m, node_id, now)
                .await?;
            l.latest_seq = m.seq;
        }
        db::leases::save(&mut *tx, l).await?;
        tx.commit().await?;
        self.emit_lease(l.project_id, &l.branch).await;
        branches::changed(&self.state, l.project_id);
        Ok(())
    }
}

/// A reviewer chat whose turn just ended or failed.
async fn b_reviewer(db: &sqlx::SqlitePool, bid: BlockId) -> ApiResult<bool> {
    Ok(db::blocks::get(db, bid).await?.is_some_and(|b| {
        b.reviewer && matches!(b.status, BlockStatus::Completed | BlockStatus::Failed)
    }))
}
