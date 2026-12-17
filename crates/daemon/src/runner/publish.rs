//! Branches that appear in a worktree without Turnout (`git checkout -b`, `git branch`,
//! commits on them) are offered to the Hub.
//!
//! They are pushed to `refs/turnout/incoming/<node>/<branch>`; the Hub decides (new branch or
//! fast-forward, never overwriting, see `hub/src/branches.rs`). Branches that have a
//! workspace of their own on this node are left to [`CasSync`], which is fenced by leases.
//!
//! What was offered or already there is remembered per repository, so that a branch that was
//! deleted on the Hub doesn't come back.
//!
//! When `refs/remotes/origin/*` moves (an agent pushed to the real origin, or fetched from it),
//! the Hub is told, so that it fetches origin too ([`DaemonEvent::OriginMoved`]).

use super::cas_sync::{CasSync, Watch, debounce_loop};
use super::git::{git, git_ok};
use super::workspace::{ANCHOR_UNBORN, TURNOUT_REMOTE};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::{ids::ProjectId, rpc::DaemonEvent};

/// `.git` shared by all worktrees of a repository.
pub(super) async fn common_dir(worktree: &Path) -> anyhow::Result<PathBuf> {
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
        self.publish_tags(project_id, worktree, &common).await
    }

    /// Tags made in the repository since Turnout first looked at it go to the Hub, with their
    /// commits. Those it had from the start came from origin. One the Hub has already is kept.
    async fn publish_tags(
        &self,
        project_id: ProjectId,
        worktree: &Path,
        common: &str,
    ) -> anyhow::Result<()> {
        let refs = git(
            worktree,
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/tags/",
            ],
        )
        .await?;
        let tags: BTreeMap<String, String> = refs
            .lines()
            .filter_map(|l| l.split_once(" refs/tags/"))
            .map(|(sha, t)| (t.to_owned(), sha.to_owned()))
            .collect();
        let key = format!("tags_seen:{project_id}:{common}");
        let seen: Option<BTreeMap<String, String>> = self
            .cache
            .meta_get(&key)
            .await?
            .and_then(|s| serde_json::from_str(&s).ok());
        if let Some(seen) = &seen {
            let news: Vec<String> = tags
                .iter()
                .filter(|(t, sha)| seen.get(*t) != Some(sha))
                .map(|(t, _)| format!("refs/tags/{t}:refs/tags/{t}"))
                .collect();
            if !news.is_empty() {
                let mut args = vec!["push", "--quiet", "--no-verify", TURNOUT_REMOTE];
                args.extend(news.iter().map(String::as_str));
                // Rejected ones (the Hub has that tag elsewhere) stay here.
                if let Err(e) = git(worktree, &args).await {
                    tracing::info!(error = %e, "some tags were not taken by the hub");
                }
            }
        }
        if seen.as_ref() != Some(&tags) {
            self.cache
                .meta_set(&key, &serde_json::to_string(&tags)?)
                .await?;
        }
        Ok(())
    }

    /// First look at a repository: only commits that exist nowhere else are news.
    async fn never_synced(
        &self,
        project_id: ProjectId,
        worktree: &Path,
        branch: &str,
        sha: &str,
    ) -> anyhow::Result<bool> {
        if self.last_push(project_id, branch).await?.as_deref() == Some(sha) {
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
        let (origin_tx, origin_rx) = mpsc::unbounded_channel::<()>();
        let origin = common.join("refs/remotes/origin");
        let to_origin = origin.clone();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res
                    && !matches!(ev.kind, notify::EventKind::Access(_))
                {
                    let _ = match ev.paths.iter().any(|p| p.starts_with(&to_origin)) {
                        true => origin_tx.send(()),
                        false => tx.send(()),
                    };
                }
            })?;
        let heads = common.join("refs/heads");
        notify::Watcher::watch(&mut watcher, &heads, notify::RecursiveMode::Recursive)?;
        // Made by the first push or fetch otherwise, which would go unnoticed.
        std::fs::create_dir_all(&origin)?;
        notify::Watcher::watch(&mut watcher, &origin, notify::RecursiveMode::Recursive)?;
        let cancel = CancellationToken::new();
        let link = self.link.clone();
        tokio::spawn(debounce_loop(
            origin_rx,
            self.debounce,
            cancel.clone(),
            move || {
                let link = link.clone();
                async move { link.emit(DaemonEvent::OriginMoved { project_id }).await }
            },
        ));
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
                    // Manual sync: offered when the user presses Sync.
                    if this.is_manual() {
                        return;
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub_client::HubLink;
    use crate::local_cache::LocalCache;
    use std::time::Duration;
    use turnout_cas::store::BlobStore;

    /// A push to the real origin (or a fetch) moves `refs/remotes/origin/*`; the Hub hears of it.
    #[tokio::test]
    async fn origin_moving_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        git(
            tmp.path(),
            &["init", "-q", "-b", "main", repo.to_str().unwrap()],
        )
        .await
        .unwrap();
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        let args: Vec<&str> = commit
            .iter()
            .copied()
            .chain(["commit", "-q", "--allow-empty", "-m", "x"])
            .collect();
        git(&repo, &args).await.unwrap();
        let cache = LocalCache::in_memory().await.unwrap();
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let cas = Arc::new(CasSync::new(
            store,
            HubLink::new(cache.clone()),
            cache.clone(),
            Duration::from_millis(50),
        ));
        let p = ProjectId::new();
        cas.watch_branches(p, &repo).await.unwrap();

        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])
            .await
            .unwrap();
        for _ in 0..100 {
            let rows = cache.outbox_pending(50).await.unwrap();
            let moved = rows
                .iter()
                .filter_map(|r| r.event().ok())
                .any(|e| matches!(e, DaemonEvent::OriginMoved { project_id } if project_id == p));
            if moved {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("OriginMoved was never sent");
    }
}
