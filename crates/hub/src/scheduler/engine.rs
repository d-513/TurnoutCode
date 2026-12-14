//! Scheduling passes: DAG promotion (Layer 1) and branch-lease grants (Layer 2).

use super::{DISPATCH_BACKOFF_MS, Scheduler};
use crate::{
    db::{self, leases::LeaseHold},
    error::{ApiErr, ApiResult},
};
use std::collections::HashMap;
use turnout_protocol::{
    config::RepoConfig,
    events::NoticeLevel,
    ids::{BlockId, NodeId, ProjectId},
    model::{
        Block, BlockStatus, BranchLease, IsolationTier, Node, NodeStatus, SessionPayload,
        Workspace, WorkspaceKind,
    },
    now_ms,
    rpc::{HubRequest, StartBlockSpec},
};

/// Work decided under the scheduler lock, executed (RPCs) after releasing it.
#[derive(Debug)]
pub(crate) enum Action {
    Start {
        node_id: NodeId,
        spec: Box<StartBlockSpec>,
    },
    Flush {
        project_id: ProjectId,
        branch: String,
        from: NodeId,
        lease_epoch: i64,
    },
}

/// Per-pass snapshot of online nodes.
struct PassCtx {
    online: HashMap<NodeId, Node>,
}

impl PassCtx {
    fn runner(&self, id: NodeId) -> Option<&Node> {
        self.online
            .get(&id)
            .filter(|n| n.capabilities.runner.is_some())
    }

    /// Online, but set up to only launch sandboxes: a chat waiting for it would never start.
    fn runs_no_chats(&self, id: NodeId) -> bool {
        self.online
            .get(&id)
            .is_some_and(|n| n.capabilities.runner.is_none())
    }
}

fn supports_harness(n: &Node, b: &Block) -> bool {
    n.capabilities
        .runner
        .as_ref()
        .is_some_and(|r| r.harnesses.is_empty() || r.harnesses.contains(&b.harness))
}

impl Scheduler {
    /// Run scheduling passes until nothing changes (bounded).
    pub async fn schedule(&self) -> ApiResult<()> {
        for _ in 0..8 {
            let actions = {
                let _g = self.lock.lock().await;
                self.plan_pass().await?
            };
            if actions.is_empty() {
                break;
            }
            self.execute(actions).await;
        }
        Ok(())
    }

    async fn plan_pass(&self) -> ApiResult<Vec<Action>> {
        let db = &self.state.db;
        let now = now_ms();
        let mut actions = Vec::new();

        // Layer 1: blocked -> queued_for_lease once every DAG parent is completed/merged.
        for b in db::blocks::list_by_status(db, BlockStatus::Blocked).await? {
            if db::blocks::unsatisfied_parent_count(db, b.id).await? == 0 {
                db::blocks::set_status(db, b.id, BlockStatus::QueuedForLease, now).await?;
                self.emit_block(b.id).await;
            }
        }

        // Layer 2: branch leases, FIFO by block creation.
        let ctx = PassCtx {
            online: db::nodes::list_by_status(db, NodeStatus::Online)
                .await?
                .into_iter()
                .map(|n| (n.id, n))
                .collect(),
        };
        let backoff: HashMap<BlockId, i64> = {
            let mut b = self.backoff.lock().unwrap();
            b.retain(|_, until| *until > now);
            b.clone()
        };
        for b in db::blocks::list_by_status(db, BlockStatus::QueuedForLease).await? {
            if backoff.contains_key(&b.id) {
                continue;
            }
            if let Some(a) = self.try_grant(&ctx, &b, now).await? {
                actions.push(a);
            }
        }
        Ok(actions)
    }

    async fn pick_node(
        &self,
        ctx: &PassCtx,
        b: &Block,
        lease: &BranchLease,
        queued_for: Option<NodeId>,
        sandbox_only: bool,
    ) -> Option<NodeId> {
        let allowed = |n: &Node| !sandbox_only || n.isolation_tier == IsolationTier::Sandboxed;
        if let Some(n) = queued_for
            .or(b.target_node_id)
            .filter(|n| !ctx.runs_no_chats(*n))
            .filter(|n| ctx.runner(*n).is_none_or(allowed))
        {
            return ctx.runner(n).map(|n| n.id);
        }
        if let Some(h) = lease.holder_node_id
            && let Some(n) = ctx.runner(h)
            && supports_harness(n, b)
            && allowed(n)
        {
            return Some(h);
        }
        let mut cands: Vec<&Node> = ctx
            .online
            .values()
            .filter(|n| supports_harness(n, b) && allowed(n))
            .collect();
        cands.sort_by_key(|n| n.id);
        cands.first().map(|n| n.id)
    }

    async fn try_grant(&self, ctx: &PassCtx, b: &Block, now: i64) -> ApiResult<Option<Action>> {
        let db = &self.state.db;
        db::leases::ensure(db, b.project_id, &b.branch, now).await?;
        let lease = db::leases::get(db, b.project_id, &b.branch)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
        let entry = db::leases::queue_entry_for_block(db, b.id).await?;
        let Some(node) = self
            .pick_node(
                ctx,
                b,
                &lease,
                entry.as_ref().map(|e| e.target_node_id),
                db::blocks::sandbox_only(db, b.id).await?,
            )
            .await
        else {
            return Ok(None); // no eligible node online: stay queued
        };

        // FIFO: entries ahead of us belonging to *other online* nodes win.
        let queue = db::leases::queue_for_branch(db, b.project_id, &b.branch).await?;
        let mut ahead = false;
        for q in &queue {
            if q.block_id == b.id {
                break;
            }
            if q.target_node_id != node && ctx.runner(q.target_node_id).is_some() {
                ahead = true;
                break;
            }
        }
        let key = (b.project_id, b.branch.clone());
        let transferring = self.transfers.lock().unwrap().contains(&key);
        let free = match lease.holder_node_id {
            None => true,
            Some(h) => h == node || lease.active_count == 0,
        };

        if free && !ahead && !transferring {
            if let Some(h) = lease.holder_node_id
                && h != node
                && ctx.online.contains_key(&h)
            {
                // Idle lease on another (reachable) node: flush its final snapshot first.
                self.transfers.lock().unwrap().insert(key);
                if entry.is_none() {
                    db::leases::enqueue(db, b.project_id, &b.branch, b.id, node, now).await?;
                }
                return Ok(Some(Action::Flush {
                    project_id: b.project_id,
                    branch: b.branch.clone(),
                    from: h,
                    lease_epoch: lease.lease_epoch,
                }));
            }
            return self.grant(b, node, &lease, now).await.map(Some);
        }

        if entry.is_none() {
            db::leases::enqueue(db, b.project_id, &b.branch, b.id, node, now).await?;
            self.emit_lease(b.project_id, &b.branch).await;
        }
        Ok(None)
    }

    /// Grant `lease` to `node` for block `b` (caller holds the lock) and mark it running.
    pub(crate) async fn grant(
        &self,
        b: &Block,
        node: NodeId,
        lease: &BranchLease,
        now: i64,
    ) -> ApiResult<Action> {
        let db = &self.state.db;
        db::leases::insert_hold(
            db,
            &LeaseHold {
                block_id: b.id,
                project_id: b.project_id,
                branch: b.branch.clone(),
                node_id: node,
                lease_epoch: lease.lease_epoch,
                acquired_at: now,
            },
        )
        .await?;
        db::leases::set_holder(db, b.project_id, &b.branch, Some(node), now).await?;
        db::leases::refresh_active_count(db, b.project_id, &b.branch, now).await?;
        db::leases::dequeue_block(db, b.id).await?;
        db::blocks::set_target(db, b.id, Some(node), now).await?;
        // From here on it stays on this kind of node, unless the user moves it.
        let sandboxed = db::nodes::get(db, node)
            .await?
            .is_some_and(|n| n.isolation_tier == IsolationTier::Sandboxed);
        db::blocks::set_sandbox_only(db, b.id, sandboxed).await?;
        db::blocks::set_status(db, b.id, BlockStatus::Running, now).await?;
        self.emit_block(b.id).await;
        self.emit_lease(b.project_id, &b.branch).await;
        let block = db::blocks::get(db, b.id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("block {}", b.id)))?;
        let spec = self.build_spec(block, node, lease.lease_epoch, now).await?;
        Ok(Action::Start {
            node_id: node,
            spec: Box::new(spec),
        })
    }

    pub(crate) async fn build_spec(
        &self,
        block: Block,
        node: NodeId,
        lease_epoch: i64,
        now: i64,
    ) -> ApiResult<StartBlockSpec> {
        let db = &self.state.db;
        let project = db::projects::get(db, block.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", block.project_id)))?;
        // Mirrors created before initial-commit seeding (or whose origin was empty) may
        // still be unborn; give them a base commit before a node checks them out.
        if self.state.repos.exists(project.id).await
            && let Err(e) = self
                .state
                .repos
                .ensure_initial_commit(project.id, &project.default_branch)
                .await
        {
            tracing::warn!(project_id = %project.id, error = %e, "seeding initial commit failed");
        }
        // Branches only origin has so far: the node fetches from the Hub's.
        for b in [Some(&block.branch), block.parent_branch.as_ref()] {
            if let Some(b) = b
                && let Err(e) = self.state.repos.ensure_local(project.id, b).await
            {
                tracing::warn!(project_id = %project.id, branch = %b, error = %e, "creating the Hub's copy failed");
            }
        }

        // Deterministic port slot: reuse the branch workspace's slot or reserve a new one.
        let slot = match db::workspaces::get(db, node, block.project_id, &block.branch).await? {
            Some(w) => w.slot_id,
            None => {
                let slot = db::workspaces::next_free_slot(db, node).await?;
                let tier = db::nodes::get(db, node).await?.map(|n| n.isolation_tier);
                db::workspaces::upsert(
                    db,
                    &Workspace {
                        node_id: node,
                        project_id: block.project_id,
                        branch: block.branch.clone(),
                        path: String::new(),
                        slot_id: slot,
                        kind: if tier == Some(IsolationTier::Sandboxed) {
                            WorkspaceKind::Clone
                        } else {
                            WorkspaceKind::Worktree
                        },
                        updated_at: now,
                    },
                )
                .await?;
                slot
            }
        };

        // Moving compute: hydrate the latest snapshot unless this node produced it.
        let restore_snapshot = db::leases::latest_snapshot(db, block.project_id, &block.branch)
            .await?
            .filter(|(meta, _)| meta.created_by_node != Some(node))
            .map(|(_, m)| m)
            // Nothing uncommitted: the branch itself has it all, and may have moved past
            // `base_commit` since (merged on the Hub).
            .filter(|m| !m.files.is_empty() || !m.deleted.is_empty() || !m.env_files.is_empty());

        // Pending input: user prompts / handoff context since the last agent message.
        let events = db::events::recent(db, block.id, 100).await?;
        let last_agent = events
            .iter()
            .rposition(|e| matches!(e.payload, SessionPayload::AgentMsg { .. }));
        let delivered = self
            .delivered
            .lock()
            .unwrap()
            .get(&block.id)
            .copied()
            .unwrap_or(0);
        let pending: Vec<_> = events[last_agent.map_or(0, |i| i + 1)..]
            .iter()
            .filter(|e| e.seq > delivered)
            .collect();

        let mut prompts: Vec<&str> = pending
            .iter()
            .filter_map(|e| match &e.payload {
                SessionPayload::UserPrompt { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if self.replay.lock().unwrap().remove(&block.id) && prompts.is_empty() {
            prompts.extend(events.iter().rev().find_map(|e| match &e.payload {
                SessionPayload::UserPrompt { text } => Some(text.as_str()),
                _ => None,
            }));
        }
        let handoff_context = pending.iter().rev().find_map(|e| match &e.payload {
            SessionPayload::Handoff { context, .. } => Some((e.seq, context.clone())),
            _ => None,
        });
        // Not among `pending`: what the stopped agent still had to say may come after it.
        let moved = match db::blocks::pending_move(db, block.id).await? {
            Some(seq) => db::events::list(db, block.id, seq - 1, 1)
                .await?
                .into_iter()
                .find_map(|e| match e.payload {
                    SessionPayload::Moved { context, .. } if !context.is_empty() => {
                        Some((e.seq, context))
                    }
                    _ => None,
                }),
            None => None,
        };
        // Each tells the whole story up to then, so the later one is enough.
        let handoff_context = handoff_context
            .into_iter()
            .chain(moved)
            .max_by_key(|(seq, _)| *seq)
            .map(|(_, context)| context);

        Ok(StartBlockSpec {
            harness_profile_id: db::harness::binding_for(db, block.harness).await?,
            block,
            project,
            lease_epoch,
            slot_id: u16::try_from(slot).unwrap_or(u16::MAX),
            repo_config: RepoConfig::default(),
            restore_snapshot,
            prompt: (!prompts.is_empty()).then(|| prompts.join("\n\n")),
            handoff_context,
        })
    }

    pub(crate) async fn execute(&self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Start { node_id, spec } => {
                    let bid = spec.block.id;
                    match self
                        .dispatch
                        .request(node_id, HubRequest::StartBlock(*spec))
                        .await
                    {
                        Ok(_) => {
                            self.backoff.lock().unwrap().remove(&bid);
                            if let Ok(ev) = db::events::recent(&self.state.db, bid, 1).await
                                && let Some(last) = ev.last()
                            {
                                self.delivered.lock().unwrap().insert(bid, last.seq);
                            }
                        }
                        Err(e) => {
                            tracing::warn!(%bid, %node_id, code = %e.code, msg = %e.message, "StartBlock failed; re-queueing");
                            if let Err(err) = self.rollback_start(bid, node_id).await {
                                tracing::error!(%bid, error = %err, "rollback failed");
                            }
                            self.backoff
                                .lock()
                                .unwrap()
                                .insert(bid, now_ms() + DISPATCH_BACKOFF_MS);
                            self.notice(
                                NoticeLevel::Warn,
                                format!(
                                    "could not start block {bid} on node {node_id}: {}",
                                    e.message
                                ),
                            );
                        }
                    }
                }
                Action::Flush {
                    project_id,
                    branch,
                    from,
                    lease_epoch,
                } => {
                    self.best_effort(
                        from,
                        HubRequest::FlushAndRelease {
                            project_id,
                            branch: branch.clone(),
                            lease_epoch,
                        },
                    )
                    .await;
                    {
                        let _g = self.lock.lock().await;
                        let db = &self.state.db;
                        if let Ok(Some(l)) = db::leases::get(db, project_id, &branch).await
                            && l.holder_node_id == Some(from)
                            && l.active_count == 0
                        {
                            let _ = db::leases::set_holder(db, project_id, &branch, None, now_ms())
                                .await;
                            self.emit_lease(project_id, &branch).await;
                        }
                    }
                    self.transfers.lock().unwrap().remove(&(project_id, branch));
                }
            }
        }
    }

    async fn rollback_start(&self, bid: BlockId, node: NodeId) -> ApiResult<()> {
        let _g = self.lock.lock().await;
        let db = &self.state.db;
        if let Some(h) = db::leases::get_hold(db, bid).await?
            && h.node_id == node
        {
            self.release_hold(bid).await?;
        }
        if let Some(b) = db::blocks::get(db, bid).await?
            && b.status == BlockStatus::Running
        {
            db::blocks::set_status(db, bid, BlockStatus::QueuedForLease, now_ms()).await?;
            self.emit_block(bid).await;
        }
        Ok(())
    }

    /// Drop a block's lease hold (idempotent). Caller holds the lock.
    pub(crate) async fn release_hold(&self, bid: BlockId) -> ApiResult<Option<LeaseHold>> {
        let db = &self.state.db;
        let h = db::leases::delete_hold(db, bid).await?;
        if let Some(h) = &h {
            db::leases::refresh_active_count(db, h.project_id, &h.branch, now_ms()).await?;
            self.emit_lease(h.project_id, &h.branch).await;
        }
        Ok(h)
    }

    /// Submit a block for execution: `blocked` (DAG) or `queued_for_lease`, then schedule.
    pub async fn submit(&self, bid: BlockId) -> ApiResult<Block> {
        {
            let _g = self.lock.lock().await;
            let db = &self.state.db;
            let b = db::blocks::get(db, bid)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("block {bid}")))?;
            match b.status {
                BlockStatus::Planned | BlockStatus::Failed | BlockStatus::Completed => {
                    let next = if db::blocks::unsatisfied_parent_count(db, bid).await? > 0 {
                        BlockStatus::Blocked
                    } else {
                        BlockStatus::QueuedForLease
                    };
                    db::blocks::set_status(db, bid, next, now_ms()).await?;
                    self.backoff.lock().unwrap().remove(&bid);
                    self.emit_block(bid).await;
                }
                BlockStatus::Merged => {
                    return Err(ApiErr::Conflict("block is already merged".into()));
                }
                // A finished turn waiting for review (no hold): the user wrote back.
                BlockStatus::NeedsApproval if db::leases::get_hold(db, bid).await?.is_none() => {
                    db::blocks::set_status(db, bid, BlockStatus::QueuedForLease, now_ms()).await?;
                    self.emit_block(bid).await;
                }
                // Already scheduled / running.
                _ => {}
            }
        }
        self.schedule().await?;
        db::blocks::get(&self.state.db, bid)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("block {bid}")))
    }
}
