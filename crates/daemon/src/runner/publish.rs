//! Branches that appear in a worktree without Turnout (`git checkout -b`, `git branch`,
//! commits on them) are offered to the Hub.
//!
//! They are pushed to `refs/turnout/incoming/<node>/<branch>`; the Hub decides (new branch or
//! fast-forward, never overwriting, see `hub/src/branches.rs`). Branches that have a
//! workspace of their own on this node are left to [`CasSync`], which is fenced by leases.
//!
//! What was offered or already there is remembered per repository, so that a branch that was
//! deleted on the Hub doesn't come back, and neither do the old branches of a checkout that
//! was the user's before Turnout used it.

use super::cas_sync::{CasSync, Watch, debounce_loop};
use super::git::{git, git_ok};
use super::workspace::{ANCHOR_UNBORN, TURNOUT_REMOTE};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::ids::ProjectId;

/// `.git` shared by all worktrees of a repository.
async fn common_dir(worktree: &Path) -> anyhow::Result<PathBuf> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    Ok(PathBuf::from(git(worktree, &args).await?))
}

impl CasSync {
    /// Offer new and moved branches of `worktree`'s repository to the Hub. Does nothing while
    /// offline; they are picked up later.
    pub async fn publish_branches(
        &self,
        project_id: ProjectId,
        worktree: &Path,
    ) -> anyhow::Result<()> {
        let Some(node) = self.cache.node_id().await? else {
            return Ok(());
        };
        if !self.link.is_online() {
            return Ok(());
        }
        let common = common_dir(worktree).await?.display().to_string();
        let lock = self.lock_for(&(project_id, format!("publish:{common}")));
        let _g = lock.lock().await;

        let refs = git(
            worktree,
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/heads/",
            ],
        )
        .await?;
        let local: BTreeMap<String, String> = refs
            .lines()
            .filter_map(|l| l.split_once(" refs/heads/"))
            .map(|(sha, b)| (b.to_owned(), sha.to_owned()))
            .collect();
        let key = format!("git_seen:{project_id}:{common}");
        let seen: Option<BTreeMap<String, String>> = self
            .cache
            .meta_get(&key)
            .await?
            .and_then(|s| serde_json::from_str(&s).ok());
        let workspaces = self.cache.workspaces().await?;
        let own: BTreeSet<&str> = workspaces
            .iter()
            .filter(|w| w.project_id == project_id)
            .map(|w| w.branch.as_str())
            .chain([ANCHOR_UNBORN])
            .collect();

        let mut news = Vec::new();
        for (b, sha) in &local {
            if own.contains(b.as_str()) || seen.as_ref().and_then(|s| s.get(b)) == Some(sha) {
                continue;
            }
            let offer = match &seen {
                Some(_) => {
                    let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{b}");
                    !git_ok(worktree, &["merge-base", "--is-ancestor", sha, &theirs]).await
                }
                None => self.never_synced(project_id, worktree, b, sha).await?,
            };
            if offer {
                news.push(b);
            }
        }
        if !news.is_empty() {
            let mut args = vec!["push", "--quiet", "--no-verify", TURNOUT_REMOTE];
            let specs: Vec<String> = news
                .iter()
                .map(|b| format!("+refs/heads/{b}:refs/turnout/incoming/{node}/{b}"))
                .collect();
            args.extend(specs.iter().map(String::as_str));
            git(worktree, &args).await?;
            tracing::info!(branches = ?news, "offered branches to the hub");
        }
        if seen.as_ref() != Some(&local) {
            self.cache
                .meta_set(&key, &serde_json::to_string(&local)?)
                .await?;
        }
        Ok(())
    }

    /// First look at a repository: only commits that exist nowhere else are news, and only in
    /// a clone that Turnout made.
    async fn never_synced(
        &self,
        project_id: ProjectId,
        worktree: &Path,
        branch: &str,
        sha: &str,
    ) -> anyhow::Result<bool> {
        let origin = git(worktree, &["remote", "get-url", "origin"]).await;
        let ours = origin.is_err() || origin.is_ok_and(|u| u.contains("/git/"));
        if !ours || self.last_push(project_id, branch).await?.as_deref() == Some(sha) {
            return Ok(false);
        }
        let args = ["rev-list", "--max-count=1", sha, "--not", "--remotes"];
        Ok(!git(worktree, &args).await?.is_empty())
    }

    /// Publish whenever a branch of `worktree`'s repository changes.
    pub async fn watch_branches(
        self: &Arc<Self>,
        project_id: ProjectId,
        worktree: &Path,
    ) -> anyhow::Result<()> {
        let common = common_dir(worktree).await?;
        let mut watchers = self.ref_watchers.lock().unwrap();
        if watchers.contains_key(&common) {
            return Ok(());
        }
        let (tx, rx) = mpsc::unbounded_channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res
                    && !matches!(ev.kind, notify::EventKind::Access(_))
                {
                    let _ = tx.send(());
                }
            })?;
        let heads = common.join("refs/heads");
        notify::Watcher::watch(&mut watcher, &heads, notify::RecursiveMode::Recursive)?;
        let cancel = CancellationToken::new();
        // Any worktree of the repository would do; the anchor outlives them.
        let dir = common.clone();
        let this = Arc::downgrade(self);
        tokio::spawn(debounce_loop(
            rx,
            self.debounce,
            cancel.clone(),
            move || {
                let (this, dir) = (this.clone(), dir.clone());
                async move {
                    let Some(this) = this.upgrade() else { return };
                    if let Err(e) = this.publish_branches(project_id, &dir).await {
                        tracing::warn!(error = %e, "publishing branches failed");
                    }
                }
            },
        ));
        watchers.insert(
            common,
            Watch {
                _watcher: watcher,
                cancel,
            },
        );
        Ok(())
    }
}
