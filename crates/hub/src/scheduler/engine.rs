//! Scheduling passes: DAG promotion (Layer 1) and branch-lease grants (Layer 2).

use super::{DISPATCH_BACKOFF_MS, Scheduler};
use crate::{
    db::{self, leases::LeaseHold},
    error::{ApiErr, ApiResult},
    history,
};
use std::collections::HashMap;
use turnout_protocol::{
    cas::CasManifest,
    config::RepoConfig,
    events::NoticeLevel,
    ids::{BlockId, NodeId, ProjectId, UserId},
    model::{
        Block, BlockStatus, BranchLease, IsolationTier, Node, NodeStatus, SessionEvent,
        SessionPayload, StepKind, Work, Workspace, WorkspaceKind,
    },
    now_ms,
    rpc::{HubRequest, RpcError, StartBlockSpec, rpc_error_codes},
};

/// Work decided under the scheduler lock, executed (RPCs) after releasing it.
#[derive(Debug)]
pub(crate) enum Action {
    Start {
        node_id: NodeId,
        spec: Box<StartBlockSpec>,
        /// `blocks.delivered_seq` before this, in case it doesn't arrive.
        delivered: i64,
    },
    Flush {
        project_id: ProjectId,
        branch: String,
        from: NodeId,
        lease_epoch: i64,
    },
}

/// Per-pass snapshot of online nodes (each tagged with its owning user).
struct PassCtx {
    online: HashMap<NodeId, (Node, Option<UserId>)>,
}

impl PassCtx {
    fn runner(&self, id: NodeId) -> Option<&Node> {
        self.online
            .get(&id)
            .map(|(n, _)| n)
            .filter(|n| n.capabilities.runner.is_some())
    }

    fn runner_for(&self, id: NodeId, owner: Option<UserId>) -> Option<&Node> {
        let (n, node_owner) = self.online.get(&id)?;
        n.capabilities.runner.as_ref()?;
        if owner.is_some() && *node_owner != owner {
            return None;
        }
        Some(n)
    }

    /// Online, but set up to only launch sandboxes: a chat waiting for it would never start.
    fn runs_no_chats(&self, id: NodeId) -> bool {
        self.online
            .get(&id)
            .is_some_and(|(n, _)| n.capabilities.runner.is_none())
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
        self.start_pending_commits().await?;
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
            online: db::nodes::list_by_status_with_owner(db, NodeStatus::Online)
                .await?
                .into_iter()
                .map(|(n, owner)| (n.id, (n, owner)))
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
        owner: Option<UserId>,
        b: &Block,
        lease: &BranchLease,
        queued_for: Option<NodeId>,
        sandbox_only: bool,
    ) -> Option<NodeId> {
        let allowed = |n: &Node| !sandbox_only || n.isolation_tier == IsolationTier::Sandboxed;
        if let Some(n) = queued_for
            .or(b.target_node_id)
            .filter(|n| !ctx.runs_no_chats(*n))
            .filter(|n| ctx.runner_for(*n, owner).is_none_or(allowed))
        {
            return ctx.runner_for(n, owner).map(|n| n.id);
        }
        if let Some(h) = lease.holder_node_id
            && let Some(n) = ctx.runner_for(h, owner)
            && supports_harness(n, b)
            && allowed(n)
        {
            return Some(h);
        }
        let mut cands: Vec<&Node> = ctx
            .online
            .values()
            .filter(|(_, node_owner)| owner.is_none() || *node_owner == owner)
            .map(|(n, _)| n)
            .filter(|n| supports_harness(n, b) && allowed(n))
            .collect();
        cands.sort_by_key(|n| n.id);
        cands.first().map(|n| n.id)
    }

    async fn try_grant(&self, ctx: &PassCtx, b: &Block, now: i64) -> ApiResult<Option<Action>> {
        let db = &self.state.db;
        let owner = self.state.project_owner(b.project_id).await;
        db::leases::ensure(db, b.project_id, &b.branch, now).await?;
        let lease = db::leases::get(db, b.project_id, &b.branch)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
        let entry = db::leases::queue_entry_for_block(db, b.id).await?;
        let Some(node) = self
            .pick_node(
                ctx,
                owner,
                b,
                &lease,
                entry.as_ref().map(|e| e.target_node_id),
                db::blocks::sandbox_only(db, b.id).await?,
            )
            .await
        else {
            return Ok(None); // no eligible node online: stay queued
        };

        // An old folder there is to be deleted first.
        if db::deleted::removal(db, node, b.project_id, &b.branch)
            .await?
            .is_some()
        {
            return Ok(None);
        }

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
        // Opened by a chat on another branch, or edited on the Hub with no node folder yet.
        // An edit session on a node counts in `active_count`, so chats on that same node can run
        // alongside it while chats on other nodes wait.
        let hub_edit = lease.holder_node_id.is_none()
            && db::edits::on(db, b.project_id, &b.branch).await?.is_some();
        let opened = db::leases::lock_on(db, b.project_id, &b.branch)
            .await?
            .is_some_and(|l| l.block_id != b.id)
            || hub_edit;
        let free = match lease.holder_node_id {
            _ if opened => false,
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
            // Its holder can't be asked any more.
            if let Some(h) = lease.holder_node_id.filter(|h| *h != node)
                && let Some(u) = self.stuck(b.project_id, &b.branch).await?
            {
                let at = db::nodes::get(db, h)
                    .await?
                    .map_or_else(|| "another node".into(), |n| n.name);
                let why = format!(
                    "a {u} is not finished on {}, and that can only be done where it was \
                     started: on {at}, which is offline.",
                    b.branch
                );
                self.refuse_start(b, &why).await?;
                return Ok(None);
            }
            return self.start(b, node, &lease, now).await.map(Some);
        }

        if entry.is_none() {
            db::leases::enqueue(db, b.project_id, &b.branch, b.id, node, now).await?;
            self.emit_lease(b.project_id, &b.branch).await;
        }
        Ok(None)
    }

    /// The operation that is unfinished on `branch`, if it is one that can't be taken along.
    pub(crate) async fn stuck(
        &self,
        p: ProjectId,
        branch: &str,
    ) -> ApiResult<Option<&'static str>> {
        let m = db::leases::latest_snapshot(&self.state.db, p, branch).await?;
        let u = m.and_then(|(_, m)| m.unfinished);
        Ok(u.filter(|u| u.kept.is_none())
            .map(|u| super::merge::op_name(u.kind)))
    }

    /// The chat can't work on its branch as things are. Caller holds the lock.
    async fn refuse_start(&self, b: &Block, why: &str) -> ApiResult<()> {
        let db = &self.state.db;
        db::leases::dequeue_block(db, b.id).await?;
        db::blocks::set_status(db, b.id, BlockStatus::Failed, now_ms()).await?;
        let note = SessionPayload::ToolCall {
            tool_call_id: format!("turnout-branch-{}", now_ms()),
            title: format!("{} can't be taken to this node", b.branch),
            status: "failed".into(),
            raw: serde_json::json!({ "turnout": "branch", "output": why }),
        };
        self.append_event(b.id, note).await?;
        self.emit_block(b.id).await;
        self.notice_project(
            b.project_id,
            NoticeLevel::Warn,
            format!("\"{}\" was not started: {why}", b.title),
        )
        .await;
        Ok(())
    }

    /// [`Self::grant`], with everything the user has said that no agent has been given yet.
    pub(crate) async fn start(
        &self,
        b: &Block,
        node: NodeId,
        lease: &BranchLease,
        now: i64,
    ) -> ApiResult<Action> {
        let db = &self.state.db;
        let last = db::events::latest_message(db, b.id).await?;
        let work = last.as_ref().map(|e| Work {
            turn: e.id,
            harness: b.harness,
            since: now,
            can_steer: None,
        });
        db::blocks::set_work(db, b.id, work.as_ref()).await?;
        let mut spec = self.grant(b, node, lease, now).await?;
        let delivered = db::blocks::delivered(db, b.id).await?;
        let retry = self.replay.lock().unwrap().remove(&b.id);
        spec.prompts = self.undelivered(b.id).await?;
        history::remember_messages(&self.state, b, &spec.prompts).await?;
        spec.turn = last.as_ref().map(|e| e.id);
        if let Some(last) = last {
            db::blocks::set_delivered(db, b.id, last.seq).await?;
            if retry && spec.prompts.is_empty() {
                spec.prompts = self.told(b.id, vec![last]).await?;
                spec.again = true;
            }
            let from = db::blocks::agent(db, b.id).await?;
            db::blocks::set_agent(db, b.id, Some(b.harness)).await?;
            if let Some(from) = from.filter(|a| *a != b.harness) {
                let to = b.harness;
                self.append_event(b.id, SessionPayload::Handoff { from, to })
                    .await?;
            }
        }
        Ok(Action::Start {
            node_id: node,
            spec: Box::new(spec),
            delivered,
        })
    }

    /// Grant `lease` to `node` for block `b` (caller holds the lock) and mark it running.
    pub(crate) async fn grant(
        &self,
        b: &Block,
        node: NodeId,
        lease: &BranchLease,
        now: i64,
    ) -> ApiResult<StartBlockSpec> {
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
        self.build_spec(block, node, lease, now).await
    }

    /// The branch's folder on `node`, until the node says where it is (`WorkspaceReady`).
    pub(crate) async fn reserve_workspace(
        &self,
        node: NodeId,
        p: ProjectId,
        branch: &str,
        now: i64,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        if db::workspaces::get(db, node, p, branch).await?.is_none() {
            let tier = db::nodes::get(db, node).await?.map(|n| n.isolation_tier);
            db::workspaces::upsert(
                db,
                &Workspace {
                    node_id: node,
                    project_id: p,
                    branch: branch.to_owned(),
                    path: String::new(),
                    kind: if tier == Some(IsolationTier::Sandboxed) {
                        WorkspaceKind::Clone
                    } else {
                        WorkspaceKind::Worktree
                    },
                    updated_at: now,
                },
            )
            .await?;
        }
        Ok(())
    }

    /// What `node` hydrates before it works on `branch`, when it takes the branch over from
    /// `lease`'s holder: the latest snapshot, unless it describes this node's own folder, or
    /// another chat (`shared`) works there so its files are newer. Also if nothing is uncommitted
    /// any more, since an old folder there may still have something.
    pub(crate) async fn restore_for(
        &self,
        p: ProjectId,
        branch: &str,
        node: NodeId,
        lease: &BranchLease,
        shared: bool,
    ) -> ApiResult<Option<CasManifest>> {
        let snapshot = db::leases::latest_snapshot(&self.state.db, p, branch).await?;
        Ok(snapshot
            .filter(|(meta, _)| {
                let its_own =
                    meta.created_by_node == Some(node) && lease.holder_node_id == Some(node);
                !shared && !its_own
            })
            .and_then(|(meta, m)| match &m.unfinished {
                // Force-unlocked in the middle of a rebase. Half of it helps nobody, and the branch
                // is as it was before.
                Some(u) if u.kept.is_none() => {
                    (meta.created_by_node != Some(node)).then(|| CasManifest {
                        seq: m.seq,
                        branch: m.branch,
                        ..Default::default()
                    })
                }
                _ => Some(m),
            }))
    }

    /// Without any messages, see [`Self::start`]. `lease`: as it was before `node` got it.
    pub(crate) async fn build_spec(
        &self,
        block: Block,
        node: NodeId,
        lease: &BranchLease,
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
                && db::deleted::get(db, project.id, b).await?.is_none()
                && let Err(e) = self.state.repos.ensure_local(project.id, b).await
            {
                tracing::warn!(project_id = %project.id, branch = %b, error = %e, "creating the Hub's copy failed");
            }
        }

        self.reserve_workspace(node, block.project_id, &block.branch, now)
            .await?;
        let shared = db::leases::users_of_branch(db, block.project_id, &block.branch)
            .await?
            .iter()
            .any(|h| h.block_id != block.id);
        let restore_snapshot = self
            .restore_for(block.project_id, &block.branch, node, lease, shared)
            .await?;

        let open_branches = db::leases::locks_of(db, block.id)
            .await?
            .into_iter()
            .map(|l| l.branch)
            .collect();
        let step = if block.reconciling {
            Some(StepKind::Reconcile)
        } else {
            match db::events::latest_message(db, block.id).await? {
                Some(SessionEvent {
                    payload: SessionPayload::UserPrompt { step, .. },
                    ..
                }) => step,
                _ => None,
            }
        };
        let dashboards = self.dashboard_notes(&block).await?;
        let codegraph_enabled = self
            .state
            .codegraph
            .is_enabled(&self.state.db, project.id)
            .await;
        Ok(StartBlockSpec {
            step,
            merge: self.merge_to_start(&block).await?,
            open_branches,
            block,
            project,
            lease_epoch: lease.lease_epoch,
            repo_config: RepoConfig::default(),
            restore_snapshot,
            prompts: Vec::new(),
            again: false,
            turn: None,
            dashboards,
            codegraph_enabled,
        })
    }

    pub(crate) async fn execute(&self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Start {
                    node_id,
                    spec,
                    delivered,
                } => {
                    let (bid, again) = (spec.block.id, spec.again);
                    self.before_start(&spec).await;
                    match self
                        .dispatch
                        .request(node_id, HubRequest::StartBlock(*spec))
                        .await
                    {
                        Ok(_) => {
                            self.backoff.lock().unwrap().remove(&bid);
                        }
                        Err(e) => {
                            tracing::warn!(%bid, %node_id, code = %e.code, msg = %e.message, "StartBlock failed; re-queueing");
                            if let Err(err) = self.rollback_start(bid, node_id, delivered).await {
                                tracing::error!(%bid, error = %err, "rollback failed");
                            }
                            if again {
                                self.replay.lock().unwrap().insert(bid);
                            }
                            self.backoff
                                .lock()
                                .unwrap()
                                .insert(bid, now_ms() + DISPATCH_BACKOFF_MS);
                            self.notice_block(
                                bid,
                                NoticeLevel::Warn,
                                format!(
                                    "could not start block {bid} on node {node_id}: {}",
                                    e.message
                                ),
                            )
                            .await;
                        }
                    }
                }
                Action::Flush {
                    project_id,
                    branch,
                    from,
                    lease_epoch,
                } => {
                    let req = HubRequest::FlushAndRelease {
                        project_id,
                        branch: branch.clone(),
                        lease_epoch,
                    };
                    let flushed = self.dispatch.request(from, req).await;
                    if let Err(e) = &flushed {
                        tracing::warn!(node_id = %from, %branch, code = %e.code, msg = %e.message, "handing over a branch failed");
                    }
                    {
                        let _g = self.lock.lock().await;
                        let db = &self.state.db;
                        if let Err(e) = &flushed
                            && e.code == rpc_error_codes::UNFINISHED
                        {
                            if let Err(e) = self.refuse_waiting(project_id, &branch, from, e).await
                            {
                                tracing::warn!(%branch, error = %e, "refusing chats failed");
                            }
                        } else if let Ok(Some(l)) = db::leases::get(db, project_id, &branch).await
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

    /// `from` can't give the branch away: the chats that want it on another node won't get it.
    async fn refuse_waiting(
        &self,
        p: ProjectId,
        branch: &str,
        from: NodeId,
        why: &RpcError,
    ) -> ApiResult<()> {
        for q in db::leases::queue_for_branch(&self.state.db, p, branch).await? {
            if q.target_node_id != from
                && let Some(b) = db::blocks::get(&self.state.db, q.block_id).await?
            {
                self.refuse_start(&b, &format!("{}.", why.message)).await?;
            }
        }
        Ok(())
    }

    async fn rollback_start(&self, bid: BlockId, node: NodeId, delivered: i64) -> ApiResult<()> {
        let _g = self.lock.lock().await;
        let db = &self.state.db;
        let delivered = delivered.min(db::blocks::delivered(db, bid).await?);
        db::blocks::set_delivered(db, bid, delivered).await?;
        if let Some(h) = db::leases::get_hold(db, bid).await?
            && h.node_id == node
        {
            self.release_hold(bid).await?;
        }
        if let Some(b) = db::blocks::get(db, bid).await?
            && b.status == BlockStatus::Running
        {
            self.requeue(bid).await?;
        }
        Ok(())
    }

    /// Caller holds the lock.
    pub(crate) async fn requeue(&self, bid: BlockId) -> ApiResult<()> {
        db::blocks::set_status(&self.state.db, bid, BlockStatus::QueuedForLease, now_ms()).await?;
        self.emit_block(bid).await;
        Ok(())
    }

    /// The status of a chat that is to run.
    pub(crate) async fn queued(&self, bid: BlockId) -> ApiResult<BlockStatus> {
        let waits = db::blocks::unsatisfied_parent_count(&self.state.db, bid).await? > 0;
        Ok(if waits {
            BlockStatus::Blocked
        } else {
            BlockStatus::QueuedForLease
        })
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

    /// Close a branch that a chat had opened. Caller holds the lock.
    pub(crate) async fn unlock(&self, l: &LeaseHold) -> ApiResult<()> {
        let db = &self.state.db;
        db::leases::delete_lock(db, l.project_id, &l.branch).await?;
        db::leases::refresh_active_count(db, l.project_id, &l.branch, now_ms()).await?;
        self.emit_lease(l.project_id, &l.branch).await;
        Ok(())
    }

    /// [`Self::release_hold`], and close what else the chat has open. Not at the end of a turn:
    /// then the node says what is closed, since an unfinished merge stays open.
    pub(crate) async fn release_all(&self, bid: BlockId) -> ApiResult<Option<LeaseHold>> {
        for l in db::leases::locks_of(&self.state.db, bid).await? {
            self.unlock(&l).await?;
        }
        self.release_hold(bid).await
    }

    /// Submit a block for execution: `blocked` (DAG) or `queued_for_lease`, then schedule.
    pub async fn submit(&self, bid: BlockId) -> ApiResult<Block> {
        {
            let _g = self.lock.lock().await;
            let db = &self.state.db;
            let b = db::blocks::get(db, bid)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("block {bid}")))?;
            self.usable(b.project_id, &b.branch).await?;
            match b.status {
                BlockStatus::Planned
                | BlockStatus::Failed
                | BlockStatus::Stopped
                | BlockStatus::Completed => {
                    let next = self.queued(bid).await?;
                    db::blocks::set_status(db, bid, next, now_ms()).await?;
                    self.backoff.lock().unwrap().remove(&bid);
                    self.emit_block(bid).await;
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
