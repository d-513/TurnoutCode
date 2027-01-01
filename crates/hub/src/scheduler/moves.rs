//! Moving a chat to another branch and/or node (`BlockAction::Move`).
//!
//! Files follow the branch (Git + CAS snapshot), so what is moved by hand is the chat:
//!
//! 1. its agent is stopped and the node syncs the branch;
//! 2. if the branch leaves the node, the lease is released right away, so that node may be
//!    switched off afterwards;
//! 3. a new branch is created, on request with a copy of the uncommitted changes;
//! 4. the chat is updated and a `Moved` event is recorded. The agent on the other side catches up
//!    like any other, see [`super::conversation`].

use super::Scheduler;
use crate::{
    branches,
    db::{self, leases::LeaseHold},
    error::{ApiErr, ApiResult},
    scheduler::ops::validate_branch,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use turnout_protocol::{
    api::MoveChat,
    events::NoticeLevel,
    ids::{BlockId, NodeId, ProjectId},
    model::{
        Block, BlockStatus, IsolationTier, Node, NodeStatus, PermissionMode, Project,
        SessionEventType, SessionPayload,
    },
    now_ms,
    rpc::{HubRequest, StartBlockSpec, rpc_error_codes as codes},
};

/// How long an agent that asked to be moved gets to read the answer.
const ANSWER_FIRST: Duration = Duration::from_millis(500);
/// How long [`Scheduler::agent_open`] waits for a branch that is in use.
const OPEN_WAIT: Duration = Duration::from_secs(20);
/// Branches listed in [`Scheduler::overview`].
const OVERVIEW_BRANCHES: usize = 60;

/// Keeps a chat in a set (those that are being moved, or going back) for as long as it lives.
pub(super) struct Moving(Arc<Mutex<HashSet<BlockId>>>, BlockId);
impl Moving {
    /// `None`: it is in there already.
    pub(super) fn start(all: &Arc<Mutex<HashSet<BlockId>>>, id: BlockId) -> Option<Self> {
        let new = all.lock().unwrap().insert(id);
        new.then(|| Self(all.clone(), id))
    }
}
impl Drop for Moving {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

/// A move that has been checked, before anything is touched.
struct Plan {
    project: Project,
    branch: String,
    new_from: Option<String>,
    with_changes: bool,
    from_node: Option<Node>,
    /// `None`: the scheduler picks.
    node: Option<Node>,
    sandbox_only: bool,
}

/// A chat that reconciles a branch is about that branch.
fn may_leave(b: &Block, branch: &str) -> ApiResult<()> {
    if b.reconciling && branch != b.branch {
        return Err(ApiErr::Conflict(format!(
            "this chat is finishing a merge into {}, so it stays on that branch",
            b.branch
        )));
    }
    Ok(())
}

impl Scheduler {
    pub async fn move_chat(&self, id: BlockId, to: MoveChat) -> ApiResult<Block> {
        let moving = Moving::start(&self.moving, id)
            .ok_or_else(|| ApiErr::Conflict("this chat is already being moved".into()))?;
        if self.rewinding.lock().unwrap().contains(&id) {
            return Err(ApiErr::Conflict(
                "this chat is just going back to an earlier message".into(),
            ));
        }
        let b = self.block(id).await?;
        let plan = self.plan_move(&b, to).await?;
        may_leave(&b, &plan.branch)?;
        let active = db::leases::get_hold(&self.state.db, id).await?.is_some();

        let moved = match self.leave(&b, &plan, active).await {
            Ok(note) => self.arrive(&b, &plan, active, note).await,
            Err(e) => Err(e),
        };
        drop(moving);
        if let Err(e) = moved {
            // Its agent may be gone already: don't leave the chat "running" without one.
            if active {
                let _g = self.lock.lock().await;
                self.release_all(id).await?;
                db::blocks::set_status(&self.state.db, id, BlockStatus::Failed, now_ms()).await?;
                self.emit_block(id).await;
            }
            return Err(e);
        }
        self.backoff.lock().unwrap().remove(&id);
        self.emit_block(id).await;
        branches::changed(&self.state, b.project_id);
        self.schedule().await?;
        self.block(id).await
    }

    async fn plan_move(&self, b: &Block, to: MoveChat) -> ApiResult<Plan> {
        let db = &self.state.db;
        let conflict = |m: String| Err(ApiErr::Conflict(m));
        if self.finishing.lock().unwrap().contains(&b.id) {
            return conflict("the Hub is finishing this merge right now".into());
        }
        let project = db::projects::get(db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;

        let trimmed = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let branch = trimmed(to.branch).unwrap_or_else(|| b.branch.clone());
        let new_from = trimmed(to.new_from);
        validate_branch(&branch)?;
        let switches = branch != b.branch;
        if to.with_changes && new_from.as_deref() != Some(b.branch.as_str()) {
            return Err(ApiErr::BadRequest(
                "uncommitted changes can only go to a new branch made from the current one".into(),
            ));
        }
        match &new_from {
            Some(from) => {
                // A branch that only exists in a worktree so far.
                if *from == b.branch && self.state.repos.tip(project.id, from).await?.is_none() {
                    self.sync_branch(project.id, from).await?;
                }
                self.check_new_branch(&project, &branch, from).await?;
            }
            None if switches => {
                let tips = self.state.repos.branch_tips(project.id).await?;
                if !tips.heads.contains_key(&branch) && !tips.origin.contains_key(&branch) {
                    return Err(ApiErr::NotFound(format!("branch {branch}")));
                }
            }
            None => self.usable(project.id, &branch).await?,
        }

        // Where it is, and where it goes.
        let hold = db::leases::get_hold(db, b.id).await?;
        let from_node = match hold.map(|h| h.node_id).or(b.target_node_id) {
            Some(n) => db::nodes::get(db, n).await?,
            None => None,
        };
        let sandbox_only = db::blocks::sandbox_only(db, b.id).await?;
        let usable = |n: &Node| {
            n.status == NodeStatus::Online
                && n.capabilities
                    .runner
                    .as_ref()
                    .is_some_and(|r| r.harnesses.is_empty() || r.harnesses.contains(&b.harness))
        };
        let node = match (
            to.node_id,
            to.sandbox_backend_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(n), _) => {
                let n = match db::projects::owner_of(db, project.id).await? {
                    Some(owner) => db::nodes::get_owned(db, n, owner).await?,
                    None => db::nodes::get(db, n).await?,
                }
                .ok_or_else(|| ApiErr::NotFound(format!("node {n}")))?;
                if n.status == NodeStatus::Provisioning
                    && n.isolation_tier == IsolationTier::Sandboxed
                {
                    Some(n)
                } else {
                    if n.capabilities.runner.is_none() {
                        return conflict(format!("{} doesn't run chats", n.name));
                    }
                    if n.status != NodeStatus::Online {
                        return conflict(format!("{} is {}", n.name, n.status));
                    }
                    if !usable(&n) {
                        return conflict(format!("{} is not installed on {}", b.harness, n.name));
                    }
                    Some(n)
                }
            }
            (None, Some(bid)) => {
                let n = self.ensure_project_sandbox(project.id, bid).await?;
                if n.status == NodeStatus::Online && !usable(&n) {
                    return conflict(format!("{} is not installed on {}", b.harness, n.name));
                }
                Some(n)
            }
            (None, None) if !switches => from_node.clone(),
            (None, None) => {
                let holder = match db::leases::get(db, project.id, &branch).await? {
                    Some(l) => l.holder_node_id,
                    None => None,
                };
                let holder = match holder {
                    Some(h) => db::nodes::get(db, h).await?,
                    None => None,
                };
                holder
                    .filter(|n| {
                        usable(n) && (!sandbox_only || n.isolation_tier == IsolationTier::Sandboxed)
                    })
                    .or_else(|| from_node.clone().filter(usable))
            }
        };
        let node_id = node.as_ref().map(|n| n.id);
        if !switches && node_id == from_node.as_ref().map(|n| n.id) {
            return Err(ApiErr::BadRequest("the chat is already there".into()));
        }

        // A branch is on one node at a time.
        if let Some(target) = node_id
            && let Some(other) = db::leases::users_of_branch(db, project.id, &branch)
                .await?
                .iter()
                .find(|h| h.block_id != b.id && h.node_id != target)
        {
            let title = self.block(other.block_id).await?.title;
            let at = db::nodes::get(db, other.node_id)
                .await?
                .map_or_else(|| "another node".into(), |n| n.name);
            return conflict(format!(
                "\"{title}\" is working on {branch} on {at}, and a branch can only be on one \
                 node at a time. Wait for it, or go on in a new branch."
            ));
        }
        // Wherever the branch is, the chat can go there; away from there it can't be taken.
        let holder = db::leases::get(db, project.id, &branch)
            .await?
            .and_then(|l| l.holder_node_id);
        if let Some(h) = holder
            && node_id.is_some_and(|n| n != h)
            && let Some(op) = self.stuck(project.id, &branch).await?
        {
            let at = db::nodes::get(db, h)
                .await?
                .map_or_else(|| "another node".into(), |n| n.name);
            return conflict(format!(
                "a {op} is not finished on {branch}, and that can only be done on {at}, where it \
                 was started. Finish or abort it first."
            ));
        }
        Ok(Plan {
            project,
            branch,
            new_from,
            with_changes: to.with_changes,
            from_node,
            node,
            sandbox_only,
        })
    }

    /// Stop the agent and get everything off the old node. Returns what the user should know.
    async fn leave(&self, b: &Block, plan: &Plan, active: bool) -> ApiResult<Option<String>> {
        let db = &self.state.db;
        let Some(from) = &plan.from_node else {
            return Ok(None);
        };
        let (p, branch) = (b.project_id, b.branch.clone());
        let lease = db::leases::get(db, p, &branch)
            .await?
            .filter(|l| l.holder_node_id == Some(from.id));
        let alone = db::leases::users_of_branch(db, p, &branch)
            .await?
            .iter()
            .all(|h| h.block_id == b.id)
            && db::edits::on(db, p, &branch).await?.is_none();

        let up = matches!(from.status, NodeStatus::Online | NodeStatus::Draining);
        let reached = if !up {
            false
        } else {
            let req = HubRequest::StopBlock {
                block_id: b.id,
                project_id: p,
                branch: branch.clone(),
            };
            match self.dispatch.request(from.id, req).await {
                Ok(_) => true,
                Err(e) if [codes::NODE_OFFLINE, codes::TIMEOUT].contains(&e.code.as_str()) => false,
                // Nothing of this chat there, or the branch has moved on since.
                Err(e) if e.code == codes::NOT_FOUND || lease.is_none() => true,
                Err(e) => {
                    return Err(ApiErr::Conflict(format!(
                        "{} could not save its work on {branch}, so the chat stayed there: {}",
                        from.name, e.message
                    )));
                }
            }
        };
        let Some(lease) = lease else {
            return Ok(None);
        };

        if !reached {
            // Whatever it still does there must not count any more. If other chats work on the
            // branch the lease stays theirs.
            if active && alone {
                let _g = self.lock.lock().await;
                let mut l = lease;
                l.lease_epoch += 1;
                l.holder_node_id = None;
                l.updated_at = now_ms();
                db::leases::save(db, &l).await?;
                self.emit_lease(p, &branch).await;
            }
            return Ok(Some(format!(
                "{} was offline. This goes on from its last sync; if it has newer work, that \
                 arrives as a branch of its own.",
                from.name
            )));
        }

        // The branch itself leaves the node: have it let go now, not when the chat next runs.
        let leaves_node =
            plan.branch == branch && plan.node.as_ref().is_some_and(|n| n.id != from.id);
        let key = (p, branch.clone());
        if leaves_node && alone && self.transfers.lock().unwrap().insert(key.clone()) {
            let req = HubRequest::FlushAndRelease {
                project_id: p,
                branch: branch.clone(),
                lease_epoch: lease.lease_epoch,
            };
            let released = self.dispatch.request(from.id, req).await;
            if released.is_ok() {
                let _g = self.lock.lock().await;
                db::leases::set_holder(db, p, &branch, None, now_ms()).await?;
            }
            self.transfers.lock().unwrap().remove(&key);
            match released {
                Err(e) if e.code == codes::UNFINISHED => {
                    return Err(ApiErr::Conflict(format!("{}.", e.message)));
                }
                // The scheduler asks again.
                Err(e) => {
                    tracing::warn!(node_id = %from.id, %branch, msg = %e.message, "handing over a branch failed");
                }
                Ok(_) => {}
            }
        }
        Ok(None)
    }

    /// Put the chat where it is going.
    async fn arrive(
        &self,
        before: &Block,
        plan: &Plan,
        active: bool,
        note: Option<String>,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        let id = before.id;
        let switches = plan.branch != before.branch;
        let mut notes: Vec<String> = note.into_iter().collect();

        if let Some(from) = &plan.new_from {
            self.branch_off(plan, from).await?;
        }
        let context = self.move_context(before, plan).await?;
        if active {
            self.drop_requests(id).await?;
        }

        let _g = self.lock.lock().await;
        self.release_all(id).await?;
        db::leases::dequeue_block(db, id).await?;
        let mut b = self.block(id).await?;
        if switches {
            self.put_on(&mut b, plan).await?;
        }
        b.target_node_id = plan.node.as_ref().map(|n| n.id);
        let sandboxed = match &plan.node {
            Some(n) => n.isolation_tier == IsolationTier::Sandboxed,
            None => plan.sandbox_only,
        };
        // "Never ask" is the default where the agent can't do harm, and not a choice anybody made
        // for their own computer.
        if plan.sandbox_only && !sandboxed && b.permission_mode == PermissionMode::Bypass {
            b.permission_mode = IsolationTier::Host.default_permission_mode();
            notes.push(
                "Access was Full in the sandbox and is Auto here, where nothing isolates the \
                 agent."
                    .into(),
            );
        }
        if active {
            b.status = BlockStatus::QueuedForLease;
        }
        b.updated_at = now_ms();
        db::blocks::save(db, &b).await?;
        db::blocks::set_sandbox_only(db, id, sandboxed).await?;
        self.append_event(
            id,
            SessionPayload::Moved {
                from_branch: before.branch.clone(),
                to_branch: b.branch.clone(),
                from_node: plan.from_node.as_ref().map(|n| n.name.clone()),
                to_node: plan.node.as_ref().map(|n| n.name.clone()),
                note: (!notes.is_empty()).then(|| notes.join(" ")),
                context,
            },
        )
        .await?;
        // A branch that this chat would have created, and now never will.
        if switches
            && self
                .state
                .repos
                .tip(b.project_id, &before.branch)
                .await?
                .is_none()
            && db::blocks::list_for_branch(db, b.project_id, &before.branch)
                .await?
                .is_empty()
        {
            db::branches::delete(db, b.project_id, &before.branch).await?;
        }
        Ok(())
    }

    /// The fields of a chat that depend on its branch.
    async fn put_on(&self, b: &mut Block, plan: &Plan) -> ApiResult<()> {
        self.revive(b.project_id, &plan.branch).await?;
        b.branch = plan.branch.clone();
        b.parent_branch = match &plan.new_from {
            Some(from) => Some(from.clone()),
            None => db::branches::get(&self.state.db, b.project_id, &b.branch)
                .await?
                .and_then(|r| r.parent_branch)
                .or_else(|| {
                    (b.branch != plan.project.default_branch)
                        .then(|| plan.project.default_branch.clone())
                }),
        };
        if !plan.with_changes {
            (b.files_changed, b.lines_added, b.lines_deleted) = (0, 0, 0);
        }
        Ok(())
    }

    /// Create the new branch, with a copy of the uncommitted changes if asked to.
    async fn branch_off(&self, plan: &Plan, from: &str) -> ApiResult<()> {
        let (db, repos, p) = (&self.state.db, &self.state.repos, plan.project.id);
        let snapshot = if plan.with_changes {
            db::leases::latest_snapshot(db, p, from).await?
        } else {
            None
        }
        .map(|(_, m)| m)
        .filter(|m| !m.is_empty());
        if snapshot
            .as_ref()
            .is_some_and(|m| m.unfinished.as_ref().is_some_and(|u| u.kept.is_none()))
        {
            return Err(ApiErr::Conflict(format!(
                "a rebase is not finished on {from}, and it can't be taken along. Finish or abort \
                 it first"
            )));
        }
        // The changes only make sense on the commit they were made on, which the branch may have
        // moved past (merged on the Hub).
        let mut at = None;
        if let Some(m) = &snapshot
            && !m.base_commit.is_empty()
        {
            let tip = repos.tip(p, from).await?.unwrap_or_default();
            let known = repos.rev_parse(p, &m.base_commit).await?.is_some();
            if !known || !repos.is_ancestor(p, &m.base_commit, &tip).await? {
                return Err(ApiErr::Conflict(format!(
                    "the uncommitted changes on {from} belong to a commit that is not on that \
                     branch, so they can't be taken along"
                )));
            }
            at = Some(m.base_commit.as_str());
        }
        self.create_branch_at(&plan.project, &plan.branch, from, at)
            .await?;
        if let Some(mut m) = snapshot.clone() {
            let now = now_ms();
            let mut tx = db::begin_write(db).await?;
            db::leases::ensure(&mut *tx, p, &plan.branch, now).await?;
            let mut l = db::leases::get(&mut *tx, p, &plan.branch)
                .await?
                .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
            m.branch = plan.branch.clone();
            m.seq = l.latest_seq + 1;
            // Made by no node, so every node restores it.
            db::leases::insert_snapshot(&mut *tx, p, l.lease_epoch, &m, None, now).await?;
            l.latest_seq = m.seq;
            l.base_commit = Some(m.base_commit.clone());
            l.updated_at = now;
            db::leases::save(&mut *tx, &l).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// A new branch for a chat that an agent starts, made from `from` (with a copy of its
    /// uncommitted work if asked to).
    pub(super) async fn branch_for_agent(
        &self,
        project: &Project,
        branch: &str,
        from: &str,
        with_changes: bool,
    ) -> ApiResult<()> {
        let plan = Plan {
            project: project.clone(),
            branch: branch.to_owned(),
            new_from: Some(from.to_owned()),
            with_changes,
            from_node: None,
            node: None,
            sandbox_only: false,
        };
        self.branch_off(&plan, from).await
    }

    // ---- asked for by the agent itself (`daemon/src/runner/tools.rs`) ------------------------

    /// The chat, if its agent is working on `node` right now. Agents in a sandbox can speak as
    /// their node, so this is also what they may act on.
    pub(super) async fn working_on(&self, node: NodeId, id: BlockId) -> ApiResult<Block> {
        let hold = db::leases::get_hold(&self.state.db, id).await?;
        if hold.is_none_or(|h| h.node_id != node) {
            return Err(ApiErr::Conflict("this chat is not working here".into()));
        }
        self.block(id).await
    }

    /// Give a chat another branch on the same node, without stopping its agent. Also for one that
    /// has just finished there: it may be the one that switched the folder.
    pub(crate) async fn agent_switch(
        &self,
        node: NodeId,
        id: BlockId,
        branch: String,
        new_from: Option<String>,
    ) -> ApiResult<StartBlockSpec> {
        let db = &self.state.db;
        let working = db::leases::get_hold(db, id).await?.is_some();
        let b = if working {
            self.working_on(node, id).await?
        } else {
            let b = self.block(id).await?;
            let idle = matches!(
                b.status,
                BlockStatus::Completed | BlockStatus::Failed | BlockStatus::Stopped
            );
            if !idle || b.target_node_id != Some(node) {
                return Err(ApiErr::Conflict("this chat is not working here".into()));
            }
            b
        };
        let to = MoveChat {
            branch: Some(branch),
            new_from,
            with_changes: false,
            node_id: Some(node),
            sandbox_backend_id: None,
        };
        let plan = self.plan_move(&b, to).await?;
        may_leave(&b, &plan.branch)?;
        if let Some(from) = &plan.new_from {
            self.branch_off(&plan, from).await?;
        }
        let key = (b.project_id, plan.branch.clone());
        if let Some(why) = self.edited_by_user(key.0, &key.1).await? {
            return Err(ApiErr::Conflict(why));
        }
        self.take_over(node, key.0, &key.1).await?;

        let _g = self.lock.lock().await;
        // Somebody may have started there in the meantime.
        if let Some(why) = self.edited_by_user(key.0, &key.1).await? {
            return Err(ApiErr::Conflict(why));
        }
        if db::leases::users_of_branch(db, key.0, &key.1)
            .await?
            .iter()
            .any(|h| h.node_id != node)
        {
            return Err(ApiErr::Conflict(format!(
                "another node has just started working on {}",
                key.1
            )));
        }
        if let Some(l) = db::leases::lock_on(db, key.0, &key.1).await? {
            if l.block_id != id {
                return Err(ApiErr::Conflict(self.in_use(&l, node).await?));
            }
            self.unlock(&l).await?; // it had it open, and now it is on it
        }
        self.release_hold(id).await?;
        let mut now_on = self.block(id).await?;
        self.put_on(&mut now_on, &plan).await?;
        now_on.updated_at = now_ms();
        db::blocks::save(db, &now_on).await?;
        db::leases::ensure(db, key.0, &key.1, now_ms()).await?;
        let lease = db::leases::get(db, key.0, &key.1)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
        let spec = if working {
            self.grant(&now_on, node, &lease, now_ms()).await?
        } else {
            db::leases::set_holder(db, key.0, &key.1, Some(node), now_ms()).await?;
            self.emit_block(id).await;
            self.build_spec(now_on, node, &lease, now_ms()).await?
        };
        self.append_event(
            id,
            SessionPayload::Moved {
                from_branch: b.branch,
                to_branch: key.1,
                from_node: plan.from_node.map(|n| n.name.clone()),
                to_node: plan.node.map(|n| n.name.clone()),
                note: None,
                context: String::new(),
            },
        )
        .await?;
        branches::changed(&self.state, key.0);
        Ok(spec)
    }

    /// Get a branch that another node has, but isn't working on, onto `node`.
    async fn take_over(&self, node: NodeId, p: ProjectId, branch: &str) -> ApiResult<()> {
        let db = &self.state.db;
        let key = (p, branch.to_owned());
        if let Some(l) = db::leases::get(db, key.0, &key.1).await?
            && let Some(other) = l.holder_node_id.filter(|h| *h != node)
            && let Some(n) = db::nodes::get(db, other).await?
            && matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
        {
            if !self.transfers.lock().unwrap().insert(key.clone()) {
                return Err(ApiErr::Conflict(format!(
                    "{} is just moving between nodes; try again in a moment",
                    key.1
                )));
            }
            let req = HubRequest::FlushAndRelease {
                project_id: key.0,
                branch: key.1.clone(),
                lease_epoch: l.lease_epoch,
            };
            let flushed = self.dispatch.request(other, req).await;
            self.transfers.lock().unwrap().remove(&key);
            if let Err(e) = flushed
                && e.code != codes::NOT_FOUND
            {
                return Err(ApiErr::Conflict(format!(
                    "{} is on {}, which could not hand it over: {}",
                    key.1, n.name, e.message
                )));
            }
        }
        Ok(())
    }

    /// Who is using a branch, for an agent that wants it.
    async fn in_use(&self, by: &LeaseHold, node: NodeId) -> ApiResult<String> {
        let title = self.block(by.block_id).await?.title;
        let at = match by.node_id == node {
            true => String::new(),
            false => db::nodes::get(&self.state.db, by.node_id)
                .await?
                .map_or_else(String::new, |n| format!(" on {}", n.name)),
        };
        Ok(format!(
            "\"{title}\" is working on {}{at}. Try again later, or ask the user.",
            by.branch
        ))
    }

    /// Let a chat use the folder of another branch on its node while it stays on its own. No other
    /// chat starts on that branch, and the Hub doesn't merge it, until the node says it is closed.
    pub(crate) async fn agent_open(
        &self,
        node: NodeId,
        id: BlockId,
        branch: String,
        new_from: Option<String>,
    ) -> ApiResult<StartBlockSpec> {
        let db = &self.state.db;
        let b = self.working_on(node, id).await?;
        if branch == b.branch {
            return Err(ApiErr::Conflict(format!("you are on {branch} already")));
        }
        // Most are only there for a moment, to merge something.
        let patience = tokio::time::Instant::now() + OPEN_WAIT;
        loop {
            let users = db::leases::users_of_branch(db, b.project_id, &branch).await?;
            let why = match users.iter().find(|u| u.block_id != id) {
                Some(other) => Some(self.in_use(other, node).await?),
                None => self.edited_by_user(b.project_id, &branch).await?,
            };
            let Some(why) = why else {
                break;
            };
            if tokio::time::Instant::now() >= patience {
                return Err(ApiErr::Conflict(why));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let to = MoveChat {
            branch: Some(branch),
            new_from,
            with_changes: false,
            node_id: Some(node),
            sandbox_backend_id: None,
        };
        let plan = self.plan_move(&b, to).await?;
        if let Some(from) = &plan.new_from {
            self.branch_off(&plan, from).await?;
        }
        let (p, branch) = (b.project_id, plan.branch.as_str());
        self.take_over(node, p, branch).await?;

        // Not in the middle of a merge by the Hub.
        let _merging = self.merge_lock.lock().await;
        let _g = self.lock.lock().await;
        self.working_on(node, id).await?;
        let users = db::leases::users_of_branch(db, p, branch).await?;
        if let Some(other) = users.iter().find(|u| u.block_id != id) {
            return Err(ApiErr::Conflict(self.in_use(other, node).await?));
        }
        if let Some(why) = self.edited_by_user(p, branch).await? {
            return Err(ApiErr::Conflict(why));
        }
        let now = now_ms();
        db::leases::ensure(db, p, branch, now).await?;
        let lease = db::leases::get(db, p, branch)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
        if users.is_empty() {
            let lock = LeaseHold {
                block_id: id,
                project_id: p,
                branch: branch.to_owned(),
                node_id: node,
                lease_epoch: lease.lease_epoch,
                acquired_at: now,
            };
            db::leases::insert_lock(db, &lock).await?;
        }
        db::leases::set_holder(db, p, branch, Some(node), now).await?;
        db::leases::refresh_active_count(db, p, branch, now).await?;
        self.emit_lease(p, branch).await;
        // As if the chat were there: that says what its folder needs.
        let mut there = b.clone();
        self.put_on(&mut there, &plan).await?;
        let spec = self.build_spec(there, node, &lease, now).await?;
        branches::changed(&self.state, p);
        Ok(spec)
    }

    /// Check a move to another node, then do it once the agent has its answer.
    pub(crate) async fn agent_move(&self, node: NodeId, id: BlockId, to: &str) -> ApiResult<()> {
        let db = &self.state.db;
        let b = self.working_on(node, id).await?;
        let owner = self
            .state
            .project_owner(b.project_id)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let nodes = db::nodes::list_for_user(db, owner).await?;
        let target = nodes
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(to.trim()))
            .ok_or_else(|| ApiErr::NotFound(format!("node {to:?}")))?;
        if db::blocks::sandbox_only(db, id).await?
            && target.isolation_tier != IsolationTier::Sandboxed
        {
            return Err(ApiErr::Conflict(format!(
                "this chat runs in a sandbox, and {} is not one; only the user can move it there",
                target.name
            )));
        }
        let to = MoveChat {
            node_id: Some(target.id),
            ..Default::default()
        };
        self.plan_move(&b, to.clone()).await?;
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ANSWER_FIRST).await;
            if let Err(e) = me.move_chat(id, to).await {
                me.notice_for(
                    owner,
                    NoticeLevel::Warn,
                    format!("\"{}\" was not moved: {e}", b.title),
                );
            }
        });
        Ok(())
    }

    /// What an agent needs to know before it goes anywhere.
    pub(crate) async fn overview(&self, node: NodeId, id: BlockId) -> ApiResult<String> {
        let db = &self.state.db;
        let b = self.working_on(node, id).await?;
        let project = db::projects::get(db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let nodes = match self.state.project_owner(b.project_id).await {
            Some(owner) => db::nodes::list_for_user(db, owner).await?,
            None => Vec::new(),
        };
        let name = |id: NodeId| {
            let n = nodes.iter().find(|n| n.id == id);
            n.map_or_else(|| "a removed node".to_owned(), |n| n.name.clone())
        };
        let graph = branches::graph(&self.state, &project).await?;
        let mut s = format!("You are on {} on {}.\n\nBranches:\n", b.branch, name(node));
        // Archived ones come last (they are put away) so that they never crowd out the others.
        let mut lanes: Vec<_> = graph.lanes.iter().collect();
        lanes.sort_by_key(|l| l.archived_at.is_some());
        for l in lanes.into_iter().take(OVERVIEW_BRANCHES) {
            s.push_str(&format!("- {}", l.branch));
            if l.branch == project.default_branch {
                s.push_str(" (default)");
            }
            if l.archived_at.is_some() {
                s.push_str(", archived (`unarchive_branch` brings it back)");
            }
            if let Some(m) = &l.merged_into {
                s.push_str(&format!(
                    ", merged into {} (still a branch you can use)",
                    m.base
                ));
            }
            if let Some(d) = l.dirty.as_ref().filter(|d| d.files > 0) {
                s.push_str(&format!(", {} uncommitted files", d.files));
            }
            if let Some(u) = l.dirty.as_ref().and_then(|d| d.unfinished.as_ref()) {
                let op = super::merge::op_name(u.kind);
                s.push_str(&format!(", in the middle of a {op}"));
            }
            for h in db::leases::users_of_branch(db, project.id, &l.branch).await? {
                if h.block_id == id {
                    if l.branch != b.branch {
                        s.push_str(", open for you");
                    }
                    continue;
                }
                let title = self.block(h.block_id).await?.title;
                s.push_str(&format!(
                    ", \"{title}\" is working on it on {}",
                    name(h.node_id)
                ));
            }
            if db::edits::on(db, project.id, &l.branch).await?.is_some() {
                s.push_str(", the user is editing it by hand");
            }
            s.push('\n');
        }
        if graph.lanes.len() > OVERVIEW_BRANCHES {
            s.push_str(&format!(
                "- and {} more (`git branch -a`)\n",
                graph.lanes.len() - OVERVIEW_BRANCHES
            ));
        }
        s.push_str("\nNodes that run chats:\n");
        for n in nodes.iter().filter(|n| n.capabilities.runner.is_some()) {
            let kind = match n.isolation_tier {
                IsolationTier::Sandboxed => "sandbox",
                IsolationTier::Host => "computer",
            };
            s.push_str(&format!("- {} ({kind}, {})\n", n.name, n.status));
        }
        s.push_str(&self.family_text(&b).await?);
        Ok(s)
    }

    /// What the agent asked the user and can't be told any more.
    pub(super) async fn drop_requests(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let done: HashSet<String> = db::events::list_of_type(db, id, SessionEventType::ApprovalRes)
            .await?
            .into_iter()
            .filter_map(|e| match e.payload {
                SessionPayload::ApprovalRes { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        for e in db::events::list_of_type(db, id, SessionEventType::ApprovalReq).await? {
            if let SessionPayload::ApprovalReq { request_id, .. } = e.payload
                && !done.contains(&request_id)
            {
                let choice = "cancelled".into();
                self.append_event(id, SessionPayload::ApprovalRes { request_id, choice })
                    .await?;
            }
        }
        self.close_questions(id, false, super::questions::GONE)
            .await
    }

    /// What the agent has to know about the move itself. Empty if none has worked here yet.
    async fn move_context(&self, b: &Block, plan: &Plan) -> ApiResult<String> {
        if db::blocks::agent(&self.state.db, b.id).await?.is_none() {
            return Ok(String::new());
        }
        let switches = plan.branch != b.branch;
        Ok(match (&plan.new_from, switches) {
            (_, false) => "The files came along, including uncommitted changes. Tools, running \
                 processes and paths outside the repository may differ on this machine."
                .to_owned(),
            (Some(_), _) if plan.with_changes => format!(
                "{} was just created from {} and starts with a copy of its uncommitted changes.",
                plan.branch, b.branch
            ),
            (Some(from), _) => format!(
                "{} was just created from {from}. Uncommitted changes on {} are not here.",
                plan.branch, b.branch
            ),
            (None, _) => format!(
                "You are in another checkout now. Changes made earlier in this chat are on {}, \
                 not here, so look at the files before you rely on what was said about them.",
                b.branch
            ),
        })
    }
}
