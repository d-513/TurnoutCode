//! Merging branches on the Hub's bare mirror (no checkout needed): `head` into `base`
//! ([`Scheduler::merge_branches`]), or `origin/<b>` into `<b>` ([`Scheduler::pull_branch`]).
//!
//! 1. Refuse while a chat works on a branch involved.
//! 2. Ask the node holding each branch to commit and push leftover changes
//!    (`HubRequest::CommitBranch`), so "merge" means *everything the chat did*.
//! 3. Merge in the mirror ([`crate::git::RepoStore::merge`]): fast-forward or merge commit.
//!    Conflicts change nothing; optionally a `merge` chat on `head` (pull: on the branch)
//!    resolves them. There is at most one per merge.
//! 4. Bring the worktree of the branch that moved forward; mark `head`'s finished chats as
//!    merged (not for a pull).
//!
//! The conflict chat finds its folder in the middle of the merge ([`Scheduler::merge_to_start`]):
//! both parents are recorded and the conflicts are in the files, so whichever agent continues on
//! whichever node, "finish it" says it all.
//!
//! It ends in one of two ways. Approving it
//! ([`Scheduler::finish_merge_request`]) runs the same merge again. With `auto_finish` the
//! Hub does that by itself when the agent's turn ends, if the agent really merged the other
//! side and left no conflict markers. If the other side moved meanwhile and conflicts again,
//! the agent is asked again, [`MAX_RETRIES`] times at most. Anything else: `needs_approval`,
//! with the reason in the chat. Until that is decided the chat stays `running` without a hold.

use super::{NewBlock, Scheduler, ops::validate_branch};
use crate::{
    branches, code, db,
    db::merges::MergeRequest,
    error::{ApiErr, ApiResult},
    git::Merged,
};
use std::time::Duration;
use turnout_protocol::{
    api::{
        BranchCompare, BranchMerge, MergeBranchesRequest, MergeBranchesResponse, MergeOutcome,
        MergeStatus, PullBranchRequest, UncommittedWork, UnfinishedKind, UnfinishedOp,
    },
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{Block, BlockKind, BlockStatus, HarnessKind, NodeStatus, Project, SessionPayload},
    now_ms,
    rpc::{DaemonResponse, HubRequest, RpcError, StartMerge, rpc_error_codes},
};

/// How often an agent is asked again because the other side moved while it worked.
const MAX_RETRIES: i64 = 2;

/// One merge to do.
struct Job {
    p: Project,
    /// Branch a conflict chat works on.
    head: String,
    /// Branch that moves.
    base: String,
    /// `origin/<base>` into `base`; `head` is `base` too.
    pull: bool,
    message: String,
}

impl Job {
    fn new(p: Project, head: &str, base: &str, pull: bool, message: Option<&str>) -> Self {
        let mut job = Self {
            p,
            head: head.to_owned(),
            base: base.to_owned(),
            pull,
            message: String::new(),
        };
        job.message = message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(
                || format!("Merge {} into {base}", job.source()),
                str::to_owned,
            );
        job
    }

    /// What goes into `base`.
    fn source(&self) -> String {
        match self.pull {
            true => format!("origin/{}", self.base),
            false => self.head.clone(),
        }
    }

    fn source_ref(&self) -> String {
        match self.pull {
            true => format!("refs/remotes/origin/{}", self.base),
            false => format!("refs/heads/{}", self.head),
        }
    }

    /// What the agent merges into the branch it works on.
    fn theirs(&self) -> String {
        match self.pull {
            true => self.source(),
            false => self.base.clone(),
        }
    }

    fn theirs_ref(&self) -> String {
        match self.pull {
            true => self.source_ref(),
            false => format!("refs/heads/{}", self.base),
        }
    }

    fn branches(&self) -> impl Iterator<Item = &str> {
        let base = (!self.pull).then_some(self.base.as_str());
        std::iter::once(self.head.as_str()).chain(base)
    }
}

/// How an automatic finish went.
enum Finish {
    Done,
    /// The other side moved and conflicts again: ask the agent once more.
    Again(String),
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

    /// `POST /projects/{id}/branches/merge`.
    pub async fn merge_branches(
        &self,
        project_id: ProjectId,
        req: MergeBranchesRequest,
    ) -> ApiResult<MergeBranchesResponse> {
        let p = self.project(project_id).await?;
        self.tips(&p, &req.head, &req.base).await?;
        for b in [&req.head, &req.base] {
            self.bring_here(p.id, b).await?;
        }
        let job = Job::new(p, &req.head, &req.base, false, req.message.as_deref());
        self.merge_or_resolve(&job, req.resolve_with_agent, req.harness, req.auto_finish)
            .await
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
        if self.bring_in_by_rebase(&p, branch, req.way).await? {
            let commit = repos.rev_parse(p.id, &head).await?;
            return Ok(MergeBranchesResponse {
                outcome: MergeOutcome::Merged,
                commit,
                conflicts: vec![],
                chat: None,
            });
        }
        let id = p.id;
        let job = Job::new(p, branch, branch, true, None);
        let mut res = self
            .merge_or_resolve(&job, req.resolve_with_agent, req.harness, req.auto_finish)
            .await?;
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

    /// Merge, or start a chat that resolves the conflicts (or return the one that does).
    async fn merge_or_resolve(
        &self,
        job: &Job,
        resolve: bool,
        harness: Option<HarnessKind>,
        auto_finish: bool,
    ) -> ApiResult<MergeBranchesResponse> {
        let db = &self.state.db;
        let _merging = self.merge_lock.lock().await;
        let open = db::merges::open_request(db, job.p.id, &job.head, &job.base, job.pull).await?;
        let open = match open {
            Some(r) => db::blocks::get(db, r.block_id).await?.map(|b| (r, b)),
            None => None,
        };
        // The open chat, with the wish to finish by itself applied.
        let reuse = async |r: &MergeRequest, b: &Block| -> ApiResult<Block> {
            if auto_finish && !r.auto_finish {
                let r = MergeRequest {
                    auto_finish,
                    ..r.clone()
                };
                db::merges::save_request(db, &r).await?;
            }
            Ok(b.clone())
        };
        if resolve
            && let Some((r, b)) = &open
            && (b.status != BlockStatus::NeedsApproval
                || db::leases::get_hold(db, b.id).await?.is_some())
        {
            return Ok(MergeBranchesResponse {
                outcome: MergeOutcome::Conflicts,
                commit: None,
                conflicts: r.paths.clone(),
                chat: Some(reuse(r, b).await?),
            });
        }
        let mut res = MergeBranchesResponse {
            outcome: MergeOutcome::UpToDate,
            commit: None,
            conflicts: vec![],
            chat: None,
        };
        match self.perform(job, None, None).await? {
            Merged::Conflicts(paths) => {
                res.outcome = MergeOutcome::Conflicts;
                if resolve {
                    res.chat = Some(match &open {
                        Some((r, b)) => reuse(r, b).await?,
                        None => {
                            self.conflict_chat(job, harness, auto_finish, &paths)
                                .await?
                        }
                    });
                }
                res.conflicts = paths;
                return Ok(res);
            }
            Merged::UpToDate => {}
            Merged::Commit(sha) => {
                res.outcome = MergeOutcome::Merged;
                res.commit = Some(sha);
            }
        }
        // It went through without the chat that was waiting for approval.
        if let Some((_, b)) = &open {
            self.close_merge_chat(b.id, job.pull).await?;
        }
        Ok(res)
    }

    /// A pulled branch lives on, and so does its chat.
    async fn close_merge_chat(&self, id: BlockId, pull: bool) -> ApiResult<()> {
        let status = if pull {
            BlockStatus::Completed
        } else {
            BlockStatus::Merged
        };
        db::blocks::set_status(&self.state.db, id, status, now_ms()).await?;
        self.emit_block(id).await;
        Ok(())
    }

    /// Commit what is left, check the agent's work (`check`), merge, and tell everyone.
    /// `chat`: the chat this merge is finished for. The caller holds `merge_lock`.
    async fn perform(
        &self,
        job: &Job,
        chat: Option<BlockId>,
        check: Option<&MergeRequest>,
    ) -> ApiResult<Merged> {
        let (p, head, base) = (&job.p, job.head.as_str(), job.base.as_str());
        let (db, repos) = (&self.state.db, &self.state.repos);
        if let Some(why) = self.merge_blocker(p.id, job.branches(), chat).await? {
            return Err(ApiErr::Conflict(why));
        }
        let title = db::blocks::list_for_branch(db, p.id, head)
            .await?
            .last()
            .map_or_else(|| format!("Changes on {head}"), |b| b.title.clone());
        self.commit_leftovers(p.id, head, &title).await?;
        if !job.pull {
            self.commit_leftovers(p.id, base, &format!("Changes on {base}"))
                .await?;
        }
        // Committing can take a while; a chat may have been started meanwhile.
        if let Some(why) = self.merge_blocker(p.id, job.branches(), chat).await? {
            return Err(ApiErr::Conflict(why));
        }
        let gone = |b: &str| ApiErr::NotFound(format!("{b} doesn't exist any more"));
        let head_tip = repos
            .rev_parse(p.id, &format!("refs/heads/{head}"))
            .await?
            .ok_or_else(|| gone(head))?;
        if let Some(r) = check {
            let now = repos
                .rev_parse(p.id, &job.theirs_ref())
                .await?
                .ok_or_else(|| gone(&job.theirs()))?;
            // It may have moved since; what counts is what the agent was asked to merge.
            let asked = r.theirs.as_deref().unwrap_or(&now);
            let mut included = repos.is_ancestor(p.id, asked, &head_tip).await?;
            if !included {
                included = repos.is_ancestor(p.id, &now, &head_tip).await?;
            }
            if !included {
                return Err(ApiErr::Conflict(format!(
                    "{head} doesn't contain the latest {} yet: the agent didn't finish or \
                     didn't commit the merge.",
                    job.theirs()
                )));
            }
            let marked = repos
                .conflict_markers(p.id, &head_tip, asked, &r.paths)
                .await?;
            if !marked.is_empty() {
                return Err(ApiErr::Conflict(format!(
                    "there are still conflict markers in {}.",
                    marked.join(", ")
                )));
            }
        }
        let merged = repos
            .merge(p.id, &job.source_ref(), base, &job.message)
            .await
            .map_err(conflict)?;
        let Merged::Commit(commit) = &merged else {
            return Ok(merged);
        };
        if !job.pull {
            self.record_merge(job, &head_tip, commit).await?;
        }
        // Bring `base`'s worktree along. If that isn't possible now, the node catches up
        // when the next chat starts there.
        if let Some((node, _, true)) = self.worktree(p.id, base).await?.node {
            self.best_effort(
                node,
                HubRequest::FastForward {
                    project_id: p.id,
                    branch: base.to_owned(),
                    commit: commit.clone(),
                },
            )
            .await;
        }
        self.state.emit(ServerEvent::OriginUpdated {
            project_id: p.id,
            branch: base.to_owned(),
            head: commit.clone(),
        });
        branches::changed(&self.state, p.id);
        self.notice(
            NoticeLevel::Info,
            format!("Merged {} into {base}", job.source()),
        );
        Ok(merged)
    }

    /// Keep the merge for the graph and mark the chats it settles.
    async fn record_merge(&self, job: &Job, head_tip: &str, commit: &str) -> ApiResult<()> {
        let (p, head, base) = (&job.p, job.head.as_str(), job.base.as_str());
        let db = &self.state.db;
        let now = now_ms();
        let merge = BranchMerge {
            head: head.to_owned(),
            base: base.to_owned(),
            commit: commit.to_owned(),
            merged_at: now,
        };
        db::merges::insert(db, p.id, head_tip, &merge).await?;
        // `main` merged *into* a branch is an update, not the end of main.
        if head != p.default_branch {
            for b in db::blocks::list_for_branch(db, p.id, head).await? {
                if b.status == BlockStatus::Completed {
                    db::blocks::set_status(db, b.id, BlockStatus::Merged, now).await?;
                    self.emit_block(b.id).await;
                }
            }
        }
        // The "merge quarantined work back" reminder for this very merge is settled too.
        for b in db::blocks::list_for_branch(db, p.id, base).await? {
            if b.kind == BlockKind::Merge
                && b.status == BlockStatus::Planned
                && b.parent_branch.as_deref() == Some(head)
            {
                db::blocks::set_status(db, b.id, BlockStatus::Merged, now).await?;
                self.emit_block(b.id).await;
            }
        }
        Ok(())
    }

    async fn conflict_chat(
        &self,
        job: &Job,
        harness: Option<HarnessKind>,
        auto_finish: bool,
        paths: &[String],
    ) -> ApiResult<Block> {
        let (db, p) = (&self.state.db, &job.p);
        let theirs = self.state.repos.rev_parse(p.id, &job.theirs_ref()).await?;
        let last = db::blocks::list_for_branch(db, p.id, &job.head)
            .await?
            .pop();
        let what = format!("`{}` can't be merged into `{}`", job.source(), job.base);
        let block = self
            .create_block(NewBlock {
                project_id: p.id,
                title: format!("Resolve conflicts with {}", job.theirs()),
                kind: BlockKind::Merge,
                branch: job.head.clone(),
                parent_branch: last.as_ref().and_then(|b| b.parent_branch.clone()),
                harness: harness
                    .or(last.as_ref().map(|b| b.harness))
                    .unwrap_or(HarnessKind::ClaudeCode),
                permission_mode: last.as_ref().map(|b| b.permission_mode),
                effort: None,
                target_node_id: None,
                plan_mode: false,
                prompt: Some(resolve_prompt(job, &what, paths)),
                attachments: vec![],
                depends_on: vec![],
                submit: false,
            })
            .await?;
        let request = MergeRequest {
            block_id: block.id,
            head: job.head.clone(),
            base: job.base.clone(),
            message: Some(job.message.clone()),
            pull: job.pull,
            auto_finish,
            theirs,
            paths: paths.to_vec(),
            retries: 0,
        };
        db::merges::save_request(db, &request).await?;
        self.run(block.id).await
    }

    /// The merge whose conflicts `b` is there to resolve, for its node to begin.
    pub(super) async fn merge_to_start(&self, b: &Block) -> ApiResult<Option<StartMerge>> {
        if b.kind != BlockKind::Merge {
            return Ok(None);
        }
        let Some(r) = db::merges::request_for(&self.state.db, b.id).await? else {
            return Ok(None);
        };
        let job = self.job_of(b.project_id, &r).await?;
        Ok(r.theirs.map(|commit| StartMerge {
            commit,
            git_ref: job.theirs_ref(),
            name: job.theirs(),
            message: format!("Merge {} into {}", job.theirs(), job.head),
        }))
    }

    async fn job_of(&self, project_id: ProjectId, r: &MergeRequest) -> ApiResult<Job> {
        let p = self.project(project_id).await?;
        Ok(Job::new(p, &r.head, &r.base, r.pull, r.message.as_deref()))
    }

    /// Approving a conflict-resolving chat performs the merge it was created for. Returns
    /// the chat's status afterwards, `None` if the block wasn't such a chat. Fails (leaving
    /// it waiting) if the merge can't be done yet, e.g. because conflicts remain.
    pub(crate) async fn finish_merge_request(&self, b: &Block) -> ApiResult<Option<BlockStatus>> {
        let Some(r) = db::merges::request_for(&self.state.db, b.id).await? else {
            return Ok(None);
        };
        let job = self.job_of(b.project_id, &r).await?;
        let _merging = self.merge_lock.lock().await;
        if let Merged::Conflicts(paths) = self.perform(&job, Some(b.id), None).await? {
            return Err(ApiErr::Conflict(format!(
                "{} still conflicts with {} in {}. Ask the agent to resolve it first.",
                job.head,
                job.theirs(),
                paths.join(", ")
            )));
        }
        Ok(Some(if r.pull {
            BlockStatus::Completed
        } else {
            BlockStatus::Merged
        }))
    }

    /// Finish the merge of an `auto_finish` chat whose turn ended, in the background.
    pub(crate) fn finish_merge_soon(&self, id: BlockId, delay: Duration) {
        if !self.finishing.lock().unwrap().insert(id) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let res = me.auto_finish(id).await;
            me.finishing.lock().unwrap().remove(&id);
            match res {
                Ok(true) => {
                    if let Err(e) = me.submit(id).await {
                        tracing::warn!(block = %id, error = %e, "continuing the merge chat failed");
                    }
                }
                Ok(false) => {}
                Err(e) => tracing::warn!(block = %id, error = %e, "finishing the merge failed"),
            }
            if let Err(e) = me.schedule().await {
                tracing::warn!(error = %e, "scheduling pass failed");
            }
        });
    }

    /// After a Hub restart: chats that were waiting for their merge to be finished.
    pub(crate) async fn resume_merges(&self) -> ApiResult<()> {
        let db = &self.state.db;
        for b in db::blocks::list_by_status(db, BlockStatus::Running).await? {
            if b.kind == BlockKind::Merge
                && db::leases::get_hold(db, b.id).await?.is_none()
                && db::merges::request_for(db, b.id).await?.is_some()
            {
                // Nodes need a moment to reconnect.
                self.finish_merge_soon(b.id, Duration::from_secs(10));
            }
        }
        Ok(())
    }

    /// Still waiting for [`Self::auto_finish`] (not stopped, not continued by the user)?
    async fn awaits_finish(&self, id: BlockId) -> ApiResult<Option<Block>> {
        let db = &self.state.db;
        let b = db::blocks::get(db, id).await?;
        Ok(match b.filter(|b| b.status == BlockStatus::Running) {
            Some(b) if db::leases::get_hold(db, id).await?.is_none() => Some(b),
            _ => None,
        })
    }

    /// Returns whether the chat has to be submitted again.
    async fn auto_finish(&self, id: BlockId) -> ApiResult<bool> {
        let db = &self.state.db;
        let (Some(b), Some(r)) = (
            self.awaits_finish(id).await?,
            db::merges::request_for(db, id).await?,
        ) else {
            return Ok(false);
        };
        let seen = db::events::recent(db, id, 1)
            .await?
            .last()
            .map_or(0, |e| e.seq);
        let res = {
            let _merging = self.merge_lock.lock().await;
            self.try_finish(&b, r.clone()).await
        };
        if self.awaits_finish(id).await?.is_none() {
            return Ok(false); // stopped meanwhile
        }
        let why = match res {
            Ok(Finish::Done) => {
                self.close_merge_chat(id, r.pull).await?;
                return Ok(false);
            }
            Ok(Finish::Again(prompt)) => {
                let _g = self.lock.lock().await;
                let said = SessionPayload::UserPrompt {
                    text: prompt,
                    attachments: vec![],
                };
                self.append_event(id, said).await?;
                db::blocks::set_status(db, id, BlockStatus::NeedsApproval, now_ms()).await?;
                return Ok(true);
            }
            Err(ApiErr::Internal(e)) => {
                tracing::error!(block = %id, error = ?e, "finishing the merge failed");
                "something went wrong on the Hub; see its log.".to_owned()
            }
            // People read this: without the "conflict: ".
            Err(ApiErr::Conflict(m) | ApiErr::BadRequest(m)) => m,
            Err(e) => e.to_string(),
        };
        let note = SessionPayload::ToolCall {
            tool_call_id: format!("turnout-merge-{}", now_ms()),
            title: "The merge needs you".into(),
            status: "failed".into(),
            raw: serde_json::json!({ "turnout": "merge", "output": why }),
        };
        self.append_event(id, note).await?;
        db::blocks::set_status(db, id, BlockStatus::NeedsApproval, now_ms()).await?;
        self.emit_block(id).await;
        self.notice(
            NoticeLevel::Warn,
            format!("\"{}\" needs you: {why}", b.title),
        );
        // The user wrote something while this was going on.
        Ok(db::events::recent(db, id, 20)
            .await?
            .iter()
            .any(|e| e.seq > seen && matches!(e.payload, SessionPayload::UserPrompt { .. })))
    }

    async fn try_finish(&self, b: &Block, mut r: MergeRequest) -> ApiResult<Finish> {
        let job = self.job_of(b.project_id, &r).await?;
        let Merged::Conflicts(paths) = self.perform(&job, Some(b.id), Some(&r)).await? else {
            return Ok(Finish::Done);
        };
        let list = paths.join(", ");
        if r.retries >= MAX_RETRIES {
            return Err(ApiErr::Conflict(format!(
                "{} keeps changing and conflicts again in {list}. Reply to have the agent \
                 resolve it once more.",
                job.theirs()
            )));
        }
        r.retries += 1;
        r.theirs = self
            .state
            .repos
            .rev_parse(b.project_id, &job.theirs_ref())
            .await?;
        r.paths = paths;
        db::merges::save_request(&self.state.db, &r).await?;
        let what = format!("`{}` got new commits while you worked", job.theirs());
        Ok(Finish::Again(resolve_prompt(&job, &what, &r.paths)))
    }
}

fn resolve_prompt(job: &Job, what: &str, paths: &[String]) -> String {
    let list: String = paths.iter().map(|f| format!("- {f}\n")).collect();
    let also = match job.pull {
        true => String::new(),
        false => format!(" and don't touch `{}`", job.base),
    };
    format!(
        "{what}. These files conflict:\n{list}\n\
         The merge of `{}` into `{}` is already started in your folder. Finish it: resolve every \
         conflict so that the intent of both sides is kept, run the project's checks, and commit \
         the merge. Don't push{also}. End with a short summary of how you resolved each file.",
        job.theirs(),
        job.head
    )
}
