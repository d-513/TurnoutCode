//! Committing a branch from anywhere: now, or after the turn of the agent that works there; with a
//! message an agent suggests.
//!
//! A commit asked for while an agent works waits in `pending_commits`. Every scheduling pass looks
//! at them first: once nobody works on the branch it is held like an edit session (so that chats
//! waiting for the branch start only after it), and the commit is made in the background, because
//! a pass may run while a node waits for the Hub to take note of its turn's end.

use super::{Scheduler, edit::For, ops::validate_branch};
use crate::{
    api::projects,
    branches, code,
    db::{self, edits::EditRow},
    edit,
    error::{ApiErr, ApiResult},
    settings,
};
use std::time::Duration;
use turnout_protocol::{
    api::{
        CodeQuery, CommitInfo, CommitOutcome, CommitRequest, CommitSuggestion, FileStatus,
        PendingCommit,
    },
    commit_message,
    events::NoticeLevel,
    ids::ProjectId,
    model::{HarnessKind, Node},
    now_ms,
    rpc::{DaemonResponse, HubRequest},
};

/// Longest commit message.
const MAX_MESSAGE: usize = 64 * 1024;
/// The node gives up on its agent after 20 s.
const SUGGEST_TIMEOUT: Duration = Duration::from_secs(30);

fn message(m: &str) -> ApiResult<String> {
    let m = m.trim();
    if m.is_empty() || m.len() > MAX_MESSAGE || m.contains('\0') {
        return Err(ApiErr::BadRequest("a commit needs a message".into()));
    }
    Ok(m.to_owned())
}

impl Scheduler {
    /// `POST code/commit`.
    pub async fn commit_code(&self, p: ProjectId, req: CommitRequest) -> ApiResult<CommitOutcome> {
        let branch = req.branch.as_str();
        validate_branch(branch)?;
        let message = message(&req.message)?;
        if !self.bring_here(p, branch).await? {
            return Err(ApiErr::NotFound(format!("branch {branch}")));
        }
        {
            // Under the lock that a turn's end is noted under: either it has ended, or the
            // scheduling pass after it sees this.
            let _g = self.lock.lock().await;
            if edit::working(&self.state, p, branch).await?.is_some() {
                let pending = PendingCommit {
                    message,
                    push: req.push,
                    queued_at: now_ms(),
                };
                db::commits::put(&self.state.db, p, branch, &pending).await?;
                branches::changed(&self.state, p);
                return Ok(CommitOutcome::Queued { pending });
            }
        }
        let _merging = self.merge_lock.lock().await;
        let before = self.tip(p, branch).await?;
        self.commit_held(p, branch, &message, For::User).await?;
        let commit = self.committed(p, branch, before).await?;
        drop(_merging);
        // A merge that a Reconcile step was waiting for may be finished by this.
        if let Err(e) = self.notice_finished_steps().await {
            tracing::warn!(error = %e, "noticing finished steps");
        }
        let push_error = match req.push {
            true => self.push(p, branch).await.err().map(|e| e.to_string()),
            false => None,
        };
        Ok(CommitOutcome::Committed { commit, push_error })
    }

    /// `DELETE code/commit?branch`. Too late once the commit has begun.
    pub async fn cancel_commit(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        let _g = self.lock.lock().await;
        if db::commits::delete(&self.state.db, p, branch).await? {
            branches::changed(&self.state, p);
        }
        Ok(())
    }

    async fn tip(&self, p: ProjectId, branch: &str) -> ApiResult<Option<String>> {
        Ok(self
            .state
            .repos
            .rev_parse(p, &format!("refs/heads/{branch}"))
            .await?)
    }

    /// The new commit, as the Hub has it (not as the node says).
    async fn committed(
        &self,
        p: ProjectId,
        branch: &str,
        before: Option<String>,
    ) -> ApiResult<CommitInfo> {
        if self.tip(p, branch).await? == before {
            return Err(ApiErr::Conflict(format!(
                "There is nothing to commit on {branch}."
            )));
        }
        branches::changed(&self.state, p);
        let q = CodeQuery {
            branch: Some(branch.to_owned()),
            limit: Some(1),
            ..Default::default()
        };
        let commit = code::commits(&self.state, p, &q).await?.pop();
        commit.ok_or_else(|| ApiErr::NotFound(format!("branch {branch}")))
    }

    /// The same as the user's `POST branches/push`.
    async fn push(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        projects::push_branch(&self.state, p, branch)
            .await
            .map(|_| ())
    }

    /// Start the queued commits whose branch nobody works on any more. Part of every scheduling
    /// pass, before chats that wait for a branch are given it.
    pub(super) async fn start_pending_commits(&self) -> ApiResult<()> {
        let db = &self.state.db;
        for row in db::commits::list(db).await? {
            let (p, branch) = (row.project_id, row.branch.as_str());
            if edit::working(&self.state, p, branch).await?.is_some() {
                continue;
            }
            if let Err(e) = self.usable(p, branch).await {
                db::commits::delete(db, p, branch).await?;
                branches::changed(&self.state, p);
                self.notice_project(p, NoticeLevel::Error, format!("Not committed: {e}"))
                    .await;
                continue;
            }
            // Offline, or moving: later.
            let Ok((s, new)) = self.hold_for_edit(p, branch, For::User).await else {
                continue;
            };
            // Somebody edits it by hand: once they are done.
            if !new {
                continue;
            }
            db::commits::delete(db, p, branch).await?;
            let me = self.clone();
            tokio::spawn(async move { me.make_pending(s, row.commit).await });
        }
        Ok(())
    }

    async fn make_pending(&self, s: EditRow, c: PendingCommit) {
        let (p, branch) = (s.project_id, s.branch.clone());
        let made = async {
            let _merging = self.merge_lock.lock().await;
            let writing = self.writing(p, &branch);
            let _one = writing.lock().await;
            let before = self.tip(p, &branch).await?;
            let res = self.commit_on(&s, &c.message).await;
            self.end_edit(&s).await?;
            res?;
            self.committed(p, &branch, before).await
        };
        let commit = match made.await {
            Ok(commit) => commit,
            Err(e) => {
                branches::changed(&self.state, p);
                return self
                    .notice_project(
                        p,
                        NoticeLevel::Error,
                        format!("Not committed on {branch}: {e}"),
                    )
                    .await;
            }
        };
        let short = &commit.sha[..commit.sha.len().min(7)];
        if c.push
            && let Err(e) = self.push(p, &branch).await
        {
            return self
                .notice_project(
                    p,
                    NoticeLevel::Error,
                    format!("Committed {short} on {branch}, but pushing failed: {e}"),
                )
                .await;
        }
        let pushed = if c.push { " and pushed" } else { "" };
        self.notice_project(
            p,
            NoticeLevel::Info,
            format!("Committed {short} on {branch}{pushed}"),
        )
        .await;
    }

    /// `POST code/commit/suggest`: by an agent on the node that has the branch, else made from the
    /// changed files.
    pub async fn suggest_commit(&self, p: ProjectId, branch: &str) -> ApiResult<CommitSuggestion> {
        validate_branch(branch)?;
        if let Some(n) = edit::holder(&self.state, p, branch).await?
            && edit::is_up(&n)
        {
            let chosen = settings::helper_agent(&self.state).await;
            let harness = self.writer(p, branch, &n, chosen.harness).await?;
            // A model belongs to the agent it was chosen for.
            let model = chosen.model.filter(|_| harness == chosen.harness);
            let req = HubRequest::SuggestCommitMessage {
                project_id: p,
                branch: branch.to_owned(),
                harness,
                model,
                effort: chosen.effort,
                setup: match harness {
                    Some(h) => Some(turnout_protocol::rpc::Json(
                        self.agent_setup(&n, p, h).await?,
                    )),
                    None => None,
                },
            };
            match tokio::time::timeout(SUGGEST_TIMEOUT, self.dispatch.request(n.id, req)).await {
                Ok(Ok(DaemonResponse::CommitMessage(s))) => return Ok(s),
                Ok(Ok(_)) => {
                    tracing::warn!(node = %n.name, "unexpected answer to a commit message")
                }
                Ok(Err(e)) => {
                    tracing::warn!(node = %n.name, error = %e.message, "no commit message")
                }
                Err(_) => tracing::warn!(node = %n.name, "no commit message in time"),
            }
        }
        self.plain_message(p, branch).await
    }

    /// The agent chosen in Settings, if `n` has it; else the agent of the branch's latest chat, if
    /// `n` has it; else the first one `n` has.
    pub(super) async fn writer(
        &self,
        p: ProjectId,
        branch: &str,
        n: &Node,
        chosen: Option<HarnessKind>,
    ) -> ApiResult<Option<HarnessKind>> {
        let has: &[HarnessKind] = match &n.capabilities.runner {
            Some(r) => &r.harnesses,
            None => &[],
        };
        if let Some(h) = chosen.filter(|h| has.contains(h)) {
            return Ok(Some(h));
        }
        let chats = db::blocks::list_for_branch(&self.state.db, p, branch).await?;
        let last = chats.iter().max_by_key(|b| b.created_at).map(|b| b.harness);
        Ok(last
            .filter(|h| has.contains(h))
            .or_else(|| has.first().copied()))
    }

    /// From what the Hub has of the branch.
    async fn plain_message(&self, p: ProjectId, branch: &str) -> ApiResult<CommitSuggestion> {
        let mut q = CodeQuery {
            branch: Some(branch.to_owned()),
            ..Default::default()
        };
        let diff = code::diff(&self.state, p, &q).await?;
        let files: Vec<(String, FileStatus)> =
            diff.files.into_iter().map(|f| (f.path, f.status)).collect();
        q.limit = Some(commit_message::RECENT as u32);
        let subjects: Vec<String> = code::commits(&self.state, p, &q)
            .await?
            .into_iter()
            .map(|c| c.subject)
            .collect();
        let cfg = crate::apps::repo_config(&self.state, p, branch).await;
        let style = cfg.unwrap_or_default().commit.style;
        Ok(CommitSuggestion {
            message: commit_message::fallback(&files, &subjects, style),
            agent: None,
            groups: vec![],
        })
    }
}
