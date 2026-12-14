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
    api::{DependsOn, JoinTokenResponse, ProvisionRequest},
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        Block, BlockDependency, BlockKind, BlockStatus, BranchLease, Effort, HarnessKind,
        IsolationTier, Node, NodeCapabilities, NodeStatus, PermissionMode, Project, SessionEvent,
        SessionEventType, SessionPayload,
    },
    now_ms,
    rpc::{DaemonResponse, HubRequest, ProviderOp},
};

/// Join tokens are valid for one hour.
pub const JOIN_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
pub const JOIN_TOKEN_PREFIX: &str = "tj";

/// Input for [`Scheduler::create_block`].
#[derive(Clone, Debug)]
pub struct NewBlock {
    pub project_id: ProjectId,
    pub title: String,
    pub kind: BlockKind,
    pub branch: String,
    pub parent_branch: Option<String>,
    pub harness: HarnessKind,
    pub permission_mode: Option<PermissionMode>,
    pub effort: Option<Effort>,
    pub target_node_id: Option<NodeId>,
    pub plan_mode: bool,
    pub prompt: Option<String>,
    pub depends_on: Vec<DependsOn>,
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

/// Extract checklist items from Plan Mode output. Prefers `- [ ]` checkboxes, then numbered
/// lists, then plain bullets.
pub fn parse_checklist(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let checkbox: Vec<String> = lines
        .iter()
        .filter_map(|l| {
            let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* "))?;
            let rest = l
                .strip_prefix("[ ]")
                .or_else(|| l.strip_prefix("[x]"))
                .or_else(|| l.strip_prefix("[X]"))?;
            Some(rest.trim().to_owned())
        })
        .filter(|s| !s.is_empty())
        .collect();
    if !checkbox.is_empty() {
        return checkbox;
    }
    let numbered: Vec<String> = lines
        .iter()
        .filter_map(|l| {
            let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
            if digits == 0 {
                return None;
            }
            let rest = l[digits..]
                .strip_prefix(". ")
                .or_else(|| l[digits..].strip_prefix(") "))?;
            Some(rest.trim().to_owned())
        })
        .filter(|s| !s.is_empty())
        .collect();
    if !numbered.is_empty() {
        return numbered;
    }
    lines
        .iter()
        .filter_map(|l| l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

impl Scheduler {
    pub(super) async fn block(&self, id: BlockId) -> ApiResult<Block> {
        db::blocks::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))
    }

    /// Append a Hub-originated session event and broadcast it.
    pub async fn append_event(
        &self,
        block_id: BlockId,
        payload: SessionPayload,
    ) -> ApiResult<SessionEvent> {
        let ev = db::events::append(
            &self.state.db,
            SessionEventId::new(),
            block_id,
            &payload,
            now_ms(),
        )
        .await?
        .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("duplicate session event id")))?;
        self.state
            .emit(ServerEvent::SessionEventAppended { event: ev.clone() });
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
        let target = match nb.target_node_id {
            Some(t) => Some(
                db::nodes::get(db, t)
                    .await?
                    .ok_or_else(|| ApiErr::NotFound(format!("node {t}")))?,
            ),
            None => None,
        };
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
            && self
                .state
                .repos
                .tip(project.id, &nb.branch)
                .await?
                .is_none()
            && db::blocks::list_for_branch(db, project.id, &nb.branch)
                .await?
                .is_empty())
        .then(|| BranchRow {
            branch: nb.branch.clone(),
            parent_branch: parent_branch.clone(),
            created_at: now,
        });
        let block = Block {
            id: BlockId::new(),
            project_id: nb.project_id,
            branch: nb.branch.clone(),
            parent_branch,
            title: truncate(title, 200),
            kind: nb.kind,
            status: BlockStatus::Planned,
            harness: nb.harness,
            permission_mode,
            target_node_id: nb.target_node_id,
            plan_mode: nb.plan_mode || nb.kind == BlockKind::Plan,
            effort: nb.effort,
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
            created_at: now,
            updated_at: now,
        };
        let mut tx = db::begin_write(db).await?;
        db::blocks::insert(&mut *tx, &block).await?;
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
        if let Some(p) = nb
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            self.append_event(block.id, SessionPayload::UserPrompt { text: p.to_owned() })
                .await?;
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
        if !db::blocks::list_for_branch(db, p, name).await?.is_empty() {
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
            BlockStatus::Failed => {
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

    /// `BlockAction::Cancel`: stop on the node (best effort), release lease, mark failed.
    pub async fn cancel(&self, id: BlockId) -> ApiResult<Block> {
        let hold = {
            let _g = self.lock.lock().await;
            let b = self.block(id).await?;
            if b.status.is_terminal() {
                return Err(ApiErr::Conflict(format!("block is already {}", b.status)));
            }
            let hold = self.release_hold(id).await?;
            db::leases::dequeue_block(&self.state.db, id).await?;
            db::blocks::set_status(&self.state.db, id, BlockStatus::Failed, now_ms()).await?;
            self.emit_block(id).await;
            hold
        };
        if let Some(h) = hold {
            self.best_effort(h.node_id, HubRequest::CancelBlock { block_id: id })
                .await;
            self.emit_lease(h.project_id, &h.branch).await;
        }
        self.schedule().await?;
        self.block(id).await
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
            let choice = if approve {
                choice
                    .or_else(|| {
                        options
                            .iter()
                            .find(|o| o.starts_with("allow") || o.starts_with("approve"))
                            .cloned()
                    })
                    .or_else(|| options.first().cloned())
                    .unwrap_or_else(|| "allow".into())
            } else {
                options
                    .iter()
                    .find(|o| o.starts_with("reject") || o.starts_with("deny"))
                    .cloned()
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
            true => self.finish_merge_request(&b).await?,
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

    /// `POST /blocks/{id}/prompt`: record the prompt; forward if running, resume if idle.
    pub async fn prompt(&self, id: BlockId, text: String) -> ApiResult<SessionEvent> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(ApiErr::BadRequest("prompt must not be empty".into()));
        }
        let b = self.block(id).await?;
        if b.status == BlockStatus::Merged {
            return Err(ApiErr::Conflict("block is merged".into()));
        }
        let ev = self
            .append_event(id, SessionPayload::UserPrompt { text: text.clone() })
            .await?;
        match db::leases::get_hold(&self.state.db, id).await? {
            Some(h) => {
                if self
                    .best_effort(h.node_id, HubRequest::Prompt { block_id: id, text })
                    .await
                {
                    self.delivered.lock().unwrap().insert(id, ev.seq);
                } else {
                    self.notice(
                        NoticeLevel::Warn,
                        format!(
                            "prompt saved; node {} unreachable, it will be delivered on resume",
                            h.node_id
                        ),
                    );
                }
            }
            // Includes a finished turn waiting for review: the reply continues the chat.
            None if matches!(
                b.status,
                BlockStatus::Completed | BlockStatus::Failed | BlockStatus::NeedsApproval
            ) =>
            {
                self.submit(id).await?;
            }
            None => {} // planned / blocked / queued: delivered with StartBlock
        }
        Ok(ev)
    }

    /// Synthesize the Handoff Context Block (goal, diff stat, recent turns).
    pub async fn handoff_context(&self, b: &Block, to: HarnessKind) -> ApiResult<String> {
        let db = &self.state.db;
        let mut s = format!(
            "# Handoff Context\n\nGoal: {}\nBranch: {}\nHandoff: {} -> {}\n",
            b.title, b.branch, b.harness, to
        );
        s.push_str("\n## Changes so far\n");
        match db::events::latest_of_type(db, b.id, SessionEventType::Diff).await? {
            Some(SessionEvent {
                payload: SessionPayload::Diff { stat, .. },
                ..
            }) if !stat.trim().is_empty() => {
                s.push_str("```\n");
                s.push_str(stat.trim_end());
                s.push_str("\n```\n");
            }
            _ => s.push_str(&format!(
                "{} files changed, +{} -{}\n",
                b.files_changed, b.lines_added, b.lines_deleted
            )),
        }
        s.push_str("\n## Recent turns\n");
        for t in self.turns(b.id, 12, 600).await? {
            s.push_str(&t);
            s.push('\n');
        }
        Ok(s)
    }

    /// The last `max` messages of a chat as Markdown list items, each cut to `len` characters.
    pub(super) async fn turns(
        &self,
        id: BlockId,
        max: usize,
        len: usize,
    ) -> ApiResult<Vec<String>> {
        let mut turns = Vec::new();
        // By type, so that a long run of tool calls doesn't push the conversation out.
        for t in [
            SessionEventType::UserPrompt,
            SessionEventType::AgentMsg,
            SessionEventType::ApprovalRes,
        ] {
            turns.extend(db::events::list_of_type(&self.state.db, id, t).await?);
        }
        turns.sort_by_key(|e| e.seq);
        let skip = turns.len().saturating_sub(max);
        Ok(turns[skip..]
            .iter()
            .filter_map(|e| match &e.payload {
                SessionPayload::UserPrompt { text } => {
                    Some(format!("- **user**: {}", truncate(text, len)))
                }
                SessionPayload::AgentMsg { text, harness } => {
                    Some(format!("- **{harness}**: {}", truncate(text, len)))
                }
                SessionPayload::ApprovalRes { choice, .. } => Some(format!("- decision: {choice}")),
                _ => None,
            })
            .collect())
    }

    /// `BlockAction::Handoff`: switch harness mid-block.
    pub async fn handoff(&self, id: BlockId, to: HarnessKind) -> ApiResult<Block> {
        let b = self.block(id).await?;
        if b.harness == to {
            return Err(ApiErr::BadRequest(format!("block already uses {to}")));
        }
        let context = self.handoff_context(&b, to).await?;
        self.append_event(
            id,
            SessionPayload::Handoff {
                from: b.harness,
                to,
                context: context.clone(),
            },
        )
        .await?;
        db::blocks::set_harness(&self.state.db, id, to, now_ms()).await?;
        self.emit_block(id).await;
        if let Some(h) = db::leases::get_hold(&self.state.db, id).await? {
            self.best_effort(
                h.node_id,
                HubRequest::SwitchHarness {
                    block_id: id,
                    to,
                    context,
                },
            )
            .await;
        }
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

    /// `BlockAction::RunHere`: execute a Plan Mode checklist inside the plan block itself.
    pub async fn run_here(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        if !(b.plan_mode || b.kind == BlockKind::Plan) {
            return Err(ApiErr::BadRequest("not a Plan Mode block".into()));
        }
        let mut nb = b.clone();
        nb.plan_mode = false;
        nb.updated_at = now_ms();
        db::blocks::save(&self.state.db, &nb).await?;
        self.emit_block(id).await;
        let text = "Execute the plan checklist above in this block, step by step.".to_string();
        self.prompt(id, text).await?;
        if b.status == BlockStatus::Planned {
            self.submit(id).await?;
        }
        self.block(id).await
    }

    /// `BlockAction::ExplodeToGraph`: one `task` block per checklist item, chained
    /// (`plan -> item1 -> item2 ...`). The first item is `planned` (click Run), the rest
    /// `blocked` and run automatically as predecessors complete.
    pub async fn explode(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        if !(b.plan_mode || b.kind == BlockKind::Plan) {
            return Err(ApiErr::BadRequest("not a Plan Mode block".into()));
        }
        let msgs = db::events::list_of_type(&self.state.db, id, SessionEventType::AgentMsg).await?;
        let text: String = msgs
            .iter()
            .filter_map(|e| match &e.payload {
                SessionPayload::AgentMsg { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let items = parse_checklist(&text);
        if items.is_empty() {
            return Err(ApiErr::BadRequest(
                "plan output contains no checklist items".into(),
            ));
        }
        let mut prev = id;
        for item in items {
            let child = self
                .create_block(NewBlock {
                    project_id: b.project_id,
                    title: truncate(&item, 120),
                    kind: BlockKind::Task,
                    branch: b.branch.clone(),
                    parent_branch: b.parent_branch.clone(),
                    harness: b.harness,
                    permission_mode: Some(b.permission_mode),
                    effort: b.effort,
                    target_node_id: b.target_node_id,
                    plan_mode: false,
                    prompt: Some(format!("{item}\n\n(Step of plan: {})", b.title)),
                    depends_on: vec![DependsOn {
                        block_id: prev,
                        require_approval: false,
                    }],
                    submit: false,
                })
                .await?;
            prev = child.id;
        }
        self.block(id).await
    }

    /// `BlockAction::Rebase`: Agent-Managed Rebase block onto `origin/<default>`.
    pub async fn rebase(&self, id: BlockId) -> ApiResult<Block> {
        let b = self.block(id).await?;
        let project = db::projects::get(&self.state.db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let onto = format!("origin/{}", project.default_branch);
        self.create_block(NewBlock {
            project_id: b.project_id,
            title: format!("Agent-Managed Rebase: {} onto {onto}", b.branch),
            kind: BlockKind::Merge,
            branch: b.branch.clone(),
            parent_branch: Some(project.default_branch.clone()),
            harness: b.harness,
            permission_mode: None,
            effort: b.effort,
            target_node_id: b.target_node_id,
            plan_mode: false,
            prompt: Some(format!(
                "Snapshot dirty files, rebase `{}` onto `{onto}`, resolve any conflicts preserving \
                 the intent of both sides, restore dirty files, run the repo check_cmd, then stop \
                 for approval.",
                b.branch
            )),
            depends_on: vec![],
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
                    actions.push(self.grant(&b, n, &lease, now).await?);
                }
            }
            (old_holder, lease.lease_epoch, actions)
        };
        self.notice(
            NoticeLevel::Warn,
            format!("Force Unlock: {branch} now at epoch {new_epoch}"),
        );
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

    /// Mint a one-time join token (optionally for a provider child).
    pub async fn mint_join_token(
        &self,
        name: &str,
        parent_node_id: Option<NodeId>,
    ) -> ApiResult<JoinTokenResponse> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        if let Some(p) = parent_node_id {
            db::nodes::get(&self.state.db, p)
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

    /// `POST /nodes/{id}/provision`: ask a provider node to spawn a sandboxed child.
    pub async fn provision(&self, parent_id: NodeId, req: ProvisionRequest) -> ApiResult<Node> {
        let db = &self.state.db;
        let parent = db::nodes::get(db, parent_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {parent_id}")))?;
        if parent.status != NodeStatus::Online {
            return Err(ApiErr::NodeOffline(format!(
                "node {parent_id} is {}",
                parent.status
            )));
        }
        if !parent
            .capabilities
            .providers
            .iter()
            .any(|p| p.kind == req.provider)
        {
            return Err(ApiErr::BadRequest(format!(
                "node {} has no {} provider",
                parent.name, req.provider
            )));
        }
        let jt = self.mint_join_token(&req.name, Some(parent_id)).await?;
        let child = Node {
            id: jt.node_id,
            parent_node_id: Some(parent_id),
            name: req.name.trim().to_owned(),
            endpoint_id: None,
            isolation_tier: IsolationTier::Sandboxed,
            capabilities: NodeCapabilities::default(),
            provider_instance: None,
            status: NodeStatus::Provisioning,
            last_seen_at: now_ms(),
        };
        db::nodes::upsert(db, &child).await?;
        self.emit_node(child.id).await;
        let res = self
            .dispatch
            .request(
                parent_id,
                HubRequest::Provision {
                    child_node_id: child.id,
                    provider: req.provider,
                    name: child.name.clone(),
                    template: req.template,
                    join_token: jt.token,
                    hub_endpoint_id: jt.hub_endpoint_id,
                },
            )
            .await;
        match res {
            Ok(DaemonResponse::Provisioned { provider_instance }) => {
                db::nodes::set_provider_instance(db, child.id, Some(&provider_instance)).await?;
                self.emit_node(child.id).await;
            }
            Ok(_) => {}
            Err(e) => {
                db::join_tokens::delete_for_node(db, child.id).await?;
                db::nodes::delete(db, child.id).await?;
                self.state
                    .emit(ServerEvent::NodeRemoved { node_id: child.id });
                return Err(ApiErr::NodeOffline(format!(
                    "provision failed: {}",
                    e.message
                )));
            }
        }
        db::nodes::get(db, child.id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {}", child.id)))
    }

    /// `POST /nodes/{id}/destroy`: destroy a provider child (via its parent) or forget a
    /// root node. Returns the node as last seen (status `destroying`).
    pub async fn destroy(&self, id: NodeId) -> ApiResult<Node> {
        let db = &self.state.db;
        let mut node = db::nodes::get(db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
        let before = std::mem::replace(&mut node.status, NodeStatus::Destroying);
        db::nodes::set_status(db, id, NodeStatus::Destroying, now_ms()).await?;
        self.emit_node(id).await;
        if let (Some(parent), Some(instance)) =
            (node.parent_node_id, node.provider_instance.clone())
            && let Err(e) = self
                .dispatch
                .request(
                    parent,
                    HubRequest::ProviderOp {
                        child_node_id: id,
                        provider_instance: instance,
                        op: ProviderOp::Destroy,
                    },
                )
                .await
        {
            // Still there, so it must stay usable and destroyable.
            db::nodes::set_status(db, id, before, now_ms()).await?;
            self.emit_node(id).await;
            return Err(ApiErr::NodeOffline(format!(
                "destroy failed: {}",
                e.message
            )));
        }
        self.remove_node(id).await?;
        Ok(node)
    }

    /// Delete a node row and every reference to it; re-queue its running blocks.
    pub async fn remove_node(&self, id: NodeId) -> ApiResult<()> {
        let db = &self.state.db;
        let touched = {
            let _g = self.lock.lock().await;
            let now = now_ms();
            let mut tx = db::begin_write(db).await?;
            let holds = db::leases::holds_for_node(&mut *tx, id).await?;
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
            for h in &holds {
                db::leases::refresh_active_count(&mut *tx, h.project_id, &h.branch, now).await?;
            }
            tx.commit().await?;
            holds
        };
        self.state.emit(ServerEvent::NodeRemoved { node_id: id });
        for h in &touched {
            self.emit_block(h.block_id).await;
            self.emit_lease(h.project_id, &h.branch).await;
        }
        self.schedule_soon(Duration::from_millis(0));
        Ok(())
    }
}
