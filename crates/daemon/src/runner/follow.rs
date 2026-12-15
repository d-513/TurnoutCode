//! A folder follows its branch on the Hub: forward (merged into there), or to a rewritten one
//! (rebased there to bring in origin's commits, or moved onto where its parent went). A rewrite is
//! only followed when the folder has nothing the Hub hasn't had: its branch is exactly what this
//! node pushed last, and nothing is uncommitted.

use super::cas_sync::{CasSync, last_push_key};
use super::git::{current_branch, git, git_ok, is_clean};
use super::workspace::{TURNOUT_REMOTE, fast_forward};
use std::path::Path;
use turnout_protocol::ids::ProjectId;

impl CasSync {
    /// Move `branch` in `worktree` to `commit`, which the folder has fetched.
    pub async fn follow(
        &self,
        project_id: ProjectId,
        worktree: &Path,
        branch: &str,
        commit: &str,
    ) -> anyhow::Result<()> {
        let local = format!("refs/heads/{branch}");
        let ours = git(worktree, &["rev-parse", "--verify", &local]).await?;
        if ours == commit || git_ok(worktree, &["merge-base", "--is-ancestor", commit, &ours]).await
        {
            return Ok(());
        }
        if git_ok(worktree, &["merge-base", "--is-ancestor", &ours, commit]).await {
            return fast_forward(worktree, branch, commit).await;
        }
        let key = last_push_key(project_id, branch);
        anyhow::ensure!(
            self.cache.meta_get(&key).await?.as_deref() == Some(ours.as_str()),
            "the folder has commits on {branch} that the Hub doesn't"
        );
        if current_branch(worktree).await.as_deref() == Some(branch) {
            anyhow::ensure!(
                is_clean(worktree).await?,
                "the folder of {branch} has uncommitted changes"
            );
            git(worktree, &["reset", "--quiet", "--keep", commit]).await?;
        } else {
            git(worktree, &["update-ref", &local, commit, &ours]).await?;
        }
        self.cache.meta_set(&key, commit).await?;
        tracing::info!(%branch, from = %ours, to = %commit, "followed the Hub's rewritten branch");
        Ok(())
    }

    /// Before a chat: bring the folder to the Hub's branch if it is behind or was rewritten there.
    /// Git keeps local changes and refuses if they overlap; then the folder stays as it is.
    pub async fn catch_up(&self, project_id: ProjectId, worktree: &Path, branch: &str) {
        if let Err(e) = git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE]).await {
            tracing::debug!(error = %e, "fetch before catching up failed");
            return;
        }
        let remote = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
        let Ok(theirs) = git(worktree, &["rev-parse", "--verify", &remote]).await else {
            return;
        };
        if let Err(e) = self.follow(project_id, worktree, branch, &theirs).await {
            tracing::warn!(%branch, error = %e, "the folder can't catch up with the Hub");
        }
    }
}
