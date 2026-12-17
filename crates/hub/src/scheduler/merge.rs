//! Bringing branches together on the Hub's bare mirror (no checkout needed): one or several
//! branches into one ([`Scheduler::merge_branches`]), or `origin/<b>` into `<b>`
//! ([`Scheduler::pull_branch`]).
//!
//! 1. Refuse while a chat works on a branch involved.
//! 2. Ask the node holding each branch to commit and push leftover changes
//!    (`HubRequest::CommitBranch`), so "merge" means *everything the chat did*.
//! 3. Merge in the mirror ([`crate::git::RepoStore::merge`]): fast-forward or merge commit.
//!    Several branches go one after the other, fewest conflicts first.
//! 4. Conflicts change nothing in the mirror, and stop it. Optionally a **Reconcile step** in a
//!    chat on the branch that receives finishes that one ([`Scheduler::start_reconcile`]): its
//!    folder is put in the middle of the real merge ([`Scheduler::merge_to_start`]), and whoever
//!    finishes it there, an agent or the user by hand, has merged. The rest follow afterwards.
//!
//! A step is done once the branch contains what came in, the merge is concluded and no conflict
//! markers are left ([`Scheduler::settle`]): after each turn of its chat, on approval (if the user
//! asked to approve), or when the Hub notices it on its tick. Then the chat is a plain chat again.

use super::{NewBlock, Scheduler, ops::validate_branch};
use crate::{
    branches, code, collab, db,
    db::merges::{Follow, Kind, Reconcile},
    error::{ApiErr, ApiResult},
    git::{Merged, collab::Replayed},
    history,
};
use std::time::Duration;
use turnout_protocol::{
    api::{
        BranchCompare, BranchMerge, MergeBranchesRequest, MergeBranchesResponse, MergeOutcome,
        MergePreviewRequest, MergeStatus, PullBranchRequest, ReconcileWith, UncommittedWork,
        UnfinishedKind, UnfinishedOp,
    },
    collab::BringIn,
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{
        Block, BlockStatus, HarnessKind, NodeStatus, Project, SessionEventType, SessionPayload,
        StepKind, UndoReason,
    },
    now_ms,
    rpc::{DaemonResponse, HubRequest, RpcError, StartMerge, rpc_error_codes},
};

/// One merge to do: `source` into `branch`.
struct Job {
    p: Project,
    /// Receives.
    branch: String,
    kind: Kind,
    /// The branch that comes in ([`Kind::Merge`]), else `branch`.
    source: String,
    message: String,
}

impl Job {
    fn merge(p: Project, head: &str, base: &str, message: Option<&str>) -> Self {
        let message = message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(|| format!("Merge {head} into {base}"), str::to_owned);
        Self {
            p,
            branch: base.to_owned(),
            kind: Kind::Merge,
            source: head.to_owned(),
            message,
        }
    }

    fn pull(p: Project, branch: &str) -> Self {
        Self {
            p,
            branch: branch.to_owned(),
            kind: Kind::Pull,
            source: branch.to_owned(),
            message: format!("Merge origin/{branch} into {branch}"),
        }
    }

    fn replay(p: Project, branch: &str) -> Self {
        Self {
            p,
            branch: branch.to_owned(),
            kind: Kind::Replay,
            source: branch.to_owned(),
            message: format!("Put the commits of {branch} on top of origin/{branch}"),
        }
    }

    fn of(p: Project, r: &Reconcile) -> Self {
        let mut job = match r.kind {
            Kind::Merge => Self::merge(p, &r.source, &r.branch, None),
            Kind::Pull => Self::pull(p, &r.branch),
            Kind::Replay => Self::replay(p, &r.branch),
        };
        job.message = r.message.clone();
        job
    }

    /// What comes in, as people call it.
    fn source_name(&self) -> String {
        match self.kind {
            Kind::Merge => self.source.clone(),
            Kind::Pull | Kind::Replay => format!("origin/{}", self.branch),
        }
    }

    fn source_ref(&self) -> String {
        match self.kind {
            Kind::Merge => format!("refs/heads/{}", self.source),
            Kind::Pull | Kind::Replay => format!("refs/remotes/origin/{}", self.branch),
        }
    }

    fn branches(&self) -> impl Iterator<Item = &str> + Clone {
        let source = (self.kind == Kind::Merge).then_some(self.source.as_str());
        std::iter::once(self.branch.as_str()).chain(source)
    }

    fn done(&self) -> String {
        match self.kind {
            Kind::Replay => format!(
                "Put the commits of {} on top of {}",
                self.branch,
                self.source_name()
            ),
            _ => format!("Merged {} into {}", self.source_name(), self.branch),
        }
    }
}

/// Where a Reconcile step is.
enum Settled {
    Done,
    /// Resolved; waits for the user's approval before it is committed.
    Ready,
    /// Not finished, and why.
    NotYet(String),
}

/// What [`Scheduler::settle`] may do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settle {
    /// Only notice a step that is done (the Hub's tick).
    Look,
    /// The chat's turn ended: sync, and commit a resolved merge unless the user approves.
    TurnEnded,
    /// The user approved: commit it.
    Approved,
}

/// Where a branch's worktree is, and what is uncommitted in it.
pub(super) struct Worktree {
    pub(super) node: Option<(NodeId, String, bool)>,
    uncommitted: Vec<String>,
    unfinished: Option<UnfinishedOp>,
}

impl Worktree {
    /// Why what is in the middle of something there can't be committed.
    fn unfinished(&self, branch: &str) -> Option<String> {
        let u = self.unfinished.as_ref()?;
        // Only the commit is missing, which its node makes, or the Hub if no node has it.
        let up = self.node.as_ref().is_none_or(|n| n.2);
        if u.kind == UnfinishedKind::Merge && u.conflicts.is_empty() && up {
            return None;
        }
        Some(refusal(u, branch))
    }
}

/// Why nothing can be committed on `branch`.
pub(crate) fn refusal(u: &UnfinishedOp, branch: &str) -> String {
    let theirs = match (&u.theirs, u.kind) {
        (Some(t), UnfinishedKind::Merge | UnfinishedKind::CherryPick) => format!(" of {t}"),
        _ => String::new(),
    };
    let files = match u.conflicts.len() {
        0 => String::new(),
        n if n > 5 => format!(" ({n} files with conflicts)"),
        _ => format!(" (conflicts in {})", u.conflicts.join(", ")),
    };
    format!(
        "A {}{theirs} is not finished on {branch}{files}. Finish or abort it first.",
        op_name(u.kind)
    )
}

/// A node's message that says the same.
pub(super) fn refused(e: RpcError) -> ApiErr {
    let mut why = e.message;
    if let Some(first) = why.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    ApiErr::Conflict(format!("{why}."))
}

pub(super) fn op_name(k: UnfinishedKind) -> &'static str {
    match k {
        UnfinishedKind::Merge => "merge",
        UnfinishedKind::Rebase => "rebase",
        UnfinishedKind::CherryPick => "cherry-pick",
        UnfinishedKind::Revert => "revert",
    }
}

fn conflict(e: anyhow::Error) -> ApiErr {
    ApiErr::Conflict(format!("{e:#}"))
}

impl Scheduler {
    /// Whether the branch of a chat, at its tip now, has been merged into another one (the
    /// default branch, and a branch brought up to date with its parent, are never "merged").
    /// For a chat whose turn ended after the merge was seen.
    pub(super) async fn branch_merged(&self, p: ProjectId, branch: &str) -> ApiResult<bool> {
        let db = &self.state.db;
        let project = self.project(p).await?;
        if branch == project.default_branch {
            return Ok(false);
        }
        let Some(tip) = self.state.repos.tip(p, branch).await? else {
            return Ok(false);
        };
        for r in db::merges::list_for_project(db, p).await? {
            if r.merge.head != branch || r.head_commit != tip {
                continue;
            }
            let parent = db::branches::get(db, p, &r.merge.base)
                .await?
                .and_then(|b| b.parent_branch)
                .unwrap_or_else(|| project.default_branch.clone());
            if branch != parent {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn project(&self, id: ProjectId) -> ApiResult<Project> {
        db::projects::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {id}")))
    }

    /// Latest commits, wherever the branches are so far.
    async fn tips(&self, p: &Project, head: &str, base: &str) -> ApiResult<(String, String)> {
        validate_branch(head)?;
        validate_branch(base)?;
        if head == base {
            return Err(ApiErr::BadRequest(
                "a branch can't be merged into itself".into(),
            ));
        }
        let tip = async |b: &str| {
            self.state.repos.tip(p.id, b).await?.ok_or_else(|| {
                ApiErr::NotFound(format!("branch {b} has no commits on the Hub yet"))
            })
        };
        Ok((tip(head).await?, tip(base).await?))
    }

    pub(super) async fn worktree(&self, p: ProjectId, branch: &str) -> ApiResult<Worktree> {
        let db = &self.state.db;
        let holder = db::leases::get(db, p, branch)
            .await?
            .and_then(|l| l.holder_node_id);
        let node = match holder {
            Some(id) => db::nodes::get(db, id).await?.map(|n| {
                let up = matches!(n.status, NodeStatus::Online | NodeStatus::Draining);
                (id, n.name, up)
            }),
            None => None,
        };
        let uncommitted = db::leases::latest_snapshot(db, p, branch)
            .await?
            .map(|(_, m)| m.files.into_keys().chain(m.deleted).collect())
            .unwrap_or_default();
        let unfinished = code::unfinished(&self.state, p, branch).await?;
        Ok(Worktree {
            node,
            uncommitted,
            unfinished,
        })
    }

    /// A chat that is using `branch` right now (other than `except`).
    pub(super) async fn active_chat(
        &self,
        p: ProjectId,
        branch: &str,
        except: Option<BlockId>,
    ) -> ApiResult<Option<Block>> {
        for b in db::blocks::list_for_branch(&self.state.db, p, branch).await? {
            if Some(b.id) == except {
                continue;
            }
            let active = match b.status {
                BlockStatus::Running | BlockStatus::QueuedForLease => true,
                // Waiting for a permission answer mid-turn (as opposed to a finished
                // turn waiting for review).
                BlockStatus::NeedsApproval => {
                    db::leases::get_hold(&self.state.db, b.id).await?.is_some()
                }
                _ => false,
            };
            if active {
                return Ok(Some(b));
            }
        }
        // One on another branch that is doing something in this one's folder.
        match db::leases::lock_on(&self.state.db, p, branch).await? {
            Some(l) if Some(l.block_id) != except => Ok(Some(self.block(l.block_id).await?)),
            _ => Ok(None),
        }
    }

    /// Why these branches can't be merged right now.
    pub(super) async fn merge_blocker(
        &self,
        p: ProjectId,
        branches: impl Iterator<Item = &str>,
        except: Option<BlockId>,
    ) -> ApiResult<Option<String>> {
        for branch in branches {
            if let Some(b) = self.active_chat(p, branch, except).await? {
                return Ok(Some(format!(
                    "\"{}\" is still working on {branch}. Wait for it to finish or stop it.",
                    b.title
                )));
            }
            // A task goes round by round, with moments between them when no chat works; its
            // branch is its own until the task is over.
            for b in db::blocks::list_for_branch(&self.state.db, p, branch).await? {
                if Some(b.id) != except
                    && let Some(t) = db::tasks::get(&self.state.db, b.id).await?
                    && !t.state.is_over()
                {
                    return Ok(Some(format!(
                        "The task \"{}\" is still going on {branch}. Wait for it to finish or stop it.",
                        b.title
                    )));
                }
            }
            // Its folder is in the middle of a merge that a Reconcile step finishes: half-resolved
            // files must not be committed as they are, nor moved from under it.
            if let Some(r) = db::merges::into(&self.state.db, p, branch).await?
                && Some(r.block_id) != except
            {
                return Ok(Some(format!(
                    "{branch} is in the middle of bringing in {}. Finish that first.",
                    r.source_name()
                )));
            }
            let key = (p, branch.to_owned());
            if self.deleting.lock().unwrap().contains(&key) {
                return Ok(Some(format!("{branch} is being deleted.")));
            }
            if db::edits::on(&self.state.db, p, branch).await?.is_some() {
                return Ok(Some(format!(
                    "You are editing {branch} by hand. Finish that first."
                )));
            }
            let wt = self.worktree(p, branch).await?;
            // A node that is there knows better than its last snapshot: it is asked to commit.
            if wt.node.as_ref().is_none_or(|n| !n.2)
                && let Some(why) = wt.unfinished(branch)
            {
                return Ok(Some(why));
            }
            if let Some((_, name, false)) = &wt.node
                && !wt.uncommitted.is_empty()
            {
                return Ok(Some(format!(
                    "{branch} has uncommitted changes on {name}, which is offline."
                )));
            }
        }
        Ok(None)
    }

    /// Preview of merging `head` into `base`. Read-only.
    pub async fn compare_branches(
        &self,
        project_id: ProjectId,
        head: &str,
        base: &str,
    ) -> ApiResult<BranchCompare> {
        let p = self.project(project_id).await?;
        let (head_tip, base_tip) = self.tips(&p, head, base).await?;
        let repos = &self.state.repos;
        let mut conflicts = Vec::new();
        let status = if repos.is_ancestor(p.id, &head_tip, &base_tip).await? {
            MergeStatus::UpToDate
        } else if repos.is_ancestor(p.id, &base_tip, &head_tip).await? {
            MergeStatus::FastForward
        } else {
            match repos
                .merge_tree(p.id, &base_tip, &head_tip)
                .await
                .map_err(conflict)?
            {
                Ok(_) => MergeStatus::Clean,
                Err(paths) => {
                    conflicts = paths;
                    MergeStatus::Conflicts
                }
            }
        };
        let mut blocked = self
            .merge_blocker(p.id, [head, base].into_iter(), None)
            .await?;
        let mut uncommitted = Vec::new();
        for branch in [head, base] {
            let wt = self.worktree(p.id, branch).await?;
            blocked = blocked.or_else(|| wt.unfinished(branch));
            if wt.uncommitted.is_empty() {
                continue;
            }
            uncommitted.push(UncommittedWork {
                branch: branch.to_owned(),
                files: wt.uncommitted,
                node_id: wt.node.as_ref().map(|n| n.0),
                node_name: wt.node.as_ref().map(|n| n.1.clone()),
                node_online: wt.node.as_ref().is_some_and(|n| n.2),
            });
        }
        Ok(BranchCompare {
            commits: repos.log_oneline(p.id, &base_tip, &head_tip).await?,
            behind: repos.log_oneline(p.id, &head_tip, &base_tip).await?.len() as i64,
            files: repos.changed_files(p.id, &base_tip, &head_tip).await?,
            blocked,
            head: head.to_owned(),
            base: base.to_owned(),
            status,
            conflicts,
            uncommitted,
        })
    }

    /// Commit + push what is left in `branch`'s worktree.
    pub(super) async fn commit_leftovers(
        &self,
        p: ProjectId,
        branch: &str,
        message: &str,
    ) -> ApiResult<()> {
        let wt = self.worktree(p, branch).await?;
        let Some((node, name, online)) = wt.node else {
            return self.commit_unheld(p, branch, message).await;
        };
        if !online {
            return Ok(()); // `merge_blocker` made sure nothing is uncommitted there
        }
        let res = self
            .dispatch
            .request(
                node,
                HubRequest::CommitBranch {
                    project_id: p,
                    branch: branch.to_owned(),
                    message: message.to_owned(),
                },
            )
            .await;
        match res {
            Ok(DaemonResponse::Committed { .. } | DaemonResponse::Ack) => Ok(()),
            // Worktree was deleted on the node: nothing left to commit.
            Err(e) if e.code == rpc_error_codes::NOT_FOUND => Ok(()),
            Err(e) if e.code == rpc_error_codes::UNFINISHED => Err(refused(e)),
            Ok(_) => Err(ApiErr::Conflict(format!("unexpected answer from {name}"))),
            Err(e) => Err(ApiErr::Conflict(format!(
                "committing the changes on {branch} ({name}) failed: {}",
                e.message
            ))),
        }
    }

    /// `POST /projects/{id}/branches/merge/preview`: what each branch would bring, in the order
    /// they would go.
    pub async fn merge_preview(
        &self,
        project_id: ProjectId,
        req: MergePreviewRequest,
    ) -> ApiResult<Vec<BranchCompare>> {
        let heads = heads_of(&req.heads, &req.base)?;
        let mut all = Vec::new();
        for head in &heads {
            all.push(self.compare_branches(project_id, head, &req.base).await?);
        }
        all.sort_by_key(|c| c.conflicts.len());
        Ok(all)
    }

    /// Fewest conflicts first; otherwise as asked.
    async fn order(&self, p: &Project, base: &str, heads: Vec<String>) -> ApiResult<Vec<String>> {
        let repos = &self.state.repos;
        let base_tip = repos
            .tip(p.id, base)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("branch {base} has no commits yet")))?;
        let mut counted = Vec::new();
        for head in heads {
            let tip = repos
                .tip(p.id, &head)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("branch {head} has no commits yet")))?;
            let n = match repos
                .merge_tree(p.id, &base_tip, &tip)
                .await
                .map_err(conflict)?
            {
                Ok(_) => 0,
                Err(paths) => paths.len().max(1),
            };
            counted.push((n, head));
        }
        counted.sort_by_key(|(n, _)| *n);
        Ok(counted.into_iter().map(|(_, h)| h).collect())
    }

    /// `POST /projects/{id}/branches/merge`.
    pub async fn merge_branches(
        &self,
        project_id: ProjectId,
        req: MergeBranchesRequest,
    ) -> ApiResult<MergeBranchesResponse> {
        let p = self.project(project_id).await?;
        let heads = heads_of(&req.heads, &req.base)?;
        for head in &heads {
            self.tips(&p, head, &req.base).await?;
        }
        for b in heads.iter().chain([&req.base]) {
            self.bring_here(p.id, b).await?;
        }
        let _merging = self.merge_lock.lock().await;
        if let Some(open) = self
            .open_into(&p, &req.base, |r| {
                r.kind == Kind::Merge && heads.contains(&r.source)
            })
            .await?
        {
            return Ok(open);
        }
        let order = self.order(&p, &req.base, heads).await?;
        let message = (order.len() == 1).then_some(req.message).flatten();
        self.bring_in_order(&p, &req.base, order, message, req.reconcile.as_ref())
            .await
    }

    /// One after the other; stops at the first that conflicts. The caller holds `merge_lock`.
    async fn bring_in_order(
        &self,
        p: &Project,
        base: &str,
        order: Vec<String>,
        message: Option<String>,
        with: Option<&ReconcileWith>,
    ) -> ApiResult<MergeBranchesResponse> {
        let mut res = MergeBranchesResponse::default();
        for (i, head) in order.iter().enumerate() {
            let job = Job::merge(p.clone(), head, base, message.as_deref());
            let rest = order[i + 1..].to_vec();
            let one = self.merge_one(&job, with, rest).await?;
            res.merged.extend(one.merged);
            res.commit = one.commit.or(res.commit);
            if one.outcome == MergeOutcome::Conflicts {
                return Ok(MergeBranchesResponse {
                    outcome: MergeOutcome::Conflicts,
                    stopped_at: one.stopped_at,
                    conflicts: one.conflicts,
                    remaining: one.remaining,
                    chat: one.chat,
                    ..res
                });
            }
        }
        if !res.merged.is_empty() {
            res.outcome = MergeOutcome::Merged;
        }
        Ok(res)
    }

    /// `POST /projects/{id}/branches/pull`.
    pub async fn pull_branch(
        &self,
        project_id: ProjectId,
        req: PullBranchRequest,
    ) -> ApiResult<MergeBranchesResponse> {
        let p = self.project(project_id).await?;
        let branch = req.branch.trim();
        validate_branch(branch)?;
        if p.origin_url.is_none() {
            return Err(ApiErr::Conflict(
                "this project has no origin to pull from".into(),
            ));
        }
        let repos = &self.state.repos;
        let head = format!("refs/heads/{branch}");
        let before = repos.rev_parse(p.id, &head).await?;
        branches::refresh(&self.state, &p)
            .await
            .map_err(|e| ApiErr::Conflict(format!("fetching origin failed: {e:#}")))?;
        let origin = format!("refs/remotes/origin/{branch}");
        if repos.rev_parse(p.id, &origin).await?.is_none() {
            return Err(ApiErr::NotFound(format!("origin has no branch {branch}")));
        }
        self.bring_here(p.id, branch).await?;
        {
            let _merging = self.merge_lock.lock().await;
            let pulling = |r: &Reconcile| r.kind != Kind::Merge;
            if let Some(open) = self.open_into(&p, branch, pulling).await? {
                return Ok(open);
            }
        }
        if self.bring_in_by_rebase(&p, branch, req.way).await? {
            let commit = repos.rev_parse(p.id, &head).await?;
            return Ok(MergeBranchesResponse {
                outcome: MergeOutcome::Merged,
                merged: vec![format!("origin/{branch}")],
                commit,
                ..Default::default()
            });
        }
        let id = p.id;
        let job = Job::pull(p, branch);
        let mut res = {
            let _merging = self.merge_lock.lock().await;
            self.merge_one(&job, req.reconcile.as_ref(), vec![]).await?
        };
        if res.outcome == MergeOutcome::UpToDate {
            // Fetching already moves branches that nobody is working on.
            let now = repos.rev_parse(id, &head).await?;
            if now != before {
                res.outcome = MergeOutcome::Merged;
                res.commit = now;
            }
        }
        Ok(res)
    }

    /// What is being brought into `branch` already: the answer if it is what was `asked` for, a
    /// refusal if it is something else.
    async fn open_into(
        &self,
        p: &Project,
        branch: &str,
        asked: impl Fn(&Reconcile) -> bool,
    ) -> ApiResult<Option<MergeBranchesResponse>> {
        let Some(r) = db::merges::into(&self.state.db, p.id, branch).await? else {
            return Ok(None);
        };
        let chat = self.block(r.block_id).await?;
        if !asked(&r) {
            return Err(ApiErr::Conflict(format!(
                "{} is being brought into {branch} and that isn't finished: \"{}\" is on it.",
                r.source_name(),
                chat.title
            )));
        }
        Ok(Some(MergeBranchesResponse {
            outcome: MergeOutcome::Conflicts,
            stopped_at: Some(r.source_name()),
            conflicts: r.paths,
            remaining: r.queue,
            chat: Some(chat),
            ..Default::default()
        }))
    }

    /// Merge, or begin a Reconcile step for it. The caller holds `merge_lock`.
    async fn merge_one(
        &self,
        job: &Job,
        with: Option<&ReconcileWith>,
        queue: Vec<String>,
    ) -> ApiResult<MergeBranchesResponse> {
        let mut res = MergeBranchesResponse::default();
        match self.perform(job, None).await? {
            Merged::Conflicts(paths) => {
                res.outcome = MergeOutcome::Conflicts;
                res.stopped_at = Some(job.source_name());
                if let Some(with) = with {
                    let chat = self.start_reconcile(job, &paths, queue.clone(), with);
                    res.chat = Some(chat.await?);
                }
                res.remaining = queue;
                res.conflicts = paths;
            }
            Merged::UpToDate => {}
            Merged::Commit(sha) => {
                res.outcome = MergeOutcome::Merged;
                res.merged.push(job.source_name());
                res.commit = Some(sha);
            }
        }
        Ok(res)
    }

    /// Commit what is left, merge, and tell everyone. `chat`: one that may be at work (it
    /// finishes this). The caller holds `merge_lock`.
    async fn perform(&self, job: &Job, chat: Option<BlockId>) -> ApiResult<Merged> {
        let (p, branch, db) = (&job.p, job.branch.as_str(), &self.state.db);
        let repos = &self.state.repos;
        if let Some(why) = self.merge_blocker(p.id, job.branches(), chat).await? {
            return Err(ApiErr::Conflict(why));
        }
        let title = async |b: &str| {
            Ok::<_, ApiErr>(
                db::blocks::list_for_branch(db, p.id, b)
                    .await?
                    .last()
                    .map_or_else(|| format!("Changes on {b}"), |b| b.title.clone()),
            )
        };
        if job.kind == Kind::Merge {
            self.commit_leftovers(p.id, &job.source, &title(&job.source).await?)
                .await?;
            self.commit_leftovers(p.id, branch, &format!("Changes on {branch}"))
                .await?;
        } else {
            self.commit_leftovers(p.id, branch, &title(branch).await?)
                .await?;
        }
        // Committing can take a while; a chat may have been started meanwhile.
        if let Some(why) = self.merge_blocker(p.id, job.branches(), chat).await? {
            return Err(ApiErr::Conflict(why));
        }
        let gone = |b: &str| ApiErr::NotFound(format!("{b} doesn't exist any more"));
        let theirs = repos
            .rev_parse(p.id, &job.source_ref())
            .await?
            .ok_or_else(|| gone(&job.source_name()))?;
        let merged = match job.kind {
            Kind::Replay => self.replay_held(job).await?,
            _ => repos
                .merge(p.id, &job.source_ref(), branch, &job.message)
                .await
                .map_err(conflict)?,
        };
        let Merged::Commit(commit) = &merged else {
            return Ok(merged);
        };
        if job.kind == Kind::Merge {
            self.record_merge(job, &theirs, commit, None).await?;
        }
        // Bring the folder along. If that isn't possible now, the node catches up when the next
        // chat starts there. A replay has put it there already.
        if let Some((node, _, true)) = self.worktree(p.id, branch).await?.node
            && job.kind != Kind::Replay
        {
            self.best_effort(
                node,
                HubRequest::FastForward {
                    project_id: p.id,
                    branch: branch.to_owned(),
                    commit: commit.clone(),
                },
            )
            .await;
        }
        self.moved(job, commit);
        Ok(merged)
    }

    fn moved(&self, job: &Job, commit: &str) {
        self.state.emit(ServerEvent::OriginUpdated {
            project_id: job.p.id,
            branch: job.branch.clone(),
            head: commit.to_owned(),
        });
        branches::changed(&self.state, job.p.id);
        self.notice(NoticeLevel::Info, job.done());
    }

    /// Keep the merge for the graph and mark the chats it settles.
    async fn record_merge(
        &self,
        job: &Job,
        head_tip: &str,
        commit: &str,
        by: Option<BlockId>,
    ) -> ApiResult<()> {
        let (p, head, base) = (&job.p, job.source.as_str(), job.branch.as_str());
        let db = &self.state.db;
        let now = now_ms();
        let merge = BranchMerge {
            head: head.to_owned(),
            base: base.to_owned(),
            commit: commit.to_owned(),
            merged_at: now,
            block_id: by,
        };
        db::merges::insert(db, p.id, head_tip, &merge).await?;
        // A branch brought up to date with its parent (or main) is an update, not the parent's end.
        let parent = db::branches::get(db, p.id, base)
            .await?
            .and_then(|r| r.parent_branch)
            .unwrap_or_else(|| p.default_branch.clone());
        if head != p.default_branch && head != parent {
            for b in db::blocks::list_for_branch(db, p.id, head).await? {
                if b.status == BlockStatus::Completed {
                    db::blocks::set_status(db, b.id, BlockStatus::Merged, now).await?;
                    self.emit_block(b.id).await;
                }
            }
        }
        // The "merge quarantined work back" reminder for this very merge is settled too.
        for b in db::blocks::list_for_branch(db, p.id, base).await? {
            if b.status == BlockStatus::Planned && b.parent_branch.as_deref() == Some(head) {
                db::blocks::set_status(db, b.id, BlockStatus::Merged, now).await?;
                self.emit_block(b.id).await;
            }
        }
        Ok(())
    }

    /// A Reconcile step for `job`: in an existing chat on the branch that receives, or a new one.
    /// Its node begins the merge in the folder when the chat starts.
    async fn start_reconcile(
        &self,
        job: &Job,
        paths: &[String],
        queue: Vec<String>,
        with: &ReconcileWith,
    ) -> ApiResult<Block> {
        let (db, p) = (&self.state.db, &job.p);
        let theirs = self
            .state
            .repos
            .rev_parse(p.id, &job.source_ref())
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("{} is gone", job.source_name())))?;
        let prompt = match job.kind {
            Kind::Replay => self.replay_prompt(job, paths).await?,
            _ => resolve_prompt(job, paths, with.approve),
        };
        let mut step = Reconcile {
            block_id: BlockId::new(),
            event_id: None,
            project_id: p.id,
            branch: job.branch.clone(),
            kind: job.kind,
            source: job.source.clone(),
            theirs,
            paths: paths.to_vec(),
            message: job.message.clone(),
            approve: with.approve,
            queue,
            created_at: now_ms(),
        };
        if let Some(id) = with.chat {
            let b = self.block(id).await?;
            if b.project_id != p.id || b.branch != job.branch {
                return Err(ApiErr::BadRequest(format!(
                    "\"{}\" is on {}, not on {}",
                    b.title, b.branch, job.branch
                )));
            }
            step.block_id = id;
            db::merges::save(db, &step).await?;
            let said = self
                .prompt(id, prompt, vec![], Some(StepKind::Reconcile))
                .await;
            let ev = match said {
                Ok(ev) => ev,
                Err(e) => {
                    db::merges::delete(db, id).await?;
                    return Err(e);
                }
            };
            step.event_id = Some(ev.id);
            db::merges::save(db, &step).await?;
            branches::changed(&self.state, p.id);
            self.emit_block(id).await;
            return self.block(id).await;
        }
        let last = db::blocks::list_for_branch(db, p.id, &job.branch)
            .await?
            .pop();
        let title = match job.kind {
            Kind::Replay => format!("Put {} on top of {}", job.branch, job.source_name()),
            _ => format!("Bring {} into {}", job.source_name(), job.branch),
        };
        let block = self
            .create_block(NewBlock {
                project_id: p.id,
                title,
                step: Some(StepKind::Reconcile),
                branch: job.branch.clone(),
                parent_branch: last.as_ref().and_then(|b| b.parent_branch.clone()),
                harness: with
                    .harness
                    .or(last.as_ref().map(|b| b.harness))
                    .unwrap_or(HarnessKind::ClaudeCode),
                permission_mode: last.as_ref().map(|b| b.permission_mode),
                effort: None,
                target_node_id: None,
                prompt: Some(prompt),
                attachments: vec![],
                task: None,
                trial: None,
                reviews: None,
                depends_on: vec![],
                submit: false,
            })
            .await?;
        step.block_id = block.id;
        step.event_id = db::events::latest_of_type(db, block.id, SessionEventType::UserPrompt)
            .await?
            .map(|e| e.id);
        db::merges::save(db, &step).await?;
        branches::changed(&self.state, p.id);
        self.run(block.id).await
    }

    /// The merge that `b`'s Reconcile step finishes, for its node to begin.
    pub(super) async fn merge_to_start(&self, b: &Block) -> ApiResult<Option<StartMerge>> {
        let Some(r) = db::merges::of_chat(&self.state.db, b.id).await? else {
            return Ok(None);
        };
        if r.kind == Kind::Replay {
            return Ok(None); // the agent rebases
        }
        let job = Job::of(self.project(b.project_id).await?, &r);
        Ok(Some(StartMerge {
            commit: r.theirs,
            git_ref: job.source_ref(),
            name: job.source_name(),
            message: r.message,
        }))
    }

    /// Whether the step is done, and if so, finish it. The caller holds `merge_lock`.
    async fn settle(&self, r: &Reconcile, how: Settle) -> ApiResult<Settled> {
        let p = self.project(r.project_id).await?;
        let job = Job::of(p, r);
        let branch = r.branch.as_str();
        if how != Settle::Look {
            self.sync_branch(r.project_id, branch).await?;
        }
        let u = code::unfinished(&self.state, r.project_id, branch).await?;
        if let Some(u) = &u
            && (u.kind != UnfinishedKind::Merge || !u.conflicts.is_empty())
        {
            return Ok(Settled::NotYet(refusal(u, branch)));
        }
        // Resolved, but not committed yet.
        let resolved = u.is_some();
        if !resolved && let Some(why) = self.missing(&job, r).await? {
            return Ok(Settled::NotYet(why));
        }
        match how {
            // Committed already (by the user, say), it is done; resolved only, approval commits it.
            Settle::Look if resolved => {
                return Ok(Settled::NotYet("not finished".into()));
            }
            Settle::TurnEnded if r.approve => return Ok(Settled::Ready),
            _ => {}
        }
        if resolved {
            let one = std::iter::once(branch);
            if let Some(why) = self
                .merge_blocker(r.project_id, one, Some(r.block_id))
                .await?
            {
                return Ok(Settled::NotYet(why));
            }
            self.commit_leftovers(r.project_id, branch, &r.message)
                .await?;
            if let Some(why) = self.missing(&job, r).await? {
                return Ok(Settled::NotYet(why));
            }
        }
        self.finish_reconcile(&job, r).await?;
        Ok(Settled::Done)
    }

    /// Why `r` isn't in its branch yet.
    async fn missing(&self, job: &Job, r: &Reconcile) -> ApiResult<Option<String>> {
        let (p, repos) = (r.project_id, &self.state.repos);
        let tip = repos
            .rev_parse(p, &format!("refs/heads/{}", r.branch))
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("{} doesn't exist any more", r.branch)))?;
        if !repos.is_ancestor(p, &r.theirs, &tip).await? {
            return Ok(Some(format!(
                "{} doesn't contain {} yet: the merge isn't finished or isn't committed.",
                r.branch,
                job.source_name()
            )));
        }
        let marked = repos.conflict_markers(p, &tip, &r.theirs, &r.paths).await?;
        Ok((!marked.is_empty())
            .then(|| format!("There are still conflict markers in {}.", marked.join(", "))))
    }

    /// The step is done: the merge is in the branch.
    async fn finish_reconcile(&self, job: &Job, r: &Reconcile) -> ApiResult<()> {
        let (db, repos, p) = (&self.state.db, &self.state.repos, r.project_id);
        if !db::merges::delete(db, r.block_id).await? {
            return Ok(()); // somebody else was quicker
        }
        let tip = repos
            .rev_parse(p, &format!("refs/heads/{}", r.branch))
            .await?
            .unwrap_or_default();
        match job.kind {
            Kind::Merge => {
                self.record_merge(job, &r.theirs, &tip, Some(r.block_id))
                    .await?
            }
            Kind::Replay => repos.set_seen(p, &r.branch, &r.theirs).await?,
            Kind::Pull => {}
        }
        let done = job.done();
        let note = SessionPayload::ToolCall {
            tool_call_id: format!("turnout-merge-{}", now_ms()),
            title: done.clone(),
            status: "completed".into(),
            raw: serde_json::json!({ "turnout": "merge", "output": format!("{done}.") }),
        };
        self.append_event(r.block_id, note).await?;
        self.moved(job, &tip);
        self.emit_block(r.block_id).await;
        Ok(())
    }

    /// Bring in what waited for this step, in the background (it takes `merge_lock`).
    fn continue_after(&self, r: Reconcile) {
        if r.queue.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let with = ReconcileWith {
                chat: Some(r.block_id),
                harness: None,
                approve: r.approve,
            };
            let res = async {
                let p = me.project(r.project_id).await?;
                let _merging = me.merge_lock.lock().await;
                me.bring_in_order(&p, &r.branch, r.queue.clone(), None, Some(&with))
                    .await
            }
            .await;
            if let Err(e) = res {
                let why = said(e);
                let rest = r.queue.join(", ");
                me.notice(
                    NoticeLevel::Warn,
                    format!("Bringing {rest} into {} stopped: {why}", r.branch),
                );
            }
        });
    }

    /// `BlockAction::Approve` on a chat whose Reconcile step waits: finish it. `None`: the chat
    /// has no such step. Fails (leaving it waiting) if the merge can't be done yet.
    pub(crate) async fn approve_reconcile(&self, b: &Block) -> ApiResult<Option<BlockStatus>> {
        let Some(r) = db::merges::of_chat(&self.state.db, b.id).await? else {
            return Ok(None);
        };
        let settled = {
            let _merging = self.merge_lock.lock().await;
            self.settle(&r, Settle::Approved).await?
        };
        match settled {
            Settled::Done => {
                db::blocks::set_status(&self.state.db, b.id, BlockStatus::Completed, now_ms())
                    .await?;
                self.continue_after(r);
                Ok(Some(BlockStatus::Completed))
            }
            Settled::Ready => unreachable!("approved"),
            Settled::NotYet(why) => Err(ApiErr::Conflict(why)),
        }
    }

    /// The turn of a chat with a Reconcile step ended: settle it in the background.
    pub(crate) fn finish_merge_soon(&self, id: BlockId, delay: Duration) {
        if !self.finishing.lock().unwrap().insert(id) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let res = me.after_turn(id).await;
            me.finishing.lock().unwrap().remove(&id);
            if let Err(e) = res {
                tracing::warn!(block = %id, error = %e, "finishing the merge failed");
            }
            if let Err(e) = me.schedule().await {
                tracing::warn!(error = %e, "scheduling pass failed");
            }
        });
    }

    /// After a Hub restart: chats whose turn ended while it was settling their step.
    pub(crate) async fn resume_merges(&self) -> ApiResult<()> {
        let db = &self.state.db;
        for r in db::merges::list_all(db).await? {
            if self.awaits_finish(r.block_id).await?.is_some() {
                // Nodes need a moment to reconnect.
                self.finish_merge_soon(r.block_id, Duration::from_secs(10));
            }
        }
        Ok(())
    }

    /// Still waiting for [`Self::after_turn`] (not stopped, not continued by the user)?
    async fn awaits_finish(&self, id: BlockId) -> ApiResult<Option<Block>> {
        let db = &self.state.db;
        let b = db::blocks::get(db, id).await?;
        Ok(match b.filter(|b| b.status == BlockStatus::Running) {
            Some(b) if db::leases::get_hold(db, id).await?.is_none() => Some(b),
            _ => None,
        })
    }

    async fn after_turn(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let (Some(b), Some(r)) = (
            self.awaits_finish(id).await?,
            db::merges::of_chat(db, id).await?,
        ) else {
            return Ok(());
        };
        let seen = db::events::recent(db, id, 1)
            .await?
            .last()
            .map_or(0, |e| e.seq);
        let res = {
            let _merging = self.merge_lock.lock().await;
            self.settle(&r, Settle::TurnEnded).await
        };
        if self.awaits_finish(id).await?.is_none() {
            return Ok(()); // stopped meanwhile
        }
        let (title, why) = match res {
            Ok(Settled::Done) => {
                db::blocks::set_status(db, id, BlockStatus::Completed, now_ms()).await?;
                self.emit_block(id).await;
                self.continue_after(r);
                return Ok(());
            }
            Ok(Settled::Ready) => (
                "Ready to commit the merge",
                "Resolved. Approve to commit the merge, or reply to change it.".to_owned(),
            ),
            Ok(Settled::NotYet(why)) => ("The merge needs you", why),
            Err(e) => ("The merge needs you", said(e)),
        };
        let ready = title.starts_with("Ready");
        let note = SessionPayload::ToolCall {
            tool_call_id: format!("turnout-merge-{}", now_ms()),
            title: title.into(),
            status: if ready { "completed" } else { "failed" }.into(),
            raw: serde_json::json!({ "turnout": "merge", "output": why }),
        };
        self.append_event(id, note).await?;
        db::blocks::set_status(db, id, BlockStatus::NeedsApproval, now_ms()).await?;
        self.emit_block(id).await;
        if !ready {
            self.notice(
                NoticeLevel::Warn,
                format!("\"{}\" needs you: {why}", b.title),
            );
        }
        // The user wrote something while this was going on.
        let wrote = db::events::recent(db, id, 20)
            .await?
            .iter()
            .any(|e| e.seq > seen && matches!(e.payload, SessionPayload::UserPrompt { .. }));
        if wrote {
            self.submit(id).await?;
        }
        Ok(())
    }

    /// Steps that were finished elsewhere: by hand on the Code page, or by an agent in another
    /// chat. Not those whose chat waits for the user's approval.
    pub(super) async fn notice_finished_steps(&self) -> ApiResult<()> {
        let db = &self.state.db;
        for r in db::merges::list_all(db).await? {
            if self.finishing.lock().unwrap().contains(&r.block_id)
                || db::leases::get_hold(db, r.block_id).await?.is_some()
            {
                continue;
            }
            let Some(b) = db::blocks::get(db, r.block_id).await? else {
                continue;
            };
            // Waiting for the user's approval: that is how it ends.
            let asked = r.approve && b.status == BlockStatus::NeedsApproval;
            if asked || matches!(b.status, BlockStatus::Running | BlockStatus::QueuedForLease) {
                continue;
            }
            let done = {
                let _merging = self.merge_lock.lock().await;
                matches!(self.settle(&r, Settle::Look).await, Ok(Settled::Done))
            };
            if !done {
                continue;
            }
            if b.status == BlockStatus::NeedsApproval {
                let _g = self.lock.lock().await;
                db::blocks::set_status(db, b.id, BlockStatus::Completed, now_ms()).await?;
                self.emit_block(b.id).await;
            }
            self.continue_after(r);
        }
        Ok(())
    }

    /// Going back past the message that started a step ends the step.
    pub(super) async fn forget_removed_step(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let Some(r) = db::merges::of_chat(db, id).await? else {
            return Ok(());
        };
        if let Some(ev) = r.event_id
            && db::events::get(db, id, ev).await?.is_none()
        {
            // An edited message that is still a Reconcile step goes on with it.
            match db::events::latest_of_type(db, id, SessionEventType::UserPrompt).await? {
                Some(e)
                    if matches!(
                        e.payload,
                        SessionPayload::UserPrompt {
                            step: Some(StepKind::Reconcile),
                            ..
                        }
                    ) =>
                {
                    let r = Reconcile {
                        event_id: Some(e.id),
                        ..r
                    };
                    db::merges::save(db, &r).await?;
                }
                _ => {
                    db::merges::delete(db, id).await?;
                }
            }
            branches::changed(&self.state, r.project_id);
        }
        Ok(())
    }
}

/// An error, as people read it.
fn said(e: ApiErr) -> String {
    match e {
        ApiErr::Internal(e) => {
            tracing::error!(error = ?e, "finishing a merge failed");
            "something went wrong on the Hub; see its log.".to_owned()
        }
        // Without the "conflict: ".
        ApiErr::Conflict(m) | ApiErr::BadRequest(m) => m,
        e => e.to_string(),
    }
}

/// The branches to bring into `base`, each once.
fn heads_of(heads: &[String], base: &str) -> ApiResult<Vec<String>> {
    validate_branch(base)?;
    let mut out: Vec<String> = Vec::new();
    for h in heads.iter().map(|h| h.trim()) {
        validate_branch(h)?;
        if h == base {
            return Err(ApiErr::BadRequest(
                "a branch can't be merged into itself".into(),
            ));
        }
        if !out.iter().any(|o| o == h) {
            out.push(h.to_owned());
        }
    }
    if out.is_empty() {
        return Err(ApiErr::BadRequest("choose a branch to bring in".into()));
    }
    Ok(out)
}

impl Scheduler {
    /// "Take theirs, put my commits on top": like a pull, with a replay instead of a merge. The
    /// agent that resolves conflicts rebases; the step is done once the branch contains origin.
    pub(super) async fn replay_on_origin(
        &self,
        p: Project,
        branch: &str,
        harness: Option<HarnessKind>,
    ) -> ApiResult<MergeBranchesResponse> {
        self.bring_here(p.id, branch).await?;
        let _merging = self.merge_lock.lock().await;
        let replaying = |r: &Reconcile| r.kind == Kind::Replay;
        if let Some(open) = self.open_into(&p, branch, replaying).await? {
            return Ok(open);
        }
        let job = Job::replay(p, branch);
        let with = ReconcileWith {
            harness,
            ..Default::default()
        };
        self.merge_one(&job, Some(&with), vec![]).await
    }

    /// Put the commits of `job.branch` that were never on origin on top of `origin/<branch>`. The
    /// caller holds `merge_lock`, and nobody works on the branch.
    async fn replay_held(&self, job: &Job) -> ApiResult<Merged> {
        let (p, branch, repos) = (job.p.id, job.branch.as_str(), &self.state.repos);
        let gone = |b: String| ApiErr::NotFound(format!("{b} doesn't exist any more"));
        let tip = repos
            .rev_parse(p, &format!("refs/heads/{branch}"))
            .await?
            .ok_or_else(|| gone(branch.to_owned()))?;
        let origin = repos
            .rev_parse(p, &job.source_ref())
            .await?
            .ok_or_else(|| gone(job.source_name()))?;
        if repos.is_ancestor(p, &origin, &tip).await? {
            repos.set_seen(p, branch, &origin).await?;
            return Ok(Merged::UpToDate);
        }
        // Commits since what both had; those whose changes origin has already are left out.
        let upstream = match repos.seen(p, branch).await? {
            Some(seen) => seen,
            None => repos
                .merge_base(p, &tip, &origin)
                .await?
                .unwrap_or(origin.clone()),
        };
        let new = match repos.replay(p, &upstream, &tip, &origin).await? {
            Replayed::Done(new) => new,
            Replayed::Conflicts(paths) => return Ok(Merged::Conflicts(paths)),
            Replayed::NotLinear => return Ok(Merged::Conflicts(Vec::new())),
        };
        let to = history::BranchState {
            commit: new.clone(),
            manifest: None,
        };
        self.put_branch_held(p, branch, &to, UndoReason::Replayed, None)
            .await?;
        repos.set_seen(p, branch, &origin).await?;
        Ok(Merged::Commit(new))
    }

    /// What an agent is asked when the replay conflicts.
    async fn replay_prompt(&self, job: &Job, paths: &[String]) -> ApiResult<String> {
        let (p, branch, repos) = (job.p.id, job.branch.as_str(), &self.state.repos);
        let origin = repos.rev_parse(p, &job.source_ref()).await?;
        let seen = repos.seen(p, branch).await?;
        let (Some(origin), Some(seen)) = (origin, seen) else {
            return Err(ApiErr::Conflict(format!(
                "Turnout doesn't know what origin had on {branch} before."
            )));
        };
        let list: String = paths.iter().map(|f| format!("- {f}\n")).collect();
        Ok(format!(
            "The history of `{}` was rewritten (force-pushed): it no longer has `{seen}`, which \
             `{branch}` was built on. Put the commits of `{branch}` that were never on origin on top \
             of its new history:\n\n```\ngit fetch turnout {source}\ngit rebase --onto {origin} \
             {seen}\n```\n\nThese files conflict:\n{list}\n\
             Resolve every conflict so that the intent of both sides is kept, run the project's \
             checks, and finish the rebase. Don't push. End with a short summary of how you \
             resolved each file.",
            job.source_name(),
            source = job.source_ref(),
        ))
    }
}

fn resolve_prompt(job: &Job, paths: &[String], approve: bool) -> String {
    let list: String = paths.iter().map(|f| format!("- {f}\n")).collect();
    let (theirs, branch) = (job.source_name(), &job.branch);
    let finish = match approve {
        true => "and `git add` the files, but don't commit: the user looks at it first",
        false => "and commit the merge",
    };
    format!(
        "Bring `{theirs}` into `{branch}`. These files conflict:\n{list}\n\
         The merge is already started in your folder. Finish it: resolve every conflict so that \
         the intent of both sides is kept, run the project's checks, {finish}. Don't push. End \
         with a short summary of how you resolved each file."
    )
}

/// "Keep up to date with `base`".
impl Scheduler {
    /// `PUT /projects/{id}/branches/follow`.
    pub async fn follow_base(
        &self,
        project_id: ProjectId,
        branch: &str,
        base: Option<&str>,
    ) -> ApiResult<()> {
        let p = self.project(project_id).await?;
        validate_branch(branch)?;
        let db = &self.state.db;
        match base {
            None => db::merges::delete_follow(db, p.id, branch).await?,
            Some(base) => {
                // A branch only origin has so far gets the Hub's copy now, or there is nothing to keep up.
                for b in [branch, base] {
                    self.bring_here(p.id, b).await?;
                }
                self.tips(&p, branch, base).await?;
                let f = Follow {
                    project_id: p.id,
                    branch: branch.to_owned(),
                    base: base.to_owned(),
                    tried: None,
                    conflicts: vec![],
                };
                db::merges::save_follow(db, &f).await?;
                self.last_follow.lock().unwrap().take();
            }
        }
        branches::changed(&self.state, p.id);
        Ok(())
    }

    /// Bring each followed base into its branch where that moved and nobody is there. Errors of
    /// one branch don't stop the others.
    pub async fn follow_bases(&self) -> ApiResult<()> {
        for f in db::merges::all_follows(&self.state.db).await? {
            if let Err(e) = self.follow_one(f.clone()).await {
                tracing::debug!(branch = %f.branch, base = %f.base, error = %e, "keeping up to date");
            }
        }
        Ok(())
    }

    async fn follow_one(&self, mut f: Follow) -> ApiResult<()> {
        let (db, repos) = (&self.state.db, &self.state.repos);
        let p = self.project(f.project_id).await?;
        let (Some(tip), Some(base_tip)) = (
            repos
                .rev_parse(p.id, &format!("refs/heads/{}", f.branch))
                .await?,
            repos
                .rev_parse(p.id, &format!("refs/heads/{}", f.base))
                .await?,
        ) else {
            return Ok(());
        };
        if repos.is_ancestor(p.id, &base_tip, &tip).await? {
            if f.tried.is_some() {
                f.tried = None;
                f.conflicts.clear();
                db::merges::save_follow(db, &f).await?;
                branches::changed(&self.state, p.id);
            }
            return Ok(());
        }
        if f.tried.as_deref() == Some(base_tip.as_str()) || !self.idle(&p, &f.branch).await? {
            return Ok(());
        }
        let _merging = self.merge_lock.lock().await;
        // Rebase where "Bring in" would.
        if let Some(found) = repos.incoming(p.id, &tip, &base_tip).await?
            && found.can_rebase
            && collab::way(&found, collab::bring_in(db, p.id).await?) == Some(BringIn::Rebase)
        {
            let rebased = self.rebase_branch(&p, &f.branch, &base_tip, &base_tip);
            if let Replayed::Done(_) = rebased.await? {
                self.notice(
                    NoticeLevel::Info,
                    format!("Put {} on top of {}", f.branch, f.base),
                );
                return Ok(());
            }
        }
        let job = Job::merge(p, &f.base, &f.branch, None);
        if let Merged::Conflicts(paths) = self.perform(&job, None).await? {
            self.notice(
                NoticeLevel::Warn,
                format!(
                    "{} can't keep up with {} by itself: both changed {}.",
                    f.branch,
                    f.base,
                    paths.join(", ")
                ),
            );
            f.tried = Some(base_tip);
            f.conflicts = paths;
            db::merges::save_follow(db, &f).await?;
            branches::changed(&self.state, job.p.id);
        }
        Ok(())
    }

    /// Nobody works on `branch`, nothing is uncommitted or half-done there, and nothing is being
    /// brought in already.
    async fn idle(&self, p: &Project, branch: &str) -> ApiResult<bool> {
        let db = &self.state.db;
        if db::merges::into(db, p.id, branch).await?.is_some()
            || !db::leases::users_of_branch(db, p.id, branch)
                .await?
                .is_empty()
            || self
                .merge_blocker(p.id, std::iter::once(branch), None)
                .await?
                .is_some()
        {
            return Ok(false);
        }
        Ok(match db::leases::latest_snapshot(db, p.id, branch).await? {
            Some((_, m)) => m.files.is_empty() && m.deleted.is_empty() && m.unfinished.is_none(),
            None => true,
        })
    }
}
