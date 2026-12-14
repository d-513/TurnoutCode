//! `DaemonHandler` bodies: handshake, daemon events, daemon requests.

use super::{Scheduler, api_to_rpc, ops::NewBlock, rpc_err};
use crate::{
    branches, crypto, db,
    db::leases::LeaseHold,
    error::{ApiErr, ApiResult},
};
use std::time::Duration;
use turnout_protocol::{
    PROTOCOL_VERSION,
    cas::CasManifest,
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{
        BlockKind, BlockStatus, BranchLease, HarnessKind, IsolationTier, Node, NodeStatus,
        SessionPayload,
    },
    now_ms,
    rpc::{
        DaemonEvent, DaemonRequest, Hello, HubResponse, Json, ReconcileOutcome, RpcResult, Welcome,
        rpc_error_codes as codes,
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
                | ApiErr::BadRequest(m)
                | ApiErr::Conflict(m)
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
        let (node_id, parent, token_name, existing) = if let Some(tok) = hello.join_token.as_deref()
        {
            let grant = db::join_tokens::consume(db, &crypto::hash_token(tok), now)
                .await?
                .ok_or_else(|| ApiErr::BadRequest("invalid, used or expired join token".into()))?;
            let existing = db::nodes::get(db, grant.node_id).await?;
            (
                grant.node_id,
                grant.parent_node_id,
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
            (id, n.parent_node_id, None, Some(n))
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
            // Provider-spawned children are always sandboxed (blueprint §3).
            isolation_tier: if parent.is_some() {
                IsolationTier::Sandboxed
            } else {
                hello.isolation_tier
            },
            capabilities: hello.capabilities,
            provider_instance: existing.and_then(|n| n.provider_instance),
            status: NodeStatus::Online,
            last_seen_at: now,
        };
        let mut tx = db::begin_write(db).await?;
        db::nodes::clear_endpoint_except(&mut *tx, &endpoint_id, node_id).await?;
        db::nodes::upsert(&mut *tx, &node).await?;
        tx.commit().await?;
        self.emit_node(node_id).await;
        tracing::info!(%node_id, name = %node.name, "node online");
        // Let the transport register the connection before dispatching work to it.
        self.schedule_soon(Duration::from_millis(250));
        Ok(Welcome {
            node_id,
            parent_node_id: parent,
            hub_version: env!("CARGO_PKG_VERSION").into(),
        })
    }

    pub(crate) async fn handle_disconnect(&self, node_id: NodeId) {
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

    /// Whether `node_id` may report on block `bid` (fencing after Force Unlock / moves).
    async fn owns_block(&self, node_id: NodeId, bid: BlockId) -> ApiResult<bool> {
        let db = &self.state.db;
        if let Some(h) = db::leases::get_hold(db, bid).await? {
            return Ok(h.node_id == node_id);
        }
        Ok(db::blocks::get(db, bid).await?.is_some_and(|b| {
            b.target_node_id == Some(node_id) && b.status != BlockStatus::QueuedForLease
        }))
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
            } => {
                self.apply_block_status(node_id, block_id, status, detail)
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
                let Some(stored) =
                    db::events::append(db, ev.id, b.id, &ev.payload, ev.created_at).await?
                else {
                    return Ok(()); // duplicate (daemon retry / outbox replay)
                };
                self.state.live.settle(&stored);
                self.state
                    .emit(ServerEvent::SessionEventAppended { event: stored });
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
                    SessionPayload::ApprovalReq { .. } if b.status == BlockStatus::Running => {
                        let _g = self.lock.lock().await;
                        db::blocks::set_status(db, b.id, BlockStatus::NeedsApproval, now).await?;
                        self.emit_block(b.id).await;
                    }
                    SessionPayload::ApprovalRes { .. }
                        if b.status == BlockStatus::NeedsApproval
                            && db::leases::get_hold(db, b.id).await?.is_some() =>
                    {
                        let _g = self.lock.lock().await;
                        db::blocks::set_status(db, b.id, BlockStatus::Running, now).await?;
                        self.emit_block(b.id).await;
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
            DaemonEvent::Live(chunk) => {
                let hold = db::leases::get_hold(db, chunk.block_id).await?;
                if hold.is_some_and(|h| h.node_id == node_id) && self.state.live.append(&chunk) {
                    self.state.emit(ServerEvent::Live { chunk });
                }
            }
            DaemonEvent::WorkspaceReady(mut w) => {
                w.node_id = node_id; // a node only reports its own workspaces
                w.updated_at = now;
                let mut tx = db::begin_write(db).await?;
                db::workspaces::delete_slot_conflict(&mut *tx, &w).await?;
                db::workspaces::upsert(&mut *tx, &w).await?;
                tx.commit().await?;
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

    /// Apply a daemon-reported block status (fenced to the owning node).
    pub async fn apply_block_status(
        &self,
        node_id: NodeId,
        bid: BlockId,
        status: BlockStatus,
        detail: Option<String>,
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
            if b.status.is_terminal()
                && !(b.status == BlockStatus::Completed && status == BlockStatus::Merged)
            {
                return Ok(());
            }
            let now = now_ms();
            let next = match status {
                BlockStatus::Running | BlockStatus::NeedsApproval => Some(status),
                BlockStatus::Completed => {
                    self.release_hold(bid).await?;
                    db::blocks::set_pending_move(db, bid, None).await?;
                    if b.status == BlockStatus::NeedsApproval
                        && db::leases::get_hold(db, bid).await?.is_none()
                    {
                        None // already parked at an approval gate
                    } else if b.kind == BlockKind::Merge
                        && db::merges::request_for(db, bid)
                            .await?
                            .is_some_and(|r| r.auto_finish)
                    {
                        // Stays `running` until the merge is done or needs the user.
                        finish = true;
                        Some(BlockStatus::Running)
                    } else {
                        let gated = b.kind == BlockKind::Merge
                            || db::blocks::children_of(db, bid)
                                .await?
                                .iter()
                                .any(|d| d.require_approval);
                        Some(if gated {
                            BlockStatus::NeedsApproval
                        } else {
                            BlockStatus::Completed
                        })
                    }
                }
                BlockStatus::Failed | BlockStatus::Merged => {
                    // Whatever it was given may never have been worked on.
                    self.delivered.lock().unwrap().remove(&bid);
                    self.release_hold(bid).await?;
                    Some(status)
                }
                // Scheduler-owned states are never set by daemons.
                BlockStatus::Planned | BlockStatus::Blocked | BlockStatus::QueuedForLease => None,
            };
            if let Some(s) = next
                && s != b.status
            {
                db::blocks::set_status(db, bid, s, now).await?;
                self.emit_block(bid).await;
            }
            next.is_some()
        };
        if status == BlockStatus::Failed
            && let Some(d) = detail
        {
            let title = db::blocks::get(db, bid)
                .await?
                .map_or_else(|| "A chat".into(), |b| b.title);
            self.notice(NoticeLevel::Error, format!("\"{title}\" stopped: {d}"));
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
        match req {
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
            DaemonRequest::AcquireLease {
                project_id,
                branch,
                block_id,
            } => self
                .acquire_local(node_id, project_id, &branch, block_id)
                .await
                .map(HubResponse::Lease),
            DaemonRequest::ReleaseLease {
                project_id,
                branch,
                block_id,
                lease_epoch,
            } => {
                let lease = self
                    .release_remote(node_id, project_id, &branch, block_id, lease_epoch)
                    .await?;
                self.schedule_soon(Duration::from_millis(0));
                Ok(HubResponse::Lease(lease))
            }
            DaemonRequest::SwitchBranch {
                block_id,
                branch,
                new_from,
            } => self
                .agent_switch(node_id, block_id, branch, new_from)
                .await
                .map(HubResponse::Switched)
                .map_err(api_to_rpc),
            DaemonRequest::MoveToNode { block_id, node } => self
                .agent_move(node_id, block_id, &node)
                .await
                .map(|()| HubResponse::Ack)
                .map_err(api_to_rpc),
            DaemonRequest::Overview { block_id } => self
                .overview(node_id, block_id)
                .await
                .map(HubResponse::Overview)
                .map_err(api_to_rpc),
            DaemonRequest::FetchHarnessProfileOf { harness } => {
                let profile_id = db::harness::binding_for(db, harness)
                    .await
                    .map_err(|e| api_to_rpc(e.into()))?
                    .ok_or_else(|| {
                        rpc_err(codes::NOT_FOUND, format!("harness profile for {harness}"))
                    })?;
                Box::pin(
                    self.handle_request(node_id, DaemonRequest::FetchHarnessProfile { profile_id }),
                )
                .await
            }
            DaemonRequest::FetchHarnessProfile { profile_id } => {
                // An agent in a sandbox can ask as its node: only logins its chats use.
                let sandbox = db::nodes::get(db, node_id)
                    .await
                    .map_err(|e| api_to_rpc(e.into()))?
                    .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed);
                if sandbox
                    && !db::harness::used_on_node(db, profile_id, node_id)
                        .await
                        .map_err(|e| api_to_rpc(e.into()))?
                {
                    return Err(rpc_err(
                        codes::NOT_FOUND,
                        format!("no chat on this node uses profile {profile_id}"),
                    ));
                }
                let blob = db::harness::get_blob(db, profile_id)
                    .await
                    .map_err(|e| api_to_rpc(e.into()))?
                    .ok_or_else(|| {
                        rpc_err(codes::NOT_FOUND, format!("harness profile {profile_id}"))
                    })?;
                let key = crypto::SecretKey::from_hex(&self.state.config.secret_key)
                    .map_err(|e| rpc_err(codes::INTERNAL, e.to_string()))?;
                let secret = crypto::decrypt_profile(&key, profile_id, &blob)
                    .map_err(|e| rpc_err(codes::INTERNAL, e.to_string()))?;
                Ok(HubResponse::HarnessProfile(Json(secret)))
            }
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
        let internal = |e: sqlx::Error| rpc_err(codes::INTERNAL, e.to_string());
        let now = now_ms();
        let mut tx = db::begin_write(&self.state.db).await.map_err(internal)?;
        let mut lease = db::leases::get(&mut *tx, project_id, &manifest.branch)
            .await
            .map_err(internal)?
            .ok_or_else(|| rpc_err(codes::NOT_LEASE_HOLDER, "no lease for branch"))?;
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
        self.emit_lease(project_id, &manifest.branch).await;
        branches::changed(&self.state, project_id);
        Ok(manifest.seq)
    }

    /// `DaemonRequest::AcquireLease`: local parallel block on the current holder.
    async fn acquire_local(
        &self,
        node_id: NodeId,
        project_id: ProjectId,
        branch: &str,
        block_id: BlockId,
    ) -> RpcResult<BranchLease> {
        let _g = self.lock.lock().await;
        let db = &self.state.db;
        let inner = async {
            let b = db::blocks::get(db, block_id)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("block {block_id}")))?;
            if b.project_id != project_id || b.branch != branch {
                return Err(ApiErr::BadRequest("block is on another branch".into()));
            }
            let now = now_ms();
            db::leases::ensure(db, project_id, branch, now).await?;
            let lease = db::leases::get(db, project_id, branch)
                .await?
                .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease vanished")))?;
            let online: Vec<NodeId> = db::nodes::list_by_status(db, NodeStatus::Online)
                .await?
                .into_iter()
                .map(|n| n.id)
                .collect();
            let others_waiting = db::leases::queue_for_branch(db, project_id, branch)
                .await?
                .iter()
                .any(|q| q.target_node_id != node_id && online.contains(&q.target_node_id));
            let transferring = self
                .transfers
                .lock()
                .unwrap()
                .contains(&(project_id, branch.to_owned()));
            let ok = match lease.holder_node_id {
                Some(h) if h == node_id => !transferring,
                None => !others_waiting && !transferring,
                Some(_) => lease.active_count == 0 && !others_waiting && !transferring,
            };
            if !ok {
                return Ok(None);
            }
            db::leases::insert_hold(
                db,
                &LeaseHold {
                    block_id,
                    project_id,
                    branch: branch.to_owned(),
                    node_id,
                    lease_epoch: lease.lease_epoch,
                    acquired_at: now,
                },
            )
            .await?;
            db::leases::set_holder(db, project_id, branch, Some(node_id), now).await?;
            db::leases::refresh_active_count(db, project_id, branch, now).await?;
            db::leases::dequeue_block(db, block_id).await?;
            db::blocks::set_target(db, block_id, Some(node_id), now).await?;
            db::blocks::set_status(db, block_id, BlockStatus::Running, now).await?;
            self.emit_block(block_id).await;
            self.emit_lease(project_id, branch).await;
            Ok(db::leases::get(db, project_id, branch).await?)
        };
        match inner.await {
            Ok(Some(l)) => Ok(l),
            Ok(None) => Err(rpc_err(
                codes::NOT_LEASE_HOLDER,
                "branch is leased to another node",
            )),
            Err(e) => Err(api_to_rpc(e)),
        }
    }

    async fn release_remote(
        &self,
        node_id: NodeId,
        project_id: ProjectId,
        branch: &str,
        block_id: BlockId,
        lease_epoch: i64,
    ) -> RpcResult<BranchLease> {
        let _g = self.lock.lock().await;
        let db = &self.state.db;
        let lease = db::leases::get(db, project_id, branch)
            .await
            .map_err(|e| api_to_rpc(e.into()))?
            .ok_or_else(|| rpc_err(codes::NOT_FOUND, "no lease for branch"))?;
        if lease_epoch != lease.lease_epoch {
            return Err(rpc_err(
                codes::STALE_EPOCH,
                format!("epoch {lease_epoch} != current {}", lease.lease_epoch),
            ));
        }
        if let Some(h) = db::leases::get_hold(db, block_id)
            .await
            .map_err(|e| api_to_rpc(e.into()))?
        {
            if h.node_id != node_id {
                return Err(rpc_err(
                    codes::NOT_LEASE_HOLDER,
                    "hold belongs to another node",
                ));
            }
            self.release_hold(block_id).await.map_err(api_to_rpc)?;
        }
        db::leases::get(db, project_id, branch)
            .await
            .map_err(|e| api_to_rpc(e.into()))?
            .ok_or_else(|| rpc_err(codes::NOT_FOUND, "no lease for branch"))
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
        let db = &self.state.db;
        let node = db::nodes::get(db, node_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {node_id}")))?;
        db::projects::get(db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        if let Some(m) = &manifest {
            let hashes: Vec<_> = m.blob_hashes().into_iter().cloned().collect();
            if !self.state.vault.missing(&hashes).await.is_empty() {
                return Err(ApiErr::NotFound(
                    "manifest references blobs not in the vault".into(),
                ));
            }
        }
        let now = now_ms();
        let (outcome, notice) = {
            let _g = self.lock.lock().await;
            let lease = db::leases::get(db, project_id, branch).await?;
            let accept = match &lease {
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
                self.store_reconciled(&mut l, node_id, &head_commit, manifest, now)
                    .await?;
                (outcome, None)
            } else {
                // Force Unlock happened (or another node took over): never overwrite.
                let base = format!("{branch}-offline-{}", slug(&node.name));
                let mut q = base.clone();
                let mut i = 2;
                while db::leases::get(db, project_id, &q).await?.is_some() {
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
                self.store_reconciled(&mut l, node_id, &head_commit, manifest, now)
                    .await?;
                // The node has pushed its commits to a side ref: make them a branch.
                if !head_commit.is_empty()
                    && let Err(e) = self
                        .state
                        .repos
                        .create_branch(project_id, &q, &head_commit, false)
                        .await
                {
                    tracing::warn!(branch = %q, error = %e, "quarantined commits are not on the Hub");
                }
                (
                    ReconcileOutcome::Quarantined {
                        branch: q.clone(),
                        merge_block_id: BlockId::new(), // replaced below
                    },
                    Some((q, base_epoch, base_seq)),
                )
            }
        };
        let Some((q, base_epoch, base_seq)) = notice else {
            return Ok(outcome);
        };
        let harness = db::blocks::list_for_branch(db, project_id, branch)
            .await?
            .last()
            .map_or(HarnessKind::ClaudeCode, |b| b.harness);
        let merge = self
            .create_block(NewBlock {
                project_id,
                title: format!("Agent-Managed Merge: {q} -> {branch}"),
                kind: BlockKind::Merge,
                branch: branch.to_owned(),
                parent_branch: Some(q.clone()),
                harness,
                permission_mode: None,
                effort: None,
                target_node_id: None,
                plan_mode: false,
                prompt: Some(format!(
                    "Offline work from node `{}` (base epoch {base_epoch}, seq {base_seq}, head \
                     {head_commit}) was quarantined into `{q}` because `{branch}` was force-unlocked. \
                     Merge `{q}` into `{branch}`: fast-forward if clean, otherwise resolve conflicts \
                     preserving the intent of both sides, run the repo check_cmd, then stop for approval.",
                    node.name
                )),
                depends_on: vec![],
                submit: false,
            })
            .await?;
        self.notice(
            NoticeLevel::Warn,
            format!(
                "Offline work from {} on {branch} quarantined into {q}",
                node.name
            ),
        );
        Ok(ReconcileOutcome::Quarantined {
            branch: q,
            merge_block_id: merge.id,
        })
    }

    async fn store_reconciled(
        &self,
        l: &mut BranchLease,
        node_id: NodeId,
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
            l.holder_node_id = Some(node_id);
        }
        l.base_commit = Some(head_commit.to_owned());
        l.updated_at = now;
        if let Some(mut m) = manifest {
            m.seq = l.latest_seq + 1;
            m.branch = l.branch.clone();
            // Persist the lease first (FK-free, but keeps seq monotonic).
            db::leases::save(&mut *tx, l).await?;
            db::leases::insert_snapshot(
                &mut *tx,
                l.project_id,
                l.lease_epoch,
                &m,
                Some(node_id),
                now,
            )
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
