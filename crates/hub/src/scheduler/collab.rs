//! Working with others (`docs/Git.md`, "Working with others", "Small repairs"):
//!
//! * [`Scheduler::before_start`]: a chat starts on a branch that origin has. Fetch (at most every
//!   [`FRESH`]) and fast-forward the branch if it is clean, so the node's `catch_up` brings the
//!   folder along.
//! * [`Scheduler::rebase_branch`]: put a branch's own commits on top of something else, in the
//!   mirror ([`crate::git::RepoStore::replay`]), then tell its node. Used by "Bring in"
//!   (`merge.rs::pull_branch`) and by [`Scheduler::restack_branch`].
//! * [`Scheduler::restack_branch`]: "Move onto main" for a branch whose parent was squashed.
//!   Conflicts go to an agent, which runs the `git rebase --onto` in the folder.
//! * [`Scheduler::rename_branch`]: a node saw `git branch -m` in a folder.
//!
//! Nothing here happens in the middle of a turn: `merge_blocker` refuses while a chat works.

use super::{NewBlock, Scheduler, ops::validate_branch};
use crate::{
    branches, collab, db,
    db::branches::BranchRow,
    error::{ApiErr, ApiResult},
    git::collab::Replayed,
    history,
};
use std::time::Duration;
use turnout_protocol::{
    api::{MergeBranchesResponse, MergeOutcome},
    collab::{BringIn, RestackRequest},
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{HarnessKind, Project, UndoReason},
    now_ms,
    rpc::{HubRequest, StartBlockSpec},
};

/// A chat start fetches unless that happened less than this ago.
const FRESH: Duration = Duration::from_secs(30);
/// Longest a chat waits for that fetch.
const FETCH_WAIT: Duration = Duration::from_secs(15);

impl Scheduler {
    /// Bring the branch up to origin before a chat starts on it, if nothing is in the way.
    pub(super) async fn before_start(&self, spec: &StartBlockSpec) {
        let (p, b) = (&spec.project, &spec.block);
        if p.origin_url.is_none() {
            return;
        }
        let origin = format!("refs/remotes/origin/{}", b.branch);
        if !matches!(self.state.repos.rev_parse(p.id, &origin).await, Ok(Some(_))) {
            return;
        }
        if self.state.branches.fetched_ago(p.id) >= FRESH {
            match tokio::time::timeout(FETCH_WAIT, branches::refresh(&self.state, p)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    tracing::info!(project = %p.id, error = %e, "fetch before a chat failed")
                }
                Err(_) => tracing::info!(project = %p.id, "fetch before a chat took too long"),
            }
        }
        match self.clean_for_others(p.id, &b.branch, b.id).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                tracing::warn!(branch = %b.branch, error = %e, "checking the branch before a chat failed");
                return;
            }
        }
        match self.state.repos.fast_forward_branch(p.id, &b.branch).await {
            Ok(crate::git::FastForward::FastForwarded { to, .. }) => {
                tracing::info!(branch = %b.branch, %to, "caught up with origin before a chat");
                branches::changed(&self.state, p.id);
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(branch = %b.branch, error = %e, "catching up with origin failed")
            }
        }
    }

    /// Nothing uncommitted, nothing half-done, and nobody else in the folder.
    async fn clean_for_others(&self, p: ProjectId, branch: &str, chat: BlockId) -> ApiResult<bool> {
        let db = &self.state.db;
        if db::leases::users_of_branch(db, p, branch)
            .await?
            .iter()
            .any(|h| h.block_id != chat)
            || db::edits::on(db, p, branch).await?.is_some()
        {
            return Ok(false);
        }
        Ok(match db::leases::latest_snapshot(db, p, branch).await? {
            Some((_, m)) => m.files.is_empty() && m.deleted.is_empty() && m.unfinished.is_none(),
            None => true,
        })
    }

    /// Put the commits of `branch` that `upstream` doesn't have on top of `onto` (commits), commit
    /// what is left in its folder first. On conflicts nothing changes. The caller holds
    /// `merge_lock`.
    pub(super) async fn rebase_branch(
        &self,
        p: &Project,
        branch: &str,
        upstream: &str,
        onto: &str,
    ) -> ApiResult<Replayed> {
        let repos = &self.state.repos;
        let one = std::iter::once(branch);
        if let Some(why) = self.merge_blocker(p.id, one.clone(), None).await? {
            return Err(ApiErr::Conflict(why));
        }
        let title = db::blocks::list_for_branch(&self.state.db, p.id, branch)
            .await?
            .last()
            .map_or_else(|| format!("Changes on {branch}"), |b| b.title.clone());
        self.commit_leftovers(p.id, branch, &title).await?;
        if let Some(why) = self.merge_blocker(p.id, one, None).await? {
            return Err(ApiErr::Conflict(why));
        }
        let head = repos
            .rev_parse(p.id, &format!("refs/heads/{branch}"))
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("{branch} doesn't exist any more")))?;
        let replayed = repos.replay(p.id, upstream, &head, onto).await?;
        let Replayed::Done(new) = &replayed else {
            return Ok(replayed);
        };
        if *new == head {
            return Ok(replayed);
        }
        let was = history::BranchState {
            commit: head.clone(),
            manifest: None,
        };
        history::keep(&self.state, p.id, branch, &was, UndoReason::Rebased, None).await?;
        repos.move_branch(p.id, branch, Some(&head), new).await?;
        // Its folder follows: it has nothing the Hub doesn't, since leftovers were committed.
        if let Some((node, _, true)) = self.worktree(p.id, branch).await?.node {
            self.best_effort(
                node,
                HubRequest::FastForward {
                    project_id: p.id,
                    branch: branch.to_owned(),
                    commit: new.clone(),
                },
            )
            .await;
        }
        self.state
            .emit_for_project(
                p.id,
                ServerEvent::OriginUpdated {
                    project_id: p.id,
                    branch: branch.to_owned(),
                    head: new.clone(),
                },
            )
            .await;
        branches::changed(&self.state, p.id);
        Ok(replayed)
    }

    /// "Bring in" by rebasing, if that is the way for this branch ([`crate::collab::way`]); the
    /// user's other choice is remembered for the project. `false`: merge instead, also when the
    /// rebase conflicts (an agent resolves that as a merge, like any pull).
    pub(super) async fn bring_in_by_rebase(
        &self,
        p: &Project,
        branch: &str,
        asked: Option<BringIn>,
    ) -> ApiResult<bool> {
        let (db, repos) = (&self.state.db, &self.state.repos);
        let tip = async |r: String| repos.rev_parse(p.id, &r).await;
        let (Some(ours), Some(theirs)) = (
            tip(format!("refs/heads/{branch}")).await?,
            tip(format!("refs/remotes/origin/{branch}")).await?,
        ) else {
            return Ok(false);
        };
        let Some(found) = repos.incoming(p.id, &ours, &theirs).await? else {
            return Ok(false);
        };
        let rule = collab::rule(&found);
        let default = collab::way(&found, collab::bring_in(db, p.id).await?);
        if let Some(w) = asked
            && rule.is_some()
            && Some(w) != default
        {
            if w == BringIn::Rebase && !found.can_rebase {
                return Err(ApiErr::Conflict(format!(
                    "{branch} can't be rebased: some of its own commits are on origin already \
                     or are merges. Merge instead."
                )));
            }
            let remember = (Some(w) != rule).then_some(w);
            collab::set_bring_in(db, p.id, remember).await?;
        }
        // An agent is merging origin in already: that goes on.
        if asked.or(default) != Some(BringIn::Rebase)
            || !found.can_rebase
            || db::merges::into(db, p.id, branch).await?.is_some()
        {
            return Ok(false);
        }
        let _merging = self.merge_lock.lock().await;
        match self.rebase_branch(p, branch, &theirs, &theirs).await? {
            Replayed::Done(_) => {
                let n = found.own;
                self.notice_project(
                    p.id,
                    NoticeLevel::Info,
                    format!(
                        "Put {n} commit{} of {branch} on top of origin's",
                        if n == 1 { "" } else { "s" }
                    ),
                )
                .await;
                Ok(true)
            }
            Replayed::Conflicts(_) | Replayed::NotLinear => Ok(false),
        }
    }

    /// `POST /projects/{id}/branches/restack`.
    pub async fn restack_branch(
        &self,
        project_id: ProjectId,
        req: RestackRequest,
    ) -> ApiResult<MergeBranchesResponse> {
        let p = self.project(project_id).await?;
        let branch = req.branch.trim();
        validate_branch(branch)?;
        let graph = branches::graph(&self.state, &p).await?;
        let lane = |b: &str| graph.lanes.iter().find(|l| l.branch == b);
        let Some(r) = lane(branch).and_then(|l| l.restack.clone()) else {
            return Err(ApiErr::Conflict(format!(
                "{branch} doesn't need moving: its parent's commits are where they were"
            )));
        };
        let repos = &self.state.repos;
        let tip = |b: &str| lane(b).and_then(|l| l.tip.as_ref()).map(|c| c.sha.clone());
        let parent_tip = tip(&r.parent).ok_or_else(|| ApiErr::NotFound(r.parent.clone()))?;
        // Where hosts squash: origin's copy, else the Hub's.
        let theirs = format!("refs/remotes/origin/{}", r.onto);
        let (onto_ref, onto_tip) = match repos.rev_parse(p.id, &theirs).await? {
            Some(sha) => (theirs, sha),
            None => {
                let ours = format!("refs/heads/{}", r.onto);
                let sha = repos
                    .rev_parse(p.id, &ours)
                    .await?
                    .ok_or_else(|| ApiErr::NotFound(r.onto.clone()))?;
                (ours, sha)
            }
        };
        let head = tip(branch).ok_or_else(|| ApiErr::NotFound(branch.to_owned()))?;
        let Some((old, own)) = repos.stacked(p.id, &head, &parent_tip, &onto_tip).await? else {
            return Err(ApiErr::Conflict(format!("{branch} doesn't need moving")));
        };
        let mut res = MergeBranchesResponse {
            outcome: MergeOutcome::Merged,
            ..Default::default()
        };
        let replayed = {
            let _merging = self.merge_lock.lock().await;
            self.rebase_branch(&p, branch, &old, &onto_tip).await?
        };
        match replayed {
            Replayed::Done(new) => {
                let mut row = db::branches::get(&self.state.db, p.id, branch)
                    .await?
                    .unwrap_or(BranchRow {
                        branch: branch.to_owned(),
                        parent_branch: None,
                        created_at: now_ms(),
                    });
                row.parent_branch = Some(r.onto.clone());
                db::branches::set_parent(&self.state.db, p.id, &row).await?;
                self.notice_project(
                    p.id,
                    NoticeLevel::Info,
                    format!("Moved {branch} onto {}", r.onto),
                )
                .await;
                res.commit = Some(new);
            }
            Replayed::Conflicts(paths) => {
                res.outcome = MergeOutcome::Conflicts;
                let prompt =
                    restack_prompt(branch, &r.parent, &r.onto, &onto_ref, &old, own, &paths);
                res.chat = Some(
                    self.agent_chat(&p, branch, req.harness, &r.onto, prompt)
                        .await?,
                );
                res.conflicts = paths;
            }
            Replayed::NotLinear => {
                res.outcome = MergeOutcome::Conflicts;
                let prompt = restack_prompt(branch, &r.parent, &r.onto, &onto_ref, &old, own, &[]);
                res.chat = Some(
                    self.agent_chat(&p, branch, req.harness, &r.onto, prompt)
                        .await?,
                );
            }
        }
        Ok(res)
    }

    async fn agent_chat(
        &self,
        p: &Project,
        branch: &str,
        harness: Option<HarnessKind>,
        onto: &str,
        prompt: String,
    ) -> ApiResult<turnout_protocol::model::Block> {
        let last = db::blocks::list_for_branch(&self.state.db, p.id, branch)
            .await?
            .pop();
        let block = self
            .create_block(NewBlock {
                project_id: p.id,
                title: format!("Move {branch} onto {onto}"),
                branch: branch.to_owned(),
                parent_branch: last.as_ref().and_then(|b| b.parent_branch.clone()),
                harness: harness
                    .or(last.as_ref().map(|b| b.harness))
                    .unwrap_or(HarnessKind::ClaudeCode),
                permission_mode: last.as_ref().map(|b| b.permission_mode),
                model: None,
                effort: None,
                use_browser: None,
                desktop_mode: None,
                target_node_id: None,
                sandbox_backend_id: None,
                prompt: Some(prompt),
                attachments: vec![],
                step: None,
                step_input: None,
                task: None,
                reviews: None,
                depends_on: vec![],
                title_source: turnout_protocol::model::TitleSource::Turnout,
                submit: false,
            })
            .await?;
        self.run(block.id).await
    }

    /// A node renamed `from` to `to` in its folder (`git branch -m`), and `from` is gone there.
    /// `chat`: the one whose turn just ended.
    pub(super) async fn rename_branch(
        &self,
        node: NodeId,
        chat: BlockId,
        from: &str,
        to: &str,
    ) -> ApiResult<()> {
        validate_branch(from)?;
        validate_branch(to)?;
        let db = &self.state.db;
        let p = self.block(chat).await?.project_id;
        let project = self.project(p).await?;
        let repos = &self.state.repos;
        if from == project.default_branch {
            return Err(ApiErr::Conflict("the default branch keeps its name".into()));
        }
        let held = db::leases::get(db, p, from)
            .await?
            .and_then(|l| l.holder_node_id);
        if held != Some(node) {
            return Err(ApiErr::Conflict(format!("{from} is not on this node")));
        }
        // The node may have offered `to` meanwhile; then it has all of `from`.
        let tip = async |b: &str| repos.rev_parse(p, &format!("refs/heads/{b}")).await;
        let other = match (tip(from).await?, tip(to).await?) {
            (_, None) => repos.tip(p, to).await?.is_some(),
            (Some(old), Some(new)) => !repos.is_ancestor(p, &old, &new).await?,
            (None, Some(_)) => false,
        };
        let taken = db::leases::get(db, p, to)
            .await?
            .is_some_and(|l| l.holder_node_id.is_some_and(|n| n != node));
        if other
            || taken
            || !db::blocks::list_for_branch(db, p, to).await?.is_empty()
            || db::deleted::get(db, p, to).await?.is_some()
        {
            return Err(ApiErr::Conflict(format!("{to} exists already")));
        }
        if let Some(b) = self.active_chat(p, from, Some(chat)).await? {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is working on {from}",
                b.title
            )));
        }
        if db::edits::on(db, p, from).await?.is_some() {
            return Err(ApiErr::Conflict(format!("{from} is being edited by hand")));
        }
        let names = repos.list_branches(p).await?;
        let names = names.keys().filter(|b| *b != from).cloned().collect();
        if crate::git::refs::name_clash(&names, to).is_some() {
            return Err(ApiErr::Conflict(format!(
                "{to} clashes with another branch"
            )));
        }
        let _merging = self.merge_lock.lock().await;
        let _g = self.lock.lock().await;
        repos.rename_branch(p, from, to).await?;
        // Its undo points go with it.
        let undo = format!("{}{from}/", crate::git::history::UNDO_REFS);
        for (at, sha) in repos.list_refs(p, &undo).await? {
            let at: i64 = at.parse().unwrap_or_default();
            let new = crate::git::history::undo_ref(to, at);
            repos.set_ref(p, &new, &sha).await?;
            repos.delete_ref(p, &format!("{undo}{at}")).await?;
        }
        let mut tx = db::begin_write(db).await?;
        db::branches::delete(&mut *tx, p, to).await?;
        sqlx::query("DELETE FROM branch_leases WHERE project_id = ? AND branch = ?")
            .bind(p.to_string())
            .bind(to)
            .execute(&mut *tx)
            .await?;
        let parent = db::branches::get(&mut *tx, p, from)
            .await?
            .and_then(|r| r.parent_branch)
            .unwrap_or_else(|| project.default_branch.clone());
        db::collab::rename_branch(&mut tx, p, from, to, &parent).await?;
        tx.commit().await?;
        branches::forget(&self.state, p, from);
        for b in db::blocks::list_for_branch(db, p, to).await? {
            self.emit_block(b.id).await;
        }
        branches::changed(&self.state, p);
        self.notice_project(p, NoticeLevel::Info, format!("{from} is called {to} now"))
            .await;
        Ok(())
    }
}

fn restack_prompt(
    branch: &str,
    parent: &str,
    onto: &str,
    onto_ref: &str,
    old: &str,
    own: u32,
    paths: &[String],
) -> String {
    let files = match paths {
        [] => String::new(),
        _ => {
            let list: String = paths.iter().map(|f| format!("- {f}\n")).collect();
            format!(" These files conflict:\n{list}\n")
        }
    };
    let commits = if own == 1 { "commit" } else { "commits" };
    format!(
        "`{parent}`, which this branch was started from, went into `{onto}` as other commits \
         (squashed or rebased), so `{branch}` still carries its old ones. Move the {own} {commits} \
         of `{branch}` itself onto `{onto}`:{files}\n\
         ```\ngit fetch turnout {onto_ref}\ngit rebase --onto FETCH_HEAD {old}\n```\n\
         Resolve every conflict so that the intent of `{branch}` is kept, continue until the rebase \
         is done, and run the project's checks. Don't push. End with a short summary."
    )
}
