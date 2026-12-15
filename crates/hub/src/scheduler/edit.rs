//! The user edits a branch by hand (Code page).
//!
//! An edit session holds its branch like a chat does: it counts in `active_count`, so the branch
//! stays where it is, chats on it queue, agents can't open it and the Hub doesn't merge it. It
//! starts only if no chat is using the branch, and ends when the editor says so or hasn't been
//! heard of for [`EDIT_SESSION_TTL_SECS`].
//!
//! If a node has the branch, files are written into its folder and the node answers once the Hub
//! has the new snapshot. If none has it, the Hub writes ([`crate::edit`]). It first raises the
//! lease's epoch: should a node that was out of reach still think the branch is its own, its work
//! becomes a branch of its own instead of replacing what is written here.

use super::{Scheduler, ops::validate_branch};
use crate::{
    code,
    db::{self, edits::EditRow},
    edit,
    error::{ApiErr, ApiResult},
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use turnout_protocol::{
    api::{EDIT_SESSION_TTL_SECS, EditSession, FileEdit, SaveFilesResponse},
    ids::ProjectId,
    now_ms,
    rpc::{DaemonResponse, HubRequest, Json, rpc_error_codes as codes},
};

/// One lock per branch.
pub(super) type Writing = HashMap<(ProjectId, String), Arc<Mutex<()>>>;

/// What has to be so before a branch is held.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum For {
    /// The user: it could be edited.
    User,
    /// A merge, which has made its own checks: no agent is there.
    Merge,
}

impl Scheduler {
    /// One write to the files of a branch at a time. Taken after `merge_lock`, before `lock`.
    pub(super) fn writing(&self, p: ProjectId, branch: &str) -> Arc<Mutex<()>> {
        let mut all = self.writing.lock().unwrap();
        all.entry((p, branch.to_owned())).or_default().clone()
    }

    /// `POST code/edit`. Returns the session that is open already, if one is: it may be the same
    /// person in another window.
    pub async fn open_edit(&self, p: ProjectId, branch: &str) -> ApiResult<EditSession> {
        validate_branch(branch)?;
        let db = &self.state.db;
        let gone = || ApiErr::NotFound(format!("branch {branch}"));
        if let Some(s) = db::edits::on(db, p, branch).await? {
            db::edits::touch(db, &s.id, now_ms()).await?;
        } else {
            if !self.bring_here(p, branch).await? {
                return Err(gone());
            }
            // Not in the middle of a merge by the Hub.
            let _merging = self.merge_lock.lock().await;
            let writing = self.writing(p, branch);
            let _one = writing.lock().await;
            let (s, new) = self.hold_for_edit(p, branch, For::User).await?;
            // Is the folder still there, and does the Hub know what is in it?
            if new && let Err(e) = self.write(&s, vec![]).await {
                self.end_edit(&s).await?;
                return Err(e);
            }
        }
        edit::session(&self.state, p, branch)
            .await?
            .ok_or_else(edit::ended)
    }

    /// Returns whether it is a new session.
    pub(super) async fn hold_for_edit(
        &self,
        p: ProjectId,
        branch: &str,
        why: For,
    ) -> ApiResult<(EditRow, bool)> {
        let db = &self.state.db;
        let now = now_ms();
        let _g = self.lock.lock().await;
        if let Some(s) = db::edits::on(db, p, branch).await? {
            db::edits::touch(db, &s.id, now).await?;
            return Ok((s, false));
        }
        self.usable(p, branch).await?;
        let key = (p, branch.to_owned());
        if self.transfers.lock().unwrap().contains(&key) {
            return Err(ApiErr::Conflict(format!(
                "{branch} is just moving between nodes. Try again in a moment."
            )));
        }
        let locked = match why {
            For::User => edit::locked(&self.state, p, branch).await?,
            For::Merge => edit::in_use(&self.state, p, branch).await?,
        };
        if let Some(why) = locked {
            return Err(ApiErr::Conflict(why));
        }
        db::leases::ensure(db, p, branch, now).await?;
        if edit::holder(&self.state, p, branch).await?.is_none() {
            db::leases::fence(db, p, branch, now).await?;
        }
        let s = EditRow {
            id: uuid::Uuid::now_v7().to_string(),
            project_id: p,
            branch: branch.to_owned(),
            opened_at: now,
            seen_at: now,
        };
        db::edits::insert(db, &s).await?;
        db::leases::refresh_active_count(db, p, branch, now).await?;
        self.emit_lease(p, branch).await;
        Ok((s, true))
    }

    /// Give the branch back. Chats that were waiting for it start.
    pub(super) async fn end_edit(&self, s: &EditRow) -> ApiResult<()> {
        {
            let _g = self.lock.lock().await;
            let db = &self.state.db;
            if db::edits::get(db, &s.id).await?.is_none() {
                return Ok(());
            }
            db::edits::delete_on(db, s.project_id, &s.branch).await?;
            db::leases::refresh_active_count(db, s.project_id, &s.branch, now_ms()).await?;
            self.emit_lease(s.project_id, &s.branch).await;
        }
        // Not here: a closing tab hangs up, which would end this in the middle of a start.
        self.schedule_soon(Duration::ZERO);
        Ok(())
    }

    /// `POST code/edit/{session}`. Without edits it only says that the editor is still there.
    pub async fn save_files(
        &self,
        p: ProjectId,
        session: &str,
        edits: Vec<FileEdit>,
    ) -> ApiResult<SaveFilesResponse> {
        edit::check(&edits)?;
        let db = &self.state.db;
        let open = async || {
            let s = db::edits::get(db, session).await?;
            s.filter(|s| s.project_id == p).ok_or_else(edit::ended)
        };
        let s = open().await?;
        db::edits::touch(db, session, now_ms()).await?;
        let mut res = SaveFilesResponse {
            saved: vec![],
            stale: vec![],
        };
        if edits.is_empty() {
            return Ok(res);
        }
        let writing = self.writing(p, &s.branch);
        let _one = writing.lock().await;
        let s = open().await?;
        let saved = edit::saved(&edits);
        res.stale = self.write(&s, edits).await?;
        if res.stale.is_empty() {
            res.saved = saved;
        }
        db::edits::touch(db, session, now_ms()).await?;
        Ok(res)
    }

    /// `DELETE code/edit/{session}`.
    pub async fn close_edit(&self, p: ProjectId, session: &str) -> ApiResult<()> {
        let s = db::edits::get(&self.state.db, session).await?;
        let Some(s) = s.filter(|s| s.project_id == p) else {
            return Ok(()); // ended by itself
        };
        let writing = self.writing(p, &s.branch);
        let _one = writing.lock().await;
        self.end_edit(&s).await
    }

    /// Change files wherever the branch is. Returns those that are not what the edits started
    /// from. No edits: check that they could be made. The caller holds [`Self::writing`].
    async fn write(&self, s: &EditRow, edits: Vec<FileEdit>) -> ApiResult<Vec<String>> {
        let (p, branch) = (s.project_id, s.branch.as_str());
        let db = &self.state.db;
        if let Some(n) = edit::holder(&self.state, p, branch).await? {
            let offline = || ApiErr::NodeOffline(edit::offline(branch, &n));
            if !edit::is_up(&n) {
                return Err(offline());
            }
            let lease = db::leases::get(db, p, branch)
                .await?
                .ok_or_else(edit::ended)?;
            let named: Vec<String> = edits.iter().flat_map(paths).collect();
            let req = HubRequest::EditBranch {
                project_id: p,
                branch: branch.to_owned(),
                lease_epoch: lease.lease_epoch,
                edits: Json(edits.clone()),
            };
            match self.dispatch.request(n.id, req).await {
                Ok(DaemonResponse::Edited { stale }) if stale.is_empty() => return Ok(stale),
                Ok(DaemonResponse::Edited { mut stale }) => {
                    stale.retain(|f| named.contains(f));
                    if !stale.is_empty() {
                        return Ok(stale);
                    }
                    return Err(ApiErr::Conflict(format!(
                        "unexpected answer from {}",
                        n.name
                    )));
                }
                Ok(_) => {
                    return Err(ApiErr::Conflict(format!(
                        "unexpected answer from {}",
                        n.name
                    )));
                }
                Err(e) if e.code == codes::NODE_OFFLINE => return Err(offline()),
                Err(e) if e.code == codes::TIMEOUT => {
                    return Err(ApiErr::NodeOffline(format!("{} doesn't answer.", n.name)));
                }
                // The folder was deleted there: what the Hub has is all there is.
                Err(e) if e.code == codes::NOT_FOUND => self.take_back(p, branch).await?,
                Err(e) => return Err(ApiErr::Conflict(e.message)),
            }
        }
        if edits.is_empty() {
            return Ok(vec![]);
        }
        let stale = edit::apply(&self.state, s, &edits).await?;
        if stale.is_empty() {
            self.emit_lease(p, branch).await;
        }
        Ok(stale)
    }

    /// The node that has the branch doesn't have it any more.
    pub(super) async fn take_back(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        let _g = self.lock.lock().await;
        db::leases::fence(&self.state.db, p, branch, now_ms()).await?;
        self.emit_lease(p, branch).await;
        Ok(())
    }

    /// For a merge: commit what is uncommitted on a branch that no node has.
    pub(super) async fn commit_unheld(
        &self,
        p: ProjectId,
        branch: &str,
        message: &str,
    ) -> ApiResult<()> {
        let unfinished = code::unfinished(&self.state, p, branch).await?;
        if code::uncommitted_files(&self.state, p, branch).await? == 0 && unfinished.is_none() {
            return Ok(());
        }
        self.commit_held(p, branch, message, For::Merge).await
    }

    /// Commit while nobody else can start on the branch. The caller holds `merge_lock`.
    pub(super) async fn commit_held(
        &self,
        p: ProjectId,
        branch: &str,
        message: &str,
        why: For,
    ) -> ApiResult<()> {
        let writing = self.writing(p, branch);
        let _one = writing.lock().await;
        let (s, new) = self.hold_for_edit(p, branch, why).await?;
        let res = self.commit_on(&s, message).await;
        match new {
            true => self.end_edit(&s).await?,
            false => db::edits::touch(&self.state.db, &s.id, now_ms()).await?,
        }
        res
    }

    pub(super) async fn commit_on(&self, s: &EditRow, message: &str) -> ApiResult<()> {
        let (p, branch) = (s.project_id, s.branch.as_str());
        if let Some(n) = edit::holder(&self.state, p, branch).await? {
            if !edit::is_up(&n) {
                return Err(ApiErr::NodeOffline(edit::offline(branch, &n)));
            }
            let req = HubRequest::CommitBranch {
                project_id: p,
                branch: branch.to_owned(),
                message: message.to_owned(),
            };
            match self.dispatch.request(n.id, req).await {
                Ok(_) => return Ok(()),
                Err(e) if e.code == codes::NODE_OFFLINE => {
                    return Err(ApiErr::NodeOffline(edit::offline(branch, &n)));
                }
                Err(e) if e.code == codes::NOT_FOUND => self.take_back(p, branch).await?,
                Err(e) if e.code == codes::UNFINISHED => return Err(super::merge::refused(e)),
                Err(e) => {
                    return Err(ApiErr::Conflict(format!(
                        "committing on {} failed: {}",
                        n.name, e.message
                    )));
                }
            }
        }
        edit::commit(&self.state, s, message).await?;
        self.emit_lease(p, branch).await;
        Ok(())
    }

    /// End the sessions whose editor is gone. One that is saving right now is not.
    pub(super) async fn expire_edits(&self) -> ApiResult<()> {
        let before = now_ms() - EDIT_SESSION_TTL_SECS as i64 * 1000;
        for s in db::edits::silent(&self.state.db, before).await? {
            let writing = self.writing(s.project_id, &s.branch);
            let Ok(_one) = writing.try_lock() else {
                continue;
            };
            tracing::info!(branch = %s.branch, "the editor is gone; ending its session");
            self.end_edit(&s).await?;
        }
        Ok(())
    }

    /// Why nobody else can have `branch` now, for a person or an agent.
    pub(super) async fn edited_by_user(
        &self,
        p: ProjectId,
        branch: &str,
    ) -> ApiResult<Option<String>> {
        let s = db::edits::on(&self.state.db, p, branch).await?;
        Ok(s.map(|s| {
            format!(
                "the user is editing {} by hand. Try again later, or ask them.",
                s.branch
            )
        }))
    }
}

fn paths(e: &FileEdit) -> Vec<String> {
    match e {
        FileEdit::Write { path, .. } | FileEdit::Delete { path } => vec![path.clone()],
        FileEdit::Rename { from, to } => vec![from.clone(), to.clone()],
    }
}
