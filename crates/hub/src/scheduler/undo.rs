//! Moving a branch other than forward, wherever it is: back to an undo point ("Go back to…"),
//! back to an earlier message with its files, and what to do when origin's history was rewritten.
//!
//! While it moves, the branch is held like an edit session ([`Scheduler::hold_for_edit`]): no chat
//! starts on it and it stays on its node. Where it was is kept as an undo point first, so going
//! back is undoable too. If a node has the branch, its folder is put there
//! (`HubRequest::ResetBranch`) and syncs; otherwise the Hub moves the branch and makes the
//! snapshot itself, after raising the lease's epoch ([`crate::edit::put_snapshot`]).

use super::{Scheduler, edit::For, ops::validate_branch};
use crate::{
    branches,
    db::{self, branches::BranchRow, edits::EditRow},
    edit,
    error::{ApiErr, ApiResult},
    history::{self, BranchState},
};
use std::collections::BTreeMap;
use turnout_protocol::{
    api::{
        GoBackRequest, MergeOutcome, OtherChanges, ResolveRewriteRequest, ResolveRewriteResponse,
        RewindPreview, RewriteChoice, UndoPoint,
    },
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, ProjectId, SessionEventId},
    model::{Project, SessionPayload, UndoReason},
    now_ms,
    rpc::{DaemonResponse, HubRequest, rpc_error_codes as codes},
};

impl Scheduler {
    /// `GET …/branches/undo`: newest first, with what going back to each would do now.
    pub async fn undo_points(&self, p: ProjectId, branch: &str) -> ApiResult<Vec<UndoPoint>> {
        validate_branch(branch)?;
        let repos = &self.state.repos;
        let now = history::current(&self.state, p, branch).await?;
        let mut out = Vec::new();
        for u in db::undo::list(&self.state.db, p, branch).await? {
            let Some(commit) = repos.commit_info(p, &u.commit).await? else {
                continue;
            };
            let (brings_back, drops) = match &now {
                Some(n) => (
                    repos
                        .count(p, &[&u.commit, &format!("^{}", n.commit)])
                        .await?,
                    repos
                        .count(p, &[&n.commit, &format!("^{}", u.commit)])
                        .await?,
                ),
                None => (repos.count(p, &[&u.commit]).await?, 0),
            };
            let files = u
                .manifest
                .as_ref()
                .map_or(0, |m| (m.files.len() + m.deleted.len()) as u32);
            out.push(UndoPoint {
                id: u.id,
                branch: u.branch,
                at: u.created_at,
                commit,
                reason: u.reason,
                by: u.by,
                brings_back,
                drops,
                files,
            });
        }
        Ok(out)
    }

    /// `POST …/branches/undo`. Where the branch is now becomes an undo point itself.
    pub async fn go_back(&self, p: ProjectId, req: GoBackRequest) -> ApiResult<Vec<UndoPoint>> {
        let branch = req.branch.trim();
        validate_branch(branch)?;
        let u = db::undo::get(&self.state.db, &req.point)
            .await?
            .filter(|u| u.project_id == p && u.branch == branch)
            .ok_or_else(|| ApiErr::NotFound("undo point".into()))?;
        if self.state.repos.rev_parse(p, &u.commit).await?.is_none() {
            return Err(ApiErr::NotFound(format!("commit {}", u.commit)));
        }
        let project = self.project(p).await?;
        // A deleted branch comes back.
        self.revive(p, branch).await?;
        let to = BranchState {
            commit: u.commit,
            manifest: u.manifest,
        };
        self.put_branch(&project, branch, &to, UndoReason::WentBack, None, None)
            .await?;
        self.undo_points(p, branch).await
    }

    /// Move `branch` to `to`; where it was becomes an undo point. `except`: a chat that may still
    /// count as busy on it (the one going back).
    pub(super) async fn put_branch(
        &self,
        p: &Project,
        branch: &str,
        to: &BranchState,
        reason: UndoReason,
        by: Option<String>,
        except: Option<BlockId>,
    ) -> ApiResult<()> {
        let _merging = self.merge_lock.lock().await;
        if let Some(why) = self.moving_blocked(p, branch, except).await? {
            return Err(ApiErr::Conflict(format!("{branch} can't move now: {why}.")));
        }
        self.put_branch_held(p.id, branch, to, reason, by).await
    }

    /// Why a branch can't be moved now.
    async fn moving_blocked(
        &self,
        p: &Project,
        branch: &str,
        except: Option<BlockId>,
    ) -> ApiResult<Option<String>> {
        let db = &self.state.db;
        if let Some(b) = self.active_chat(p.id, branch, except).await? {
            return Ok(Some(format!("\"{}\" is working on it", b.title)));
        }
        if db::edits::on(db, p.id, branch).await?.is_some() {
            return Ok(Some("you are editing it by hand".into()));
        }
        if let Some(title) = db::deleted::open_merge(db, p.id, branch).await? {
            return Ok(Some(format!(
                "it is being merged: \"{title}\" is not finished"
            )));
        }
        let key = (p.id, branch.to_owned());
        if self.deleting.lock().unwrap().contains(&key) {
            return Ok(Some("it is being deleted".into()));
        }
        for b in db::blocks::list_for_branch(db, p.id, branch).await? {
            if Some(b.id) != except && self.moving.lock().unwrap().contains(&b.id) {
                return Ok(Some(format!("\"{}\" is being moved", b.title)));
            }
        }
        Ok(None)
    }

    /// The caller holds `merge_lock` and made sure that nobody works on the branch.
    pub(super) async fn put_branch_held(
        &self,
        p: ProjectId,
        branch: &str,
        to: &BranchState,
        reason: UndoReason,
        by: Option<String>,
    ) -> ApiResult<()> {
        let writing = self.writing(p, branch);
        let _one = writing.lock().await;
        let (s, new) = self.hold_for_edit(p, branch, For::Merge).await?;
        let res = self.reset_on(&s, to, reason, by).await;
        if new {
            self.end_edit(&s).await?;
        }
        res?;
        branches::changed(&self.state, p);
        self.state
            .emit_for_project(
                p,
                ServerEvent::OriginUpdated {
                    project_id: p,
                    branch: branch.to_owned(),
                    head: to.commit.clone(),
                },
            )
            .await;
        Ok(())
    }

    async fn reset_on(
        &self,
        s: &EditRow,
        to: &BranchState,
        reason: UndoReason,
        by: Option<String>,
    ) -> ApiResult<()> {
        let (p, branch) = (s.project_id, s.branch.as_str());
        let (db, repos) = (&self.state.db, &self.state.repos);
        let node = edit::holder(&self.state, p, branch).await?;
        if let Some(n) = &node
            && !edit::is_up(n)
        {
            return Err(ApiErr::NodeOffline(edit::offline(branch, n)));
        }
        let before = history::current(&self.state, p, branch).await?;
        if before.as_ref().is_some_and(|b| b.same_as(to)) {
            return Ok(());
        }
        let kept = match &before {
            Some(b) => Some(history::keep(&self.state, p, branch, b, reason, by).await?),
            None => None,
        };
        let tip = repos.rev_parse(p, &format!("refs/heads/{branch}")).await?;
        repos
            .move_branch(p, branch, tip.as_deref(), &to.commit)
            .await?;
        let m = to.snapshot(branch);
        if let Some(n) = node {
            let lease = db::leases::get(db, p, branch)
                .await?
                .ok_or_else(edit::ended)?;
            let req = HubRequest::ResetBranch {
                project_id: p,
                branch: branch.to_owned(),
                lease_epoch: lease.lease_epoch,
                manifest: m.clone(),
            };
            let why = match self.dispatch.request(n.id, req).await {
                Ok(DaemonResponse::Snapshotted { .. } | DaemonResponse::Ack) => {
                    self.emit_lease(p, branch).await;
                    return Ok(());
                }
                // The folder was deleted there: what the Hub has is all there is.
                Err(e) if e.code == codes::NOT_FOUND => {
                    self.take_back(p, branch).await?;
                    None
                }
                Err(e) if e.code == codes::NODE_OFFLINE => {
                    Some(ApiErr::NodeOffline(edit::offline(branch, &n)))
                }
                Err(e) if e.code == codes::UNFINISHED => Some(super::merge::refused(e)),
                Err(e) => Some(ApiErr::Conflict(format!(
                    "{} couldn't put {branch} there: {}",
                    n.name, e.message
                ))),
                Ok(_) => Some(ApiErr::Conflict(format!(
                    "unexpected answer from {}",
                    n.name
                ))),
            };
            if let Some(e) = why {
                // Nothing moved there, so nothing moves here either.
                if let Some(tip) = &tip {
                    repos.move_branch(p, branch, Some(&to.commit), tip).await?;
                }
                if let Some(k) = kept {
                    let name = crate::git::history::undo_ref(branch, k.created_at);
                    repos.delete_ref(p, &name).await?;
                    db::undo::delete(db, &k.id).await?;
                }
                return Err(e);
            }
        }
        edit::put_snapshot(&self.state, s, m).await?;
        self.emit_lease(p, branch).await;
        Ok(())
    }

    /// `POST …/branches/rewritten`.
    pub async fn resolve_rewrite(
        &self,
        p: ProjectId,
        req: ResolveRewriteRequest,
    ) -> ApiResult<ResolveRewriteResponse> {
        let project = self.project(p).await?;
        let branch = req.branch.trim();
        validate_branch(branch)?;
        let repos = &self.state.repos;
        branches::refresh(&self.state, &project)
            .await
            .map_err(|e| ApiErr::Conflict(format!("fetching origin failed: {e:#}")))?;
        if history::rewrite(&self.state, p, branch).await?.is_none() {
            return Err(ApiErr::Conflict(format!(
                "The history of {branch} on origin is not rewritten (any more). Look again."
            )));
        }
        let origin = repos
            .rev_parse(p, &format!("refs/remotes/origin/{branch}"))
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("origin has no branch {branch}")))?;
        let tip = repos
            .rev_parse(p, &format!("refs/heads/{branch}"))
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("branch {branch}")))?;
        let mut res = ResolveRewriteResponse {
            outcome: MergeOutcome::Merged,
            commit: None,
            conflicts: vec![],
            chat: None,
            kept_on: None,
            replaced: 0,
        };
        match req.choice {
            RewriteChoice::KeepMine => {
                res.replaced = repos.count(p, &[&origin, &format!("^{tip}")]).await?;
                let at = BranchState {
                    commit: origin.clone(),
                    manifest: None,
                };
                let by = Some("origin".to_owned());
                history::keep(
                    &self.state,
                    p,
                    branch,
                    &at,
                    UndoReason::ReplacedOnOrigin,
                    by,
                )
                .await?;
                repos
                    .push_origin(p, branch, Some(&origin))
                    .await
                    .map_err(|e| ApiErr::Conflict(format!("{e:#}")))?;
                repos.set_seen(p, branch, &tip).await?;
                branches::changed(&self.state, p);
                res.commit = Some(tip);
            }
            RewriteChoice::TakeTheirs => {
                let _merging = self.merge_lock.lock().await;
                if let Some(why) = self.moving_blocked(&project, branch, None).await? {
                    return Err(ApiErr::Conflict(format!("{branch} can't move now: {why}.")));
                }
                let kept = self.keep_as_branch(p, branch, &tip).await?;
                let to = BranchState {
                    commit: origin.clone(),
                    manifest: None,
                };
                let by = Some("origin".to_owned());
                self.put_branch_held(p, branch, &to, UndoReason::TookTheirs, by)
                    .await?;
                repos.set_seen(p, branch, &origin).await?;
                self.notice_project(
                    p,
                    NoticeLevel::Info,
                    format!("{branch} is origin's now. Yours is on {kept}."),
                )
                .await;
                res.commit = Some(origin);
                res.kept_on = Some(kept);
            }
            RewriteChoice::Replay => {
                let r = self.replay_on_origin(project, branch, req.harness).await?;
                res.outcome = r.outcome;
                res.commit = r.commit;
                res.conflicts = r.conflicts;
                res.chat = r.chat;
            }
        }
        Ok(res)
    }

    /// `<branch>-before-<date>` at `commit`, under a name nobody uses yet.
    async fn keep_as_branch(&self, p: ProjectId, branch: &str, commit: &str) -> ApiResult<String> {
        let repos = &self.state.repos;
        let existing = repos.list_branches(p).await?;
        let base = format!("{branch}-before-{}", history::date(now_ms()));
        let mut name = base.clone();
        let mut n = 2;
        while existing.contains_key(&name)
            || db::deleted::get(&self.state.db, p, &name).await?.is_some()
        {
            name = format!("{base}-{n}");
            n += 1;
        }
        repos.create_branch(p, &name, commit, false).await?;
        let row = BranchRow {
            branch: name.clone(),
            parent_branch: Some(branch.to_owned()),
            created_at: now_ms(),
        };
        db::branches::insert(&self.state.db, p, &row).await?;
        Ok(name)
    }

    // ---- going back to a message, with its files -------------------------------------------

    /// `GET /blocks/{id}/rewind?event_id=`.
    pub async fn rewind_preview(
        &self,
        id: BlockId,
        event: SessionEventId,
    ) -> ApiResult<RewindPreview> {
        let (db, repos) = (&self.state.db, &self.state.repos);
        let b = self.block(id).await?;
        let mut out = RewindPreview {
            unavailable: None,
            others: vec![],
            commits: 0,
            uncommitted: false,
        };
        let ev = db::events::get(db, id, event)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("message {event}")))?;
        if !matches!(ev.payload, SessionPayload::UserPrompt { .. }) {
            return Err(ApiErr::BadRequest("not one of your messages".into()));
        }
        let Some(then) = self.files_then(id, event).await? else {
            out.unavailable = Some(match db::events::get(db, id, event).await? {
                Some(e) if e.seq > db::blocks::delivered(db, id).await? => {
                    "No agent has had this message yet, so no files changed because of it.".into()
                }
                _ => "Turnout doesn't have the files of that moment (any more).".into(),
            });
            return Ok(out);
        };
        if then.branch != b.branch {
            out.unavailable = Some(format!(
                "The chat was on {} then and is on {} now.",
                then.branch, b.branch
            ));
            return Ok(out);
        }
        let mut others: BTreeMap<BlockId, u32> = BTreeMap::new();
        let since = db::undo::messages_since(db, b.project_id, &b.branch, then.created_at).await?;
        for m in since.iter().filter(|m| m.block_id != id) {
            *others.entry(m.block_id).or_default() += 1;
        }
        for (other, changes) in others {
            if let Some(o) = db::blocks::get(db, other).await? {
                out.others.push(OtherChanges {
                    block_id: other,
                    title: o.title,
                    changes,
                });
            }
        }
        if let Some(now) = history::current(&self.state, b.project_id, &b.branch).await? {
            out.commits = repos
                .count(b.project_id, &[&now.commit, &format!("^{}", then.commit)])
                .await?;
            out.uncommitted = now.files() > 0;
        }
        Ok(out)
    }

    /// Where the chat's branch was when `event` went to an agent.
    pub(super) async fn files_then(
        &self,
        id: BlockId,
        event: SessionEventId,
    ) -> ApiResult<Option<db::undo::MessageState>> {
        let s = db::undo::message(&self.state.db, event).await?;
        let Some(s) = s.filter(|s| s.block_id == id) else {
            return Ok(None);
        };
        let known = self.state.repos.rev_parse(s.project_id, &s.commit).await?;
        Ok(known.map(|_| s))
    }

    /// Before a chat goes back to `event` with its files: whether that can be done at all.
    pub(super) async fn check_files_then(
        &self,
        id: BlockId,
        event: SessionEventId,
    ) -> ApiResult<db::undo::MessageState> {
        let b = self.block(id).await?;
        let preview = self.rewind_preview(id, event).await?;
        if let Some(why) = preview.unavailable {
            return Err(ApiErr::Conflict(why));
        }
        let project = self.project(b.project_id).await?;
        if let Some(why) = self.moving_blocked(&project, &b.branch, Some(id)).await? {
            return Err(ApiErr::Conflict(format!(
                "The files can't be put back now: {why}."
            )));
        }
        self.files_then(id, event).await?.ok_or_else(|| {
            ApiErr::Conflict("Turnout doesn't have the files of that moment.".into())
        })
    }

    /// Put the chat's branch back to `then`. The chat holds nothing any more.
    pub(super) async fn put_files_back(
        &self,
        id: BlockId,
        then: db::undo::MessageState,
    ) -> ApiResult<()> {
        let b = self.block(id).await?;
        let project = self.project(b.project_id).await?;
        let to = BranchState {
            commit: then.commit,
            manifest: then.manifest,
        };
        self.put_branch(
            &project,
            &b.branch,
            &to,
            UndoReason::Rewound,
            Some(b.title),
            Some(id),
        )
        .await
    }
}
