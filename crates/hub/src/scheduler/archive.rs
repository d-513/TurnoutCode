//! Archiving branches: putting a branch away without deleting it (`archived_branches`, 0038).
//!
//! A branch that was merged is not over, and neither is a branch nobody works on: both go on as
//! they are. Archiving is the user's (or an agent's) choice, like `git branch -d` after a merge,
//! except that the branch and its history stay: the timeline draws no line for it, pickers don't
//! offer it, its chats sit under "Archived". It ends by itself when work comes back: a chat is
//! started or written to there ([`Scheduler::usable`]), a commit moves the tip or uncommitted
//! work arrives (`branches::graph` drops such a row). Deleting is `cleanup.rs`.

use super::Scheduler;
use crate::{
    branches::{self, is_busy},
    db,
    error::{ApiErr, ApiResult},
};
use turnout_protocol::{events::NoticeLevel, ids::ProjectId, model::Block, now_ms};

impl Scheduler {
    /// `PUT /projects/{id}/branches/archive`. All or nothing: nothing changes if one is refused.
    pub async fn archive_branches(
        &self,
        project_id: ProjectId,
        names: &[String],
        archived: bool,
    ) -> ApiResult<()> {
        let p = self.project(project_id).await?;
        if names.is_empty() {
            return Err(ApiErr::BadRequest("no branch named".into()));
        }
        let mut tips = Vec::new();
        for name in names {
            let name = name.trim();
            super::ops::validate_branch(name)?;
            tips.push((
                name.to_owned(),
                self.archivable(&p, name, None, archived).await?,
            ));
        }
        let db = &self.state.db;
        let now = now_ms();
        for (name, tip) in tips {
            if archived {
                db::archive::set(db, p.id, &name, tip.as_deref(), now).await?;
            } else {
                db::archive::clear(db, p.id, &name).await?;
            }
        }
        branches::changed(&self.state, p.id);
        Ok(())
    }

    /// Turnout's `archive_branch` / `unarchive_branch` tools: the same rules, plus that a chat
    /// in a sandbox only deals with branches that its own family works on.
    pub(super) async fn archive_for_agent(
        &self,
        by: &Block,
        branch: &str,
        archived: bool,
    ) -> ApiResult<String> {
        let branch = branch.trim();
        super::ops::validate_branch(branch)?;
        let db = &self.state.db;
        if db::blocks::sandbox_only(db, by.id).await? {
            let (family, _) = self.family_of(by.id).await?;
            let mut mine = false;
            for b in db::blocks::list_for_branch(db, by.project_id, branch).await? {
                if self.family_of(b.id).await?.0 != family {
                    return Err(ApiErr::Conflict(format!(
                        "{branch} has chats of others, which a chat in a sandbox may not archive"
                    )));
                }
                mine = true;
            }
            if !mine {
                return Err(ApiErr::Conflict(format!(
                    "{branch} is not a branch of your chats, which is all a chat in a sandbox may archive"
                )));
            }
        }
        let p = self.project(by.project_id).await?;
        let tip = self.archivable(&p, branch, Some(by), archived).await?;
        if archived {
            db::archive::set(db, p.id, branch, tip.as_deref(), now_ms()).await?;
        } else {
            db::archive::clear(db, p.id, branch).await?;
        }
        branches::changed(&self.state, p.id);
        Ok(match archived {
            true => format!(
                "{branch} is archived: out of the timeline and the pickers, with its history. It \
                 comes back by itself when a chat or a commit gets there; `unarchive_branch` brings \
                 it back now."
            ),
            false => format!("{branch} is not archived."),
        })
    }

    /// "Archive after merging": the branch is in its base now. Never fails the merge.
    pub(super) async fn archive_after_merge(&self, p: ProjectId, branch: &str) {
        let res = async {
            let project = self.project(p).await?;
            let tip = self.archivable(&project, branch, None, true).await?;
            db::archive::set(&self.state.db, p, branch, tip.as_deref(), now_ms()).await?;
            ApiResult::Ok(())
        }
        .await;
        match res {
            Ok(()) => {}
            Err(e) => {
                self.notice_project(
                    p,
                    NoticeLevel::Warn,
                    format!(
                        "{branch} was merged, but not archived: {}",
                        super::merge::said(e)
                    ),
                )
                .await
            }
        }
    }

    /// Whether the branch may be archived now (for `unarchive` only that it exists); its tip.
    /// `by`: the chat that asks, whose own claim on the branch doesn't count against it.
    async fn archivable(
        &self,
        p: &turnout_protocol::model::Project,
        branch: &str,
        by: Option<&Block>,
        archived: bool,
    ) -> ApiResult<Option<String>> {
        let db = &self.state.db;
        let tip = self.state.repos.tip(p.id, branch).await?;
        if tip.is_none() {
            return Err(ApiErr::NotFound(format!("there is no branch {branch}")));
        }
        if !archived {
            return Ok(tip);
        }
        if branch == p.default_branch {
            return Err(ApiErr::Conflict(format!(
                "{branch} is the default branch; it can't be archived"
            )));
        }
        let me = by.map(|b| b.id);
        if by.is_some_and(|b| b.branch == branch) {
            return Err(ApiErr::Conflict(format!(
                "you are working on {branch}; switch to another branch first"
            )));
        }
        for hold in db::leases::users_of_branch(db, p.id, branch).await? {
            if Some(hold.block_id) != me {
                let title = self.block(hold.block_id).await?.title;
                return Err(ApiErr::Conflict(format!(
                    "\"{title}\" is working on {branch}"
                )));
            }
        }
        for b in db::blocks::list_for_branch(db, p.id, branch).await? {
            if Some(b.id) != me && is_busy(b.status) {
                return Err(ApiErr::Conflict(format!(
                    "\"{}\" is working on {branch}",
                    b.title
                )));
            }
        }
        if db::merges::into(db, p.id, branch).await?.is_some() {
            return Err(ApiErr::Conflict(format!(
                "something is being brought into {branch} and that isn't finished"
            )));
        }
        if db::edits::on(db, p.id, branch).await?.is_some() {
            return Err(ApiErr::Conflict(format!(
                "the user is editing {branch} by hand"
            )));
        }
        if let Some((_, m)) = db::leases::latest_snapshot(db, p.id, branch).await?
            && (!m.files.is_empty() || !m.deleted.is_empty() || m.unfinished.is_some())
        {
            return Err(ApiErr::Conflict(format!(
                "{branch} has uncommitted work; commit it first"
            )));
        }
        Ok(tip)
    }

    /// Work starts on `branch` again: it is not archived any more.
    pub(super) async fn wake_branch(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        if db::archive::clear(&self.state.db, p, branch).await? {
            branches::changed(&self.state, p);
        }
        Ok(())
    }
}
