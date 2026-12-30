//! User-initiated scheduler operations (called by the HTTP API).

use super::{Scheduler, engine::Action};
use crate::{
    branches, crypto, db,
    db::branches::BranchRow,
    error::{ApiErr, ApiResult},
    git::refs::name_clash,
};
use std::{collections::BTreeSet, time::Duration};
use turnout_protocol::{
    api::{DependsOn, JoinTokenResponse},
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        ApprovalKind, Block, BlockDependency, BlockStatus, BranchLease, Effort, HarnessKind,
        IsolationTier, Node, NodeStatus, PermissionMode, Project, SessionEvent, SessionEventType,
        SessionPayload, StepKind,
    },
    now_ms,
    rpc::{HubRequest, rpc_error_codes as codes},
};

/// Join tokens are valid for one hour.
pub const JOIN_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
pub const JOIN_TOKEN_PREFIX: &str = "tj";

/// Input for [`Scheduler::create_block`].
#[derive(Clone, Debug)]
pub struct NewBlock {
    pub project_id: ProjectId,
    pub title: String,
    pub branch: String,
    pub parent_branch: Option<String>,
    pub harness: HarnessKind,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub use_browser: Option<bool>,
    pub desktop_mode: Option<turnout_protocol::desktop::DesktopMode>,
    pub target_node_id: Option<NodeId>,
    pub sandbox_backend_id: Option<String>,
    pub prompt: Option<String>,
    /// Paths in the project's artifacts that go with `prompt`.
    pub attachments: Vec<String>,
    /// The step `prompt` starts.
    pub step: Option<StepKind>,
    /// The user chose that step, with what it works from ([`super::steps`]). `None`: Turnout
    /// wrote `prompt`, which says everything.
    pub step_input: Option<turnout_protocol::model::StepInput>,
    /// Make it a task ([`super::tasks`]): on a new branch, `prompt` a Build step.
    pub task: Option<turnout_protocol::tasks::TaskSpec>,
    /// One attempt of a Try (with `task`).
    /// A reviewer Turnout starts: hidden from the user's chats.
    pub reviews: Option<BlockId>,
    pub depends_on: Vec<DependsOn>,
    /// Where `title` comes from: `Prompt` (the user's cut-down message: a helper names the chat
    /// after its first message) or `Turnout` (named by Turnout or the spawning agent: kept).
    pub title_source: turnout_protocol::model::TitleSource,
    /// `true`: submit to the scheduler immediately; `false`: leave `planned`
    /// (or `blocked` if it has unsatisfied parents) until `BlockAction::Run`.
    pub submit: bool,
}

/// How long "refresh" waits for a node before showing what the Hub has.
const SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Git ref-name sanity check (subset of `git check-ref-format`).
pub fn validate_branch(b: &str) -> ApiResult<()> {
    let bad = b.is_empty()
        || b.len() > 200
        || b.starts_with('/')
        || b.ends_with('/')
        || b.starts_with('.')
        || b.ends_with('.')
        || b.starts_with('-')
        || b.ends_with(".lock")
        || b.contains("..")
        || b.contains("//")
        || b.contains("@{")
        || b == "@"
        || b == "HEAD"
        || b.split('/').any(|c| c.starts_with('.') || c.is_empty())
        || b.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        });
    if bad {
        return Err(ApiErr::BadRequest(format!("invalid branch name {b:?}")));
    }
    Ok(())
}

pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

impl Scheduler {
    pub(super) async fn block(&self, id: BlockId) -> ApiResult<Block> {
        db::blocks::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))
    }

    /// Append a Hub-originated session event and broadcast it. It belongs to what the agent is
    /// doing, or was last.
    pub async fn append_event(
        &self,
        block_id: BlockId,
        payload: SessionPayload,
    ) -> ApiResult<SessionEvent> {
        let db = &self.state.db;
        let id = SessionEventId::new();
        let turn = match payload {
            SessionPayload::UserPrompt { .. } => Some(id),
            // What another chat wrote to this one is a message; what this one wrote is a record.
            SessionPayload::AgentMessage { to, .. } if to == block_id => Some(id),
            _ => db::events::given(db, block_id).await?,
        };
        let ev = db::events::append(db, id, block_id, &payload, now_ms(), turn)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("duplicate session event id")))?;
        self.state
            .emit_for_block(
                block_id,
                ServerEvent::SessionEventAppended { event: ev.clone() },
            )
            .await;
        Ok(ev)
    }

    /// Validate + insert a block (+ dependencies + initial prompt), optionally submit it.
    pub async fn create_block(&self, nb: NewBlock) -> ApiResult<Block> {
        let db = &self.state.db;
        let title = nb.title.trim();
        if title.is_empty() {
            return Err(ApiErr::BadRequest("title must not be empty".into()));
        }
        validate_branch(&nb.branch)?;
        if let Some(pb) = &nb.parent_branch {
            validate_branch(pb)?;
        }
        let project = db::projects::get(db, nb.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", nb.project_id)))?;
        let task = Self::task_spec(&nb)?;
        let step = match task {
            Some(_) => Some(StepKind::Build),
            None => nb.step,
        };
        let first = nb.prompt.clone().unwrap_or_default();
        let mut attachments = nb.attachments.clone();
        let briefed = self
            .prepare_step(
                project.id,
                &nb.branch,
                nb.parent_branch.as_deref(),
                step.zip(nb.step_input.clone()),
                !first.trim().is_empty(),
                &mut attachments,
            )
            .await?;
        self.check_attached(project.id, &attachments).await?;
        let target = match nb.target_node_id {
            Some(t) => Some(
                db::nodes::get(db, t)
                    .await?
                    .ok_or_else(|| ApiErr::NotFound(format!("node {t}")))?,
            ),
            None => match nb
                .sandbox_backend_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(bid) => Some(self.ensure_project_sandbox(project.id, bid).await?),
                None => None,
            },
        };
        let target_node_id = target.as_ref().map(|n| n.id);
        for d in &nb.depends_on {
            let p = db::blocks::get(db, d.block_id).await?.ok_or_else(|| {
                ApiErr::BadRequest(format!("dependency {} not found", d.block_id))
            })?;
            if p.project_id != nb.project_id {
                return Err(ApiErr::BadRequest(format!(
                    "dependency {} belongs to another project",
                    d.block_id
                )));
            }
        }
        let permission_mode = nb.permission_mode.unwrap_or_else(|| {
            target
                .as_ref()
                .map_or(IsolationTier::Host, |n| n.isolation_tier)
                .default_permission_mode()
        });
        // "Any node" on a branch that was worked on in a sandbox stays in sandboxes.
        let sandbox_only = match &target {
            Some(n) => n.isolation_tier == IsolationTier::Sandboxed,
            None => match db::blocks::list_for_branch(db, nb.project_id, &nb.branch)
                .await?
                .last()
            {
                Some(b) => db::blocks::sandbox_only(db, b.id).await?,
                None => false,
            },
        };
        let now = now_ms();
        // With a parent it is a new branch that happens to have the name of a deleted one.
        let on_origin = self
            .state
            .repos
            .tip(project.id, &nb.branch)
            .await?
            .is_some();
        if nb.parent_branch.is_none() && !on_origin {
            self.usable(project.id, &nb.branch).await?;
        }
        let deleted = db::deleted::get(db, project.id, &nb.branch)
            .await?
            .is_some();
        self.revive(project.id, &nb.branch).await?;
        let known = db::branches::get(db, project.id, &nb.branch).await?;
        let parent_branch = nb
            .parent_branch
            .clone()
            .or_else(|| known.as_ref().and_then(|k| k.parent_branch.clone()))
            .or_else(|| {
                (nb.branch != project.default_branch).then(|| project.default_branch.clone())
            });
        // The chat creates this branch.
        let new_branch = (known.is_none()
            && nb.branch != project.default_branch
            && !on_origin
            && (deleted
                || db::blocks::list_for_branch(db, project.id, &nb.branch)
                    .await?
                    .is_empty()))
        .then(|| BranchRow {
            branch: nb.branch.clone(),
            parent_branch: parent_branch.clone(),
            created_at: now,
        });
        if task.is_some() && new_branch.is_none() {
            return Err(ApiErr::Conflict(format!(
                "A task works on a branch of its own, and {} exists already. Choose a new one.",
                nb.branch
            )));
        }
        let model = turnout_protocol::models::clean_model(nb.model).map_err(ApiErr::BadRequest)?;
        let block = Block {
            id: BlockId::new(),
            project_id: nb.project_id,
            branch: nb.branch.clone(),
            parent_branch,
            title: truncate(title, 200),
            status: BlockStatus::Planned,
            harness: nb.harness,
            permission_mode,
            target_node_id,
            model,
            effort: nb.effort.unwrap_or_default(),
            use_browser: nb.use_browser.unwrap_or(project.default_use_browser),
            desktop_mode: nb.desktop_mode.unwrap_or(project.default_desktop_mode),
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
        };
        let mut tx = db::begin_write(db).await?;
        db::blocks::insert(&mut *tx, &block, nb.title_source).await?;
        if let Some(of) = nb.reviews {
            db::tasks::insert_review(&mut *tx, block.id, of).await?;
        }
        db::blocks::set_sandbox_only(&mut *tx, block.id, sandbox_only).await?;
        if let Some(b) = &new_branch {
            db::branches::insert(&mut *tx, project.id, b).await?;
        }
        for d in &nb.depends_on {
            db::blocks::insert_dep(
                &mut *tx,
                &BlockDependency {
                    parent_block_id: d.block_id,
                    child_block_id: block.id,
                    require_approval: d.require_approval,
                },
            )
            .await?;
        }
        if !nb.depends_on.is_empty()
            && db::blocks::unsatisfied_parent_count(&mut *tx, block.id).await? > 0
        {
            db::blocks::set_status(&mut *tx, block.id, BlockStatus::Blocked, now).await?;
        }
        tx.commit().await?;
        self.emit_block(block.id).await;
        if !first.trim().is_empty() || !attachments.is_empty() || briefed.is_some() {
            let (text, attachments) =
                super::conversation::said(first, attachments, briefed.is_some())?;
            let ev = self
                .record_prompt(block.id, text, attachments, step, briefed)
                .await?;
            if let Some(spec) = task {
                self.begin_task(block.id, spec, ev.id).await?;
            }
        }
        if nb.submit {
            self.submit(block.id).await
        } else {
            self.block(block.id).await
        }
    }

    /// `POST /projects/{id}/branches`: a branch without a chat.
    pub async fn create_branch(&self, project: &Project, name: &str, from: &str) -> ApiResult<()> {
        self.create_branch_at(project, name, from, None).await
    }

    /// `at`: a commit of `from` to start at instead of its tip.
    pub(super) async fn create_branch_at(
        &self,
        project: &Project,
        name: &str,
        from: &str,
        at: Option<&str>,
    ) -> ApiResult<()> {
        let start = self.check_new_branch(project, name, from).await?;
        let (p, repos, db) = (project.id, &self.state.repos, &self.state.db);
        let (name, from) = (name.trim(), from.trim());
        self.revive(p, name).await?;
        repos
            .create_branch(p, name, at.unwrap_or(&start), false)
            .await
            .map_err(|e| ApiErr::Conflict(format!("creating {name} failed: {e:#}")))?;
        let row = BranchRow {
            branch: name.to_owned(),
            parent_branch: Some(from.to_owned()),
            created_at: now_ms(),
        };
        // Left over from an earlier branch of that name?
        db::branches::delete(db, p, name).await?;
        db::branches::insert(db, p, &row).await?;
        branches::changed(&self.state, p);
        Ok(())
    }

    /// Whether `name` can be created from `from`, and the commit it would start at.
    pub(super) async fn check_new_branch(
        &self,
        project: &Project,
        name: &str,
        from: &str,
    ) -> ApiResult<String> {
        let (p, db) = (project.id, &self.state.db);
        let (name, from) = (name.trim(), from.trim());
        validate_branch(name)?;
        validate_branch(from)?;
        let tips = self.state.repos.branch_tips(p).await?;
        let names: BTreeSet<String> = tips
            .heads
            .keys()
            .chain(tips.origin.keys())
            .cloned()
            .collect();
        if names.contains(name) {
            let place = if tips.heads.contains_key(name) {
                ""
            } else {
                " on origin"
            };
            return Err(ApiErr::Conflict(format!("{name} already exists{place}")));
        }
        if let Some(other) = name_clash(&names, name) {
            return Err(ApiErr::Conflict(format!(
                "Git can't have both {name} and {other}. Choose another name."
            )));
        }
        let deleted = db::deleted::get(db, p, name).await?.is_some();
        if !deleted && !db::blocks::list_for_branch(db, p, name).await?.is_empty() {
            return Err(ApiErr::Conflict(format!(
                "a chat is already creating {name}"
            )));
        }
        tips.heads
            .get(from)
            .or_else(|| tips.origin.get(from))
            .map(|t| t.sha.clone())
            .ok_or_else(|| ApiErr::NotFound(format!("branch {from}")))
    }

    /// `BlockAction::Run`.
    pub async fn run(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        match b.status {
            BlockStatus::Planned => self.submit(id).await,
            BlockStatus::Failed | BlockStatus::Stopped => {
                self.replay.lock().unwrap().insert(id);
                self.submit(id).await
            }
            BlockStatus::Blocked | BlockStatus::QueuedForLease | BlockStatus::Running => {
                // Already in flight: drop any dispatch backoff and nudge the scheduler.
                self.backoff.lock().unwrap().remove(&id);
                self.schedule().await?;
                self.block(id).await
            }
            s => Err(ApiErr::Conflict(format!(
                "cannot run a block in status {s}"
            ))),
        }
    }

    /// `BlockAction::Cancel`: stop on the node (best effort), release the lease, mark stopped.
    /// The subagents it started stop with it.
    pub async fn cancel(&self, id: BlockId) -> ApiResult<Block> {
        self.cancel_with(id, true).await
    }

    /// [`Self::cancel`]. `tell`: the chat that started this one is told that it was stopped.
    pub(super) async fn cancel_with(&self, id: BlockId, tell: bool) -> ApiResult<Block> {
        let hold = {
            let _g = self.lock.lock().await;
            let b = self.block(id).await?;
            if b.status.is_terminal() {
                return Err(ApiErr::Conflict(format!("block is already {}", b.status)));
            }
            let hold = self.release_all(id).await?;
            db::leases::dequeue_block(&self.state.db, id).await?;
            self.close_questions(id, false, super::questions::GONE)
                .await?;
            db::blocks::set_status(&self.state.db, id, BlockStatus::Stopped, now_ms()).await?;
            self.task_interrupted(id, "You stopped it.").await?;
            self.emit_block(id).await;
            hold
        };
        if let Some(h) = hold {
            self.best_effort(h.node_id, HubRequest::CancelBlock { block_id: id })
                .await;
            self.emit_lease(h.project_id, &h.branch).await;
        }
        self.reviewer_ended(id).await?;
        self.stop_below(id).await?;
        if tell {
            self.child_ended(id, super::agents::Ended::Stopped).await?;
        }
        self.schedule().await?;
        self.block(id).await
    }

    /// `BlockAction::StopSubagent`: the agent's own subagent stops, the chat goes on. A subagent
    /// can outlive the turn that started it, so the node is the one the chat last ran on.
    pub async fn stop_subagent(&self, id: BlockId, session_id: String) -> ApiResult<Block> {
        let b = self.block(id).await?;
        let hold = db::leases::get_hold(&self.state.db, id).await?;
        let node = hold.map(|h| h.node_id).or(b.target_node_id);
        let node = node.ok_or_else(|| ApiErr::Conflict("this chat is not on a node".into()))?;
        let req = HubRequest::CancelSubagent {
            block_id: id,
            session_id,
        };
        match self.dispatch.request(node, req).await {
            Ok(_) => Ok(b),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::Conflict(
                "the agent is not running any more, so nothing is left to stop".into(),
            )),
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    /// Stop what listens on `port` for this chat, on the node that reported it.
    /// The user takes a chat's screen over or gives it back (`docs/Computer_Use.md`).
    pub async fn take_desktop(
        &self,
        id: BlockId,
        node: NodeId,
        taken: bool,
        focus: Option<i64>,
    ) -> ApiResult<turnout_protocol::desktop::DesktopState> {
        let req = HubRequest::DesktopTake {
            block_id: id,
            taken,
            focus,
        };
        match self.dispatch.request(node, req).await {
            Ok(turnout_protocol::rpc::DaemonResponse::Desktop(s)) => Ok(s),
            Ok(other) => Err(ApiErr::Internal(anyhow::anyhow!(
                "unexpected answer {other:?}"
            ))),
            Err(e) if e.code == codes::NOT_FOUND => {
                Err(ApiErr::NotFound("the chat has no screen".into()))
            }
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    pub async fn stop_port(&self, id: BlockId, node: NodeId, port: u16) -> ApiResult<()> {
        let req = HubRequest::StopPort { block_id: id, port };
        match self.dispatch.request(node, req).await {
            Ok(_) => Ok(()),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::NotFound(
                "nothing listens on that port any more".into(),
            )),
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    pub async fn bg_output(
        &self,
        block_id: BlockId,
        node: NodeId,
        id: String,
        lines: u32,
    ) -> ApiResult<String> {
        let req = HubRequest::BgOutput {
            block_id,
            id,
            lines,
        };
        match self.dispatch.request(node, req).await {
            Ok(turnout_protocol::rpc::DaemonResponse::BgOutput { output }) => Ok(output),
            Ok(other) => Err(ApiErr::Internal(anyhow::anyhow!(
                "unexpected BgOutput response: {other:?}"
            ))),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::NotFound(e.message)),
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    pub async fn bg_stop(&self, block_id: BlockId, node: NodeId, id: String) -> ApiResult<()> {
        let req = HubRequest::BgStop { block_id, id };
        match self.dispatch.request(node, req).await {
            Ok(_) => Ok(()),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::NotFound(e.message)),
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    /// `BlockAction::Approve`: resolve a pending ACP permission (running block with a hold),
    /// or pass a DAG approval gate / merge review (no hold) -> `completed`.
    pub async fn approve(
        &self,
        id: BlockId,
        request_id: Option<String>,
        choice: Option<String>,
    ) -> ApiResult<Block> {
        self.resolve(id, request_id, choice, true).await
    }

    /// `BlockAction::Reject`.
    pub async fn reject(&self, id: BlockId, request_id: Option<String>) -> ApiResult<Block> {
        self.resolve(id, request_id, None, false).await
    }

    async fn resolve(
        &self,
        id: BlockId,
        request_id: Option<String>,
        choice: Option<String>,
        approve: bool,
    ) -> ApiResult<Block> {
        let db = &self.state.db;
        let b = self.block(id).await?;
        let hold = db::leases::get_hold(db, id).await?;
        if let Some(h) = hold {
            // ACP permission request on a running block.
            let reqs = db::events::list_of_type(db, id, SessionEventType::ApprovalReq).await?;
            let resolved = db::events::list_of_type(db, id, SessionEventType::ApprovalRes).await?;
            let is_resolved = |rid: &str| {
                resolved.iter().any(|e| {
                    matches!(&e.payload, SessionPayload::ApprovalRes { request_id, .. } if request_id == rid)
                })
            };
            let (rid, options) = match &request_id {
                Some(r) => {
                    let opts = reqs.iter().find_map(|e| match &e.payload {
                        SessionPayload::ApprovalReq {
                            request_id,
                            options,
                            ..
                        } if request_id == r => Some(options.clone()),
                        _ => None,
                    });
                    (r.clone(), opts.unwrap_or_default())
                }
                None => reqs
                    .iter()
                    .rev()
                    .find_map(|e| match &e.payload {
                        SessionPayload::ApprovalReq {
                            request_id,
                            options,
                            ..
                        } if !is_resolved(request_id) => {
                            Some((request_id.clone(), options.clone()))
                        }
                        _ => None,
                    })
                    .ok_or_else(|| ApiErr::Conflict("no pending approval request".into()))?,
            };
            let offered = |kinds: [ApprovalKind; 2]| {
                kinds
                    .iter()
                    .find_map(|k| options.iter().find(|o| o.kind == *k))
                    .map(|o| o.id.clone())
            };
            let choice = if approve {
                choice
                    .or_else(|| offered([ApprovalKind::AllowOnce, ApprovalKind::AllowAlways]))
                    .unwrap_or_else(|| "allow".into())
            } else {
                offered([ApprovalKind::RejectOnce, ApprovalKind::RejectAlways])
                    .unwrap_or_else(|| "reject".into())
            };
            self.dispatch
                .request(
                    h.node_id,
                    HubRequest::ResolvePermission {
                        block_id: id,
                        request_id: rid.clone(),
                        choice: choice.clone(),
                    },
                )
                .await
                .map_err(|e| ApiErr::NodeOffline(e.message))?;
            self.append_event(
                id,
                SessionPayload::ApprovalRes {
                    request_id: rid,
                    choice,
                },
            )
            .await?;
            {
                let _g = self.lock.lock().await;
                let cur = self.block(id).await?;
                if cur.status == BlockStatus::NeedsApproval {
                    db::blocks::set_status(db, id, BlockStatus::Running, now_ms()).await?;
                    self.emit_block(id).await;
                }
            }
            return self.block(id).await;
        }

        // DAG approval gate / merge review.
        if b.status != BlockStatus::NeedsApproval {
            return Err(ApiErr::Conflict(format!(
                "block is {}, not waiting for approval",
                b.status
            )));
        }
        let finished = match approve {
            true => self.approve_reconcile(&b).await?,
            false => None,
        };
        {
            let _g = self.lock.lock().await;
            let next = match finished {
                Some(s) => s,
                None if approve => BlockStatus::Completed,
                None => BlockStatus::Failed,
            };
            db::blocks::set_status(db, id, next, now_ms()).await?;
            self.emit_block(id).await;
        }
        self.append_event(
            id,
            SessionPayload::ApprovalRes {
                request_id: request_id.unwrap_or_else(|| "gate".into()),
                choice: if approve {
                    choice.unwrap_or_else(|| "approve".into())
                } else {
                    "reject".into()
                },
            },
        )
        .await?;
        self.schedule().await?;
        self.block(id).await
    }

    /// `BlockAction::Snapshot`: force a Git + CAS snapshot on the running node.
    pub async fn snapshot(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        let h = db::leases::get_hold(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::Conflict("block is not running".into()))?;
        match self
            .dispatch
            .request(
                h.node_id,
                HubRequest::Snapshot {
                    project_id: b.project_id,
                    branch: b.branch.clone(),
                },
            )
            .await
        {
            Ok(_) => self.block(id).await,
            Err(e) => Err(ApiErr::NodeOffline(e.message)),
        }
    }

    /// Have the node that holds `branch` push its commits and uncommitted work now. Does
    /// nothing if there is none or it can't; waits at most [`SYNC_TIMEOUT`].
    pub async fn sync_branch(&self, project_id: ProjectId, branch: &str) -> ApiResult<()> {
        let db = &self.state.db;
        let Some(node) = db::leases::get(db, project_id, branch)
            .await?
            .and_then(|l| l.holder_node_id)
        else {
            return Ok(());
        };
        let up = db::nodes::get(db, node)
            .await?
            .is_some_and(|n| matches!(n.status, NodeStatus::Online | NodeStatus::Draining));
        if up {
            let req = HubRequest::Snapshot {
                project_id,
                branch: branch.to_owned(),
            };
            if tokio::time::timeout(SYNC_TIMEOUT, self.best_effort(node, req))
                .await
                .is_err()
            {
                tracing::warn!(%node, %branch, "node took too long to sync");
            }
        }
        Ok(())
    }

    /// `BlockAction::Rebase`: Agent-Managed Rebase block onto `origin/<default>`.
    pub async fn rebase(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        self.usable(b.project_id, &b.branch).await?;
        let project = db::projects::get(&self.state.db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let onto = format!("origin/{}", project.default_branch);
        self.create_block(NewBlock {
            project_id: b.project_id,
            title: format!("Agent-Managed Rebase: {} onto {onto}", b.branch),
            step: Some(StepKind::Reconcile),
            step_input: None,
            branch: b.branch.clone(),
            parent_branch: Some(project.default_branch.clone()),
            harness: b.harness,
            permission_mode: None,
            model: b.model.clone(),
            effort: Some(b.effort),
            use_browser: Some(b.use_browser),
            desktop_mode: Some(b.desktop_mode),
            target_node_id: b.target_node_id,
            sandbox_backend_id: None,
            prompt: Some(format!(
                "Snapshot dirty files, rebase `{}` onto `{onto}`, resolve any conflicts preserving \
                 the intent of both sides, restore dirty files, run the repo check_cmd, then stop \
                 for approval.",
                b.branch
            )),
            attachments: vec![],
            task: None,
            reviews: None,
            depends_on: vec![],
            title_source: turnout_protocol::model::TitleSource::Turnout,
            submit: true,
        })
        .await
    }

    /// Force Unlock: bump `lease_epoch`, drop holds, revoke the old holder, re-queue its
    /// blocks (granted directly to `grant_to` if that node is online).
    pub async fn force_unlock(
        &self,
        project_id: ProjectId,
        branch: &str,
        grant_to: Option<NodeId>,
    ) -> ApiResult<BranchLease> {
        let db = &self.state.db;
        let (old_holder, new_epoch, actions) = {
            let _g = self.lock.lock().await;
            let grant_tier = match grant_to {
                Some(n) => Some(
                    db::nodes::get(db, n)
                        .await?
                        .ok_or_else(|| ApiErr::NotFound(format!("node {n}")))?
                        .isolation_tier,
                ),
                None => None,
            };
            let now = now_ms();
            let mut tx = db::begin_write(db).await?;
            let mut lease = db::leases::get(&mut *tx, project_id, branch)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("no lease for branch {branch}")))?;
            let old_holder = lease.holder_node_id;
            let holds = db::leases::delete_holds_for_branch(&mut *tx, project_id, branch).await?;
            db::leases::delete_lock(&mut *tx, project_id, branch).await?;
            db::edits::delete_on(&mut *tx, project_id, branch).await?;
            let new_holder = match grant_to {
                Some(n) => Some(n),
                None => db::leases::queue_for_branch(&mut *tx, project_id, branch)
                    .await?
                    .first()
                    .map(|q| q.target_node_id),
            };
            lease.lease_epoch += 1;
            lease.holder_node_id = new_holder;
            lease.active_count = 0;
            lease.updated_at = now;
            db::leases::save(&mut *tx, &lease).await?;
            let mut requeued = Vec::new();
            for h in &holds {
                if let Some(b) = db::blocks::get(&mut *tx, h.block_id).await?
                    && matches!(b.status, BlockStatus::Running | BlockStatus::NeedsApproval)
                {
                    db::blocks::set_status(&mut *tx, b.id, BlockStatus::QueuedForLease, now)
                        .await?;
                    db::blocks::set_target(&mut *tx, b.id, grant_to, now).await?;
                    if let Some(t) = grant_tier {
                        let sandboxed = t == IsolationTier::Sandboxed;
                        db::blocks::set_sandbox_only(&mut *tx, b.id, sandboxed).await?;
                    }
                    requeued.push(b.id);
                }
            }
            tx.commit().await?;
            for id in &requeued {
                self.emit_block(*id).await;
            }
            self.emit_lease(project_id, branch).await;

            // Grant directly to `grant_to` (bypassing the FIFO queue) when it can run them.
            let mut actions = Vec::new();
            if let Some(n) = grant_to
                && let Some(node) = db::nodes::get(db, n).await?
                && node.status == NodeStatus::Online
                && node.capabilities.runner.is_some()
            {
                for id in &requeued {
                    let lease = db::leases::get(db, project_id, branch)
                        .await?
                        .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease vanished")))?;
                    let b = self.block(*id).await?;
                    actions.push(self.start(&b, n, &lease, now).await?);
                }
            }
            (old_holder, lease.lease_epoch, actions)
        };
        self.notice_project(
            project_id,
            NoticeLevel::Warn,
            format!("{branch} is unlocked. The node that had it can't save to it any more."),
        )
        .await;
        if let Some(old) = old_holder
            && Some(old) != grant_to
        {
            self.best_effort(
                old,
                HubRequest::RevokeLease {
                    project_id,
                    branch: branch.to_owned(),
                    new_epoch,
                },
            )
            .await;
        }
        let started: Vec<Action> = actions;
        self.execute(started).await;
        self.schedule().await?;
        db::leases::get(db, project_id, branch)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("no lease for branch {branch}")))
    }

    /// Mint a one-time join token owned by `owner`.
    pub async fn mint_join_token_for(
        &self,
        owner: turnout_protocol::ids::UserId,
        name: &str,
        parent_node_id: Option<NodeId>,
    ) -> ApiResult<JoinTokenResponse> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        if let Some(p) = parent_node_id {
            db::nodes::get_owned(&self.state.db, p, owner)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("node {p}")))?;
        }
        let node_id = NodeId::new();
        let token = crypto::random_token(JOIN_TOKEN_PREFIX);
        let expires_at = now_ms() + JOIN_TOKEN_TTL_MS;
        db::join_tokens::insert(
            &self.state.db,
            &crypto::hash_token(&token),
            node_id,
            parent_node_id,
            Some(owner),
            name,
            expires_at,
        )
        .await?;
        Ok(JoinTokenResponse {
            node_id,
            token,
            hub_endpoint_id: self.state.nodes.hub_endpoint_id(),
            expires_at,
        })
    }

    /// Mint a one-time join token (tests/internal: owned by parent's owner or bootstrap admin).
    pub async fn mint_join_token(
        &self,
        name: &str,
        parent_node_id: Option<NodeId>,
    ) -> ApiResult<JoinTokenResponse> {
        let owner = match parent_node_id {
            Some(p) => db::nodes::owner_of(&self.state.db, p).await?,
            None => db::users::first_admin(&self.state.db).await?.map(|u| u.id),
        };
        let Some(owner) = owner else {
            return Err(ApiErr::Conflict(
                "no owner user available for join token".into(),
            ));
        };
        self.mint_join_token_for(owner, name, parent_node_id).await
    }

    /// `POST /nodes/{id}/destroy`: destroy a sandbox with the backend that made it, or forget
    /// a computer. Returns the node as last seen (status `destroying`).
    pub async fn destroy(&self, id: NodeId) -> ApiResult<Node> {
        let db = &self.state.db;
        let owner = self.state.node_owner(id).await;
        let mut node = db::nodes::get(db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
        let before = std::mem::replace(&mut node.status, NodeStatus::Destroying);
        db::nodes::set_status(db, id, NodeStatus::Destroying, now_ms()).await?;
        self.emit_node(id).await;
        if let Err(e) = self.destroy_instance(&node).await {
            // Still there, so it must stay usable and destroyable.
            db::nodes::set_status(db, id, before, now_ms()).await?;
            self.emit_node(id).await;
            return Err(e);
        }
        self.remove_node(id).await?;
        if node.sandbox_backend.is_some() {
            self.state
                .emit_opt(owner, ServerEvent::SandboxBackendsChanged);
        }
        Ok(node)
    }

    /// Delete a node row and every reference to it; re-queue its running blocks.
    pub async fn remove_node(&self, id: NodeId) -> ApiResult<()> {
        let db = &self.state.db;
        let owner = self.state.node_owner(id).await;
        let had_branches = db::leases::projects_on(db, id).await?;
        let touched = {
            let _g = self.lock.lock().await;
            let now = now_ms();
            let mut tx = db::begin_write(db).await?;
            let holds = db::leases::holds_for_node(&mut *tx, id).await?;
            let locks = db::leases::delete_locks_on_node(&mut *tx, id).await?;
            for h in &holds {
                db::leases::delete_hold(&mut *tx, h.block_id).await?;
                db::blocks::set_status(&mut *tx, h.block_id, BlockStatus::QueuedForLease, now)
                    .await?;
            }
            db::blocks::clear_target_node(&mut *tx, id).await?;
            db::leases::clear_holder_node(&mut *tx, id).await?;
            db::leases::dequeue_node(&mut *tx, id).await?;
            db::leases::clear_snapshot_node(&mut *tx, id).await?;
            db::join_tokens::delete_for_node(&mut *tx, id).await?;
            db::nodes::delete(&mut *tx, id).await?;
            for h in holds.iter().chain(&locks) {
                db::leases::refresh_active_count(&mut *tx, h.project_id, &h.branch, now).await?;
            }
            tx.commit().await?;
            holds
        };
        self.state.forget_node_owner(id);
        self.state
            .emit_opt(owner, ServerEvent::NodeRemoved { node_id: id });
        for h in &touched {
            self.emit_block(h.block_id).await;
            self.emit_lease(h.project_id, &h.branch).await;
        }
        for p in had_branches {
            branches::changed(&self.state, p);
        }
        self.schedule_soon(Duration::from_millis(0));
        Ok(())
    }
}
