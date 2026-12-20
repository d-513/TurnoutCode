//! Debounced CAS sync (after ACP turn / save / manual): `turnout_cas::snapshot` ->
//! `MissingBlobs` -> `BlobPut` streams -> `CommitCasSnapshot` (fenced by `lease_epoch`);
//! hydration on target node via `turnout_cas::hydrate`. Uses `notify`. OWNER: W4.
//!
//! Sync flow for `(project, branch)` (serialized per key):
//! 1. snapshot the worktree into the local blob store with `seq = latest_seq + 1`;
//! 2. skip if identical to the last synced manifest (ignoring `seq`);
//! 3. online: push `<branch>` (so `base_commit` exists on the Hub; if the worktree was
//!    switched away from it, `HEAD` goes to `refs/turnout/worktree/<branch>`) and what an
//!    unfinished merge needs ([`Kept`]), upload missing blobs, `CommitCasSnapshot`.
//!    `stale_epoch` -> lease revoked;
//! 4. offline: record locally (`local_leases.offline = 1`) for reconnect reconciliation.

use super::git::{current_branch, git, git_ok, head_commit};
use super::workspace::{TURNOUT_REMOTE, read_repo_config};
use crate::hub_client::{HubLink, HubOffline, is_stale_epoch};
use crate::local_cache::{LocalCache, LocalLease};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_cas::BlobStore;
use turnout_protocol::{
    cas::{BlobHash, CasManifest, Kept, UNFINISHED_REFS},
    framing::read_frame,
    ids::ProjectId,
    rpc::{BlobAck, DaemonRequest, HubResponse, ReconcileOutcome, StreamHeader},
    sync::{SyncPhase, SyncProgress},
};

pub(super) type Key = (ProjectId, String);

pub(super) fn last_manifest_key(p: ProjectId, branch: &str) -> String {
    format!("cas_last:{p}:{branch}")
}
pub(super) fn restored_key(p: ProjectId, branch: &str) -> String {
    format!("cas_restored:{p}:{branch}")
}
pub(super) fn last_push_key(p: ProjectId, branch: &str) -> String {
    format!("git_last_push:{p}:{branch}")
}

pub(super) fn offline_ref(branch: &str) -> String {
    format!("refs/turnout/offline/{branch}")
}

/// Same state of the worktree (ignores `seq`).
pub fn same_tree(a: &CasManifest, b: &CasManifest) -> bool {
    let CasManifest {
        seq: _,
        branch,
        base_commit,
        files,
        deleted,
        env_files,
        modes,
        unfinished,
    } = a;
    *branch == b.branch
        && *base_commit == b.base_commit
        && *files == b.files
        && *deleted == b.deleted
        && *env_files == b.env_files
        && *modes == b.modes
        && *unfinished == b.unfinished
}

#[derive(Debug, Clone, PartialEq)]
pub enum SyncOutcome {
    /// Nothing changed since the last sync; current seq.
    Unchanged(i64),
    /// Committed to the Hub at this seq.
    Committed(i64),
    /// Hub unreachable: recorded locally at this seq.
    Offline(i64),
}

impl SyncOutcome {
    pub fn seq(&self) -> i64 {
        match self {
            SyncOutcome::Unchanged(s) | SyncOutcome::Committed(s) | SyncOutcome::Offline(s) => *s,
        }
    }
}

/// Lease fenced by the Hub (Force Unlock happened).
#[derive(Debug, thiserror::Error)]
#[error("lease for {branch} was revoked (stale epoch)")]
pub struct LeaseRevoked {
    pub branch: String,
}

pub(super) struct Watch {
    // Dropping the watcher stops OS notifications.
    pub(super) _watcher: notify::RecommendedWatcher,
    pub(super) cancel: CancellationToken,
}

pub struct CasSync {
    pub(super) store: BlobStore,
    pub(super) link: HubLink,
    pub(super) cache: LocalCache,
    pub(super) debounce: Duration,
    watchers: Mutex<HashMap<Key, Watch>>,
    /// Per repository, see [`super::publish`].
    pub(super) ref_watchers: Mutex<HashMap<PathBuf, Watch>>,
    locks: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
    /// See [`super::sync_state`].
    pub(super) manual: std::sync::atomic::AtomicBool,
    pub(super) slots: Mutex<HashMap<Key, super::sync_state::Slot>>,
    /// Folders that are watched.
    pub(super) roots: Mutex<HashMap<Key, PathBuf>>,
}

impl CasSync {
    pub fn new(store: BlobStore, link: HubLink, cache: LocalCache, debounce: Duration) -> Self {
        Self {
            store,
            link,
            cache,
            debounce,
            watchers: Default::default(),
            ref_watchers: Default::default(),
            locks: Default::default(),
            manual: Default::default(),
            slots: Default::default(),
            roots: Default::default(),
        }
    }

    pub fn store(&self) -> &BlobStore {
        &self.store
    }

    pub(super) fn lock_for(&self, key: &Key) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_default()
            .clone()
    }

    /// Record that this node holds `(project, branch)` at `lease_epoch`.
    pub async fn hold_lease(
        &self,
        project_id: ProjectId,
        branch: &str,
        lease_epoch: i64,
        latest_seq: i64,
    ) -> anyhow::Result<()> {
        let prev = self.cache.lease(project_id, branch).await?;
        let lease = match prev {
            Some(mut l) if l.lease_epoch == lease_epoch => {
                l.latest_seq = l.latest_seq.max(latest_seq);
                l
            }
            _ => LocalLease {
                project_id,
                branch: branch.to_owned(),
                lease_epoch,
                base_epoch: lease_epoch,
                base_seq: latest_seq,
                latest_seq,
                base_commit: None,
                offline: false,
            },
        };
        self.cache.upsert_lease(&lease).await
    }

    /// Snapshot + upload + commit now, reporting what is going on ([`super::sync_state`]).
    pub async fn sync_now(
        &self,
        project_id: ProjectId,
        branch: &str,
        worktree: &Path,
    ) -> anyhow::Result<SyncOutcome> {
        let key = (project_id, branch.to_owned());
        let lock = self.lock_for(&key);
        let _g = lock.lock().await;
        let res = self.sync_locked(&key, worktree).await;
        if let Err(e) = &res {
            self.report_failed(&key, format!("{e:#}")).await;
        }
        res
    }

    async fn sync_locked(&self, key: &Key, worktree: &Path) -> anyhow::Result<SyncOutcome> {
        let (project_id, branch) = (key.0, key.1.as_str());
        self.report_phase(key, SyncPhase::Snapshot).await;

        let mut lease = self
            .cache
            .lease(project_id, branch)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no local lease for {branch}"))?;
        let cfg = read_repo_config(worktree).await.unwrap_or_default();
        let seq = lease.latest_seq + 1;
        let snap =
            turnout_cas::snapshot::snapshot_worktree(worktree, &self.store, branch, seq, &cfg)
                .await?;
        let mkey = last_manifest_key(project_id, branch);
        let last = self.last_manifest(project_id, branch).await?;
        let unchanged = last.as_ref().is_some_and(|l| same_tree(l, &snap.manifest));
        self.report_unsynced(key, worktree, &snap.manifest, lease.offline)
            .await?;
        if unchanged && !lease.offline {
            // Commits (a pushed branch that moved) are not part of the manifest's sameness.
            self.push_branch_tracked(key, worktree).await?;
            self.report_synced(key, Some(SyncProgress::at(SyncPhase::Done)))
                .await;
            return Ok(SyncOutcome::Unchanged(lease.latest_seq));
        }

        if self.link.is_online() && !lease.offline {
            match self
                .commit_online(project_id, &lease, worktree, &snap.manifest)
                .await
            {
                Ok(committed) => {
                    lease.latest_seq = committed;
                    lease.base_seq = committed;
                    lease.base_epoch = lease.lease_epoch;
                    lease.base_commit = Some(snap.manifest.base_commit.clone());
                    self.cache.upsert_lease(&lease).await?;
                    let mut m = snap.manifest.clone();
                    m.seq = committed;
                    self.cache
                        .meta_set(&mkey, &serde_json::to_string(&m)?)
                        .await?;
                    self.report_synced(key, Some(SyncProgress::at(SyncPhase::Done)))
                        .await;
                    return Ok(SyncOutcome::Committed(committed));
                }
                Err(e) if is_stale_epoch(&e) => {
                    self.revoke(project_id, branch).await?;
                    return Err(LeaseRevoked {
                        branch: branch.to_owned(),
                    }
                    .into());
                }
                Err(e) if e.is::<HubOffline>() => {
                    tracing::info!(%branch, "hub went offline during sync; recording locally");
                }
                Err(e) => return Err(e),
            }
        }
        if unchanged {
            self.report_unsynced(key, worktree, &snap.manifest, true)
                .await?;
            self.report(key, true, |s| s.progress = None).await;
            return Ok(SyncOutcome::Unchanged(lease.latest_seq));
        }
        // Offline: keep base_* (last synced point), bump latest_seq.
        lease.offline = true;
        lease.latest_seq = seq;
        self.cache.upsert_lease(&lease).await?;
        self.cache
            .meta_set(&mkey, &serde_json::to_string(&snap.manifest)?)
            .await?;
        self.report_unsynced(key, worktree, &snap.manifest, true)
            .await?;
        self.report(key, true, |s| s.progress = None).await;
        Ok(SyncOutcome::Offline(seq))
    }

    async fn commit_online(
        &self,
        project_id: ProjectId,
        lease: &LocalLease,
        worktree: &Path,
        manifest: &CasManifest,
    ) -> anyhow::Result<i64> {
        let key = (project_id, lease.branch.clone());
        self.push_branch_tracked(&key, worktree).await?;
        push_unfinished(worktree, manifest).await?;
        let hashes: Vec<BlobHash> = manifest.blob_hashes().into_iter().cloned().collect();
        self.upload_tracked(&key, &hashes).await?;
        self.report_phase(&key, SyncPhase::Committing).await;
        match self
            .link
            .request(DaemonRequest::CommitCasSnapshot {
                project_id,
                lease_epoch: lease.lease_epoch,
                manifest: manifest.clone(),
            })
            .await?
        {
            HubResponse::CasCommitted { seq } => Ok(seq),
            other => anyhow::bail!("unexpected CommitCasSnapshot response: {other:?}"),
        }
    }

    async fn push_branch_tracked(&self, key: &Key, worktree: &Path) -> anyhow::Result<()> {
        self.report_phase(key, SyncPhase::Pushing).await;
        self.push_branch(key.0, &key.1, worktree).await?;
        self.report(key, true, |s| s.unpushed_commits = 0).await;
        Ok(())
    }

    /// [`Self::upload_missing`] with progress.
    async fn upload_tracked(&self, key: &Key, hashes: &[BlobHash]) -> anyhow::Result<()> {
        if hashes.is_empty() || !self.link.is_online() {
            return Ok(());
        }
        let missing = match self
            .link
            .request(DaemonRequest::MissingBlobs {
                hashes: hashes.to_vec(),
            })
            .await?
        {
            HubResponse::MissingBlobs(m) => m,
            other => anyhow::bail!("unexpected MissingBlobs response: {other:?}"),
        };
        let mut sizes = Vec::with_capacity(missing.len());
        for h in &missing {
            let size = tokio::fs::metadata(self.store.blob_path(h))
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            sizes.push(size);
        }
        let (blobs, bytes) = (missing.len() as u64, sizes.iter().sum::<u64>());
        self.report(key, true, |s| {
            let mut p = SyncProgress::at(SyncPhase::Uploading);
            p.blobs_total = blobs;
            p.bytes_total = bytes;
            s.progress = Some(p);
        })
        .await;
        for (h, size) in missing.iter().zip(sizes) {
            upload_blob(&self.link, &self.store, h).await?;
            self.report(key, false, |s| {
                if let Some(p) = &mut s.progress {
                    p.blobs_done += 1;
                    p.bytes_done += size;
                }
            })
            .await;
        }
        // The last piece is not throttled away.
        self.report(key, true, |_| {}).await;
        Ok(())
    }

    /// What was synced last, or recorded while offline.
    pub(super) async fn last_manifest(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<CasManifest>> {
        let key = last_manifest_key(project_id, branch);
        let json = self.cache.meta_get(&key).await?;
        Ok(json.and_then(|s| serde_json::from_str(&s).ok()))
    }

    /// Commit this node last pushed to `branch`.
    pub(super) async fn last_push(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<String>> {
        self.cache
            .meta_get(&last_push_key(project_id, branch))
            .await
    }

    /// Push `branch` to the Hub if it moved since the last push. Only what is on the branch:
    /// an agent may have switched its worktree to something else.
    pub async fn push_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        worktree: &Path,
    ) -> anyhow::Result<()> {
        if git(worktree, &["remote", "get-url", TURNOUT_REMOTE])
            .await
            .is_err()
        {
            return Ok(());
        }
        let head = head_commit(worktree).await?;
        if head.is_empty() {
            // Unborn HEAD: no commits to push yet (dirty files travel via CAS).
            return Ok(());
        }
        let local = format!("refs/heads/{branch}");
        let head = if current_branch(worktree).await.as_deref() == Some(branch) {
            head
        } else {
            self.push_other_head(project_id, branch, worktree, &head)
                .await;
            let args = ["rev-parse", "--verify", "--quiet", &local];
            match git(worktree, &args).await {
                Ok(tip) => tip,
                Err(_) => return Ok(()), // renamed or deleted
            }
        };
        let pkey = last_push_key(project_id, branch);
        if self.cache.meta_get(&pkey).await?.as_deref() == Some(head.as_str()) {
            return Ok(());
        }
        let refspec = format!("{local}:{local}");
        let push = ["push", "--quiet", "--no-verify", TURNOUT_REMOTE, &refspec];
        if let Err(e) = git(worktree, &push).await {
            // Amended or rebased: replace what we pushed ourselves, but only if that is
            // still what the Hub has (nothing was merged into it meanwhile).
            let Some(last) = self.cache.meta_get(&pkey).await? else {
                return Err(e);
            };
            let lease = format!("--force-with-lease=refs/heads/{branch}:{last}");
            let force = [
                "push",
                "--quiet",
                "--no-verify",
                &lease,
                TURNOUT_REMOTE,
                &refspec,
            ];
            if git(worktree, &force).await.is_err() {
                return Err(e);
            }
            tracing::info!(%branch, "history was rewritten; replaced the branch on the hub");
        }
        self.cache.meta_set(&pkey, &head).await
    }

    /// The worktree of `branch` has something else checked out. Uncommitted work is synced
    /// relative to that commit, so the Hub (and the next node) must have it.
    async fn push_other_head(&self, p: ProjectId, branch: &str, worktree: &Path, head: &str) {
        let side = format!("refs/turnout/worktree/{branch}");
        let key = last_push_key(p, &side);
        if matches!(self.cache.meta_get(&key).await, Ok(Some(h)) if h == head) {
            return;
        }
        let spec = format!("+HEAD:{side}");
        let push = ["push", "--quiet", "--no-verify", TURNOUT_REMOTE, &spec];
        let res = match git(worktree, &push).await {
            Ok(_) => self.cache.meta_set(&key, head).await,
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            tracing::warn!(%branch, error = %e, "saving the checked-out commit failed");
        }
    }

    /// Upload every blob the Hub vault lacks.
    pub async fn upload_missing(&self, hashes: &[BlobHash]) -> anyhow::Result<usize> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let missing = match self
            .link
            .request(DaemonRequest::MissingBlobs {
                hashes: hashes.to_vec(),
            })
            .await?
        {
            HubResponse::MissingBlobs(m) => m,
            other => anyhow::bail!("unexpected MissingBlobs response: {other:?}"),
        };
        for h in &missing {
            upload_blob(&self.link, &self.store, h).await?;
        }
        Ok(missing.len())
    }

    /// Fencing: the Hub moved the lease elsewhere. Stop syncing this branch.
    pub async fn revoke(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        self.unwatch(project_id, branch);
        self.forget_slot(&(project_id, branch.to_owned())).await;
        if let Some(l) = self.cache.lease(project_id, branch).await?
            && l.offline
        {
            // The Hub never got it, so don't take it for synced.
            let key = last_manifest_key(project_id, branch);
            self.cache.meta_delete(&key).await?;
        }
        self.cache.delete_lease(project_id, branch).await
    }

    /// Make the folder of a branch what the Hub has: `manifest`, made on another node or on the Hub
    /// itself, and nothing else. What an old folder still had uncommitted is superseded; it stays
    /// available in Git ([`super::switch::leave_clean`]). Done once for each time the branch comes
    /// here, since afterwards the work goes on in the folder. `new`: the folder was just made.
    pub async fn restore(
        &self,
        project_id: ProjectId,
        lease_epoch: i64,
        worktree: &Path,
        manifest: &CasManifest,
        new: bool,
    ) -> anyhow::Result<()> {
        let branch = manifest.branch.as_str();
        let lock = self.lock_for(&(project_id, branch.to_owned()));
        let _g = lock.lock().await;
        let key = restored_key(project_id, branch);
        let this = format!("{lease_epoch}:{}", manifest.seq);
        let held = self.cache.lease(project_id, branch).await?;
        if !new
            && held.is_some_and(|l| l.lease_epoch == lease_epoch)
            && self.cache.meta_get(&key).await?.as_deref() == Some(this.as_str())
        {
            return Ok(());
        }
        if let Some(why) = super::switch::cant_leave(worktree, branch).await {
            anyhow::bail!("{why}");
        }
        super::switch::leave_clean(worktree, branch).await?;
        let mut m = manifest.clone();
        if m.files.is_empty() && m.deleted.is_empty() && m.unfinished.is_none() {
            // The branch itself has it all, as the Hub has it now: it may have moved on since
            // (merged on the Hub) or back (to an undo point).
            m.base_commit = hub_tip(worktree, branch).await.unwrap_or_default();
        }
        self.hydrate(worktree, &m).await?;
        // Whatever is synced next is news to the Hub, even if this folder was like that before.
        self.cache
            .meta_delete(&last_manifest_key(project_id, branch))
            .await?;
        self.cache.meta_set(&key, &this).await
    }

    /// Put the folder of a branch exactly at `manifest`: the branch at its `base_commit`, which the
    /// Hub has, with that uncommitted work and nothing else. What the folder had goes aside, as
    /// when a branch leaves ([`super::switch::leave_clean`]); the Hub has kept it already.
    pub async fn reset(
        &self,
        project_id: ProjectId,
        worktree: &Path,
        manifest: &CasManifest,
    ) -> anyhow::Result<()> {
        let branch = manifest.branch.as_str();
        let lock = self.lock_for(&(project_id, branch.to_owned()));
        let _g = lock.lock().await;
        super::switch::leave_clean(worktree, branch).await?;
        self.hydrate(worktree, manifest).await?;
        self.cache
            .meta_delete(&last_manifest_key(project_id, branch))
            .await
    }

    /// Hydrate `manifest` into `worktree` (moving compute between nodes): fetch, check out
    /// `base_commit` (only if the worktree is clean), download blobs, apply.
    pub async fn hydrate(&self, worktree: &Path, manifest: &CasManifest) -> anyhow::Result<()> {
        if let Err(e) = git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE]).await {
            tracing::warn!(error = %e, "fetch before hydrate failed");
        }
        let head = head_commit(worktree).await.unwrap_or_default();
        // `base_commit == ""`: snapshot of an unborn branch; files apply on any HEAD.
        if !manifest.base_commit.is_empty() && head != manifest.base_commit {
            anyhow::ensure!(
                super::git::is_clean(worktree).await?,
                "worktree is dirty; refusing to move to base_commit {}",
                manifest.base_commit
            );
            let base = manifest.base_commit.as_str();
            if !git_ok(worktree, &["cat-file", "-e", &format!("{base}^{{commit}}")]).await {
                git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE, base]).await?;
            }
            // Not on the branch: the snapshot is from a worktree that was switched to
            // something else. Moving the branch there would push those commits to it.
            let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{}", manifest.branch);
            let elsewhere = git_ok(worktree, &["rev-parse", "--verify", "--quiet", &theirs]).await
                && !git_ok(worktree, &["merge-base", "--is-ancestor", base, &theirs]).await;
            let args = match elsewhere {
                true => vec!["checkout", "--quiet", "--detach", base],
                false => vec!["checkout", "--quiet", "-B", &manifest.branch, base],
            };
            git(worktree, &args).await?;
        }
        let hashes: Vec<BlobHash> = manifest.blob_hashes().into_iter().cloned().collect();
        for h in self.store.missing(&hashes).await {
            download_blob(&self.link, &self.store, &h).await?;
        }
        if let Some(k) = manifest.unfinished.as_ref().and_then(|u| u.kept.as_ref()) {
            let name = format!("{UNFINISHED_REFS}{}", k.commit);
            git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE, &name]).await?;
        }
        turnout_cas::hydrate::apply_manifest(worktree, &self.store, manifest).await?;
        Ok(())
    }

    /// Reconnect reconciliation (blueprint §6) for every lease touched while offline.
    pub async fn reconcile_offline(
        &self,
        worktree_of: impl Fn(ProjectId, &str) -> Option<PathBuf>,
    ) {
        let leases = match self.cache.offline_leases().await {
            Ok(l) => l,
            Err(e) => return tracing::warn!(error = %e, "reading offline leases failed"),
        };
        for lease in leases {
            let branch = lease.branch.clone();
            let res = async {
                let wt = worktree_of(lease.project_id, &lease.branch)
                    .ok_or_else(|| anyhow::anyhow!("no workspace for {}", lease.branch))?;
                let lock = self.lock_for(&(lease.project_id, branch.clone()));
                let _g = lock.lock().await;
                // Unless the folder was deleted meanwhile, which hands it over too.
                match self.cache.lease(lease.project_id, &branch).await? {
                    Some(lease) if lease.offline => self.reconcile(&lease, &wt).await,
                    _ => Ok(()),
                }
            }
            .await;
            if let Err(e) = res {
                tracing::warn!(%branch, error = %e, "offline reconciliation failed");
            }
        }
    }

    /// Hand over work done while the Hub could not be asked. It decides whether the branch takes
    /// it or it gets one of its own; then the branch is no longer this node's. The caller holds
    /// the branch's lock.
    pub(super) async fn reconcile(&self, lease: &LocalLease, wt: &Path) -> anyhow::Result<()> {
        let (p, branch) = (lease.project_id, lease.branch.as_str());
        let head = head_commit(wt).await?;
        let side = offline_ref(branch);
        if !head.is_empty()
            && git(wt, &["remote", "get-url", TURNOUT_REMOTE])
                .await
                .is_ok()
        {
            let spec = format!("+HEAD:{side}");
            let push = ["push", "--quiet", "--no-verify", TURNOUT_REMOTE, &spec];
            git(wt, &push).await?;
        }
        let manifest = self.offline_manifest(lease, wt).await?;
        push_unfinished(wt, &manifest).await?;
        let hashes: Vec<BlobHash> = manifest.blob_hashes().into_iter().cloned().collect();
        self.upload_missing(&hashes).await?;
        let manifest = Some(manifest);
        let resp = self
            .link
            .request(DaemonRequest::ReconcileOffline {
                project_id: p,
                branch: branch.to_owned(),
                base_epoch: lease.base_epoch,
                base_seq: lease.base_seq,
                head_commit: head.clone(),
                manifest,
            })
            .await?;
        let HubResponse::Reconciled(outcome) = resp else {
            anyhow::bail!("unexpected ReconcileOffline response: {resp:?}");
        };
        self.cache.meta_set(&last_push_key(p, &side), &head).await?;
        let mut l = lease.clone();
        l.offline = false;
        l.base_seq = l.latest_seq;
        l.base_epoch = l.lease_epoch;
        self.cache.upsert_lease(&l).await?;
        match outcome {
            ReconcileOutcome::Quarantined { branch: q, .. } => {
                tracing::warn!(%branch, into = %q, "offline work quarantined");
                self.revoke(p, branch).await?;
            }
            outcome => tracing::info!(?outcome, %branch, "offline work reconciled"),
        }
        Ok(())
    }

    /// What the folder has now, which goes with its `HEAD`. The last manifest recorded offline
    /// may be older: the folder changes while this node is stopped too, or the node stopped in
    /// the middle of a sync. Recorded as the last one, so the folder isn't handed over twice.
    async fn offline_manifest(&self, lease: &LocalLease, wt: &Path) -> anyhow::Result<CasManifest> {
        let (p, branch) = (lease.project_id, lease.branch.as_str());
        let last = self.last_manifest(p, branch).await?;
        let now = self
            .fresh_manifest(branch, wt, lease.latest_seq + 1)
            .await?;
        if let Some(last) = last
            && same_tree(&last, &now)
        {
            return Ok(last);
        }
        let json = serde_json::to_string(&now)?;
        self.cache
            .meta_set(&last_manifest_key(p, branch), &json)
            .await?;
        Ok(now)
    }

    /// A snapshot of `dir`, the folder of `branch`.
    pub(super) async fn fresh_manifest(
        &self,
        branch: &str,
        dir: &Path,
        seq: i64,
    ) -> anyhow::Result<CasManifest> {
        let cfg = read_repo_config(dir).await.unwrap_or_default();
        let snap =
            turnout_cas::snapshot::snapshot_worktree(dir, &self.store, branch, seq, &cfg).await?;
        Ok(snap.manifest)
    }

    /// Start a debounced filesystem watcher that calls [`Self::sync_now`].
    pub fn watch(
        self: &Arc<Self>,
        project_id: ProjectId,
        branch: &str,
        worktree: &Path,
    ) -> anyhow::Result<()> {
        let key = (project_id, branch.to_owned());
        if self.watchers.lock().unwrap().contains_key(&key) {
            return Ok(());
        }
        let (tx, rx) = mpsc::unbounded_channel::<()>();
        let (seen_tx, mut seen_rx) = mpsc::unbounded_channel::<()>();
        let root = worktree.to_path_buf();
        let filter_root = root.clone();
        // Committing changes no file in the worktree, only Git's own log of HEAD, and marking a
        // conflict as resolved only its index.
        let git_dir = turnout_cas::unfinished::git_dir(&root);
        let dir = git_dir.clone();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                // Reading is no change: our own `git status` opens HEAD and the index, and would
                // start the next sync.
                if let Ok(ev) = res
                    && !matches!(ev.kind, notify::EventKind::Access(_))
                    && ev
                        .paths
                        .iter()
                        .any(|p| of_git(&dir, p).unwrap_or_else(|| is_relevant(&filter_root, p)))
                {
                    let _ = tx.send(());
                    let _ = seen_tx.send(());
                }
            })?;
        notify::Watcher::watch(&mut watcher, &root, notify::RecursiveMode::Recursive)?;
        if !git_dir.starts_with(&root) {
            for d in [git_dir.join("logs"), git_dir] {
                let mode = notify::RecursiveMode::NonRecursive;
                if let Err(e) = notify::Watcher::watch(&mut watcher, &d, mode) {
                    tracing::warn!(%branch, error = %e, "can't watch for commits");
                }
            }
        }
        let cancel = CancellationToken::new();
        let this = self.clone();
        let branch_s = branch.to_owned();
        let c = cancel.clone();
        // At once: what changed is not on the Hub, until the sync (or, in manual mode, the
        // user) has looked at it.
        let (this2, key2, c2) = (self.clone(), key.clone(), cancel.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = c2.cancelled() => return,
                    ev = seen_rx.recv() => if ev.is_none() { return },
                }
                this2.mark_waiting(&key2).await;
                while seen_rx.try_recv().is_ok() {}
            }
        });
        self.roots.lock().unwrap().insert(key.clone(), root.clone());
        let (this3, root3, branch3) = (self.clone(), root.clone(), branch_s.clone());
        tokio::spawn(async move {
            // What was left unsynced (manual mode, or while the node was away) shows from the start.
            if this3.is_manual()
                && let Err(e) = this3.scan(project_id, &branch3, &root3).await
            {
                tracing::debug!(branch = %branch3, error = %e, "first look at unsynced files failed");
            }
        });
        tokio::spawn(debounce_loop(rx, self.debounce, c, move || {
            let this = this.clone();
            let branch = branch_s.clone();
            let root = root.clone();
            async move {
                if this.is_manual() {
                    if let Err(e) = this.scan(project_id, &branch, &root).await {
                        tracing::warn!(%branch, error = %e, "looking for unsynced files failed");
                    }
                    return;
                }
                match this.sync_now(project_id, &branch, &root).await {
                    Ok(o) => tracing::debug!(%branch, ?o, "cas sync"),
                    Err(e) => tracing::warn!(%branch, error = %e, "cas sync failed"),
                }
            }
        }));
        self.watchers.lock().unwrap().insert(
            key,
            Watch {
                _watcher: watcher,
                cancel,
            },
        );
        Ok(())
    }

    pub fn unwatch(&self, project_id: ProjectId, branch: &str) {
        self.roots
            .lock()
            .unwrap()
            .remove(&(project_id, branch.to_owned()));
        if let Some(w) = self
            .watchers
            .lock()
            .unwrap()
            .remove(&(project_id, branch.to_owned()))
        {
            w.cancel.cancel();
        }
    }

    /// The daemon stops, but perhaps not the process (the desktop app runs it too).
    pub async fn unwatch_on(self: Arc<Self>, shutdown: CancellationToken) {
        shutdown.cancelled().await;
        for watchers in [
            self.watchers
                .lock()
                .unwrap()
                .drain()
                .map(|(_, w)| w)
                .collect::<Vec<_>>(),
            self.ref_watchers
                .lock()
                .unwrap()
                .drain()
                .map(|(_, w)| w)
                .collect(),
        ] {
            watchers.iter().for_each(|w| w.cancel.cancel());
        }
    }

    pub fn is_watching(&self, project_id: ProjectId, branch: &str) -> bool {
        self.watchers
            .lock()
            .unwrap()
            .contains_key(&(project_id, branch.to_owned()))
    }
}

/// Whether a change in the Git directory means that there is something to sync: another commit or
/// branch, the index, an operation that began or ended. `None`: not in there.
fn of_git(git_dir: &Path, p: &Path) -> Option<bool> {
    const STATE: &[&str] = &[
        "HEAD",
        "index",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ];
    let mut comps = p.strip_prefix(git_dir).ok()?.components();
    let Some(Component::Normal(first)) = comps.next() else {
        return Some(false);
    };
    Some(first == "logs" || (comps.next().is_none() && STATE.iter().any(|s| first == *s)))
}

/// Not inside of a Git directory (a nested repository's, say).
pub fn is_relevant(root: &Path, p: &Path) -> bool {
    let rel = p.strip_prefix(root).unwrap_or(p);
    !rel.components()
        .any(|c| matches!(c, Component::Normal(n) if n == ".git"))
}

/// Give the Hub the objects that an unfinished operation refers to. They may exist only here.
/// The Hub's tip of `branch`, fetched now.
async fn hub_tip(worktree: &Path, branch: &str) -> Option<String> {
    git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE])
        .await
        .ok()?;
    let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
    git(worktree, &["rev-parse", "--verify", "--quiet", &theirs])
        .await
        .ok()
}

pub(super) async fn push_unfinished(worktree: &Path, m: &CasManifest) -> anyhow::Result<()> {
    let Some(Kept { commit, .. }) = m.unfinished.as_ref().and_then(|u| u.kept.as_ref()) else {
        return Ok(());
    };
    let spec = format!("{commit}:{UNFINISHED_REFS}{commit}");
    let push = ["push", "--quiet", "--no-verify", TURNOUT_REMOTE, &spec];
    git(worktree, &push).await.map(drop)
}

/// Wait for a burst of events, then fire `f` once the channel is quiet for `window`.
pub async fn debounce_loop<F, Fut>(
    mut rx: mpsc::UnboundedReceiver<()>,
    window: Duration,
    cancel: CancellationToken,
    mut f: F,
) where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            ev = rx.recv() => if ev.is_none() { return },
        }
        let mut closed = false;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                r = tokio::time::timeout(window, rx.recv()) => match r {
                    Ok(Some(())) => continue,
                    Ok(None) => { closed = true; break }
                    Err(_) => break,
                }
            }
        }
        f().await;
        if closed {
            return;
        }
    }
}

/// `BlobPut`: stream a local blob to the Hub vault.
pub async fn upload_blob(link: &HubLink, store: &BlobStore, hash: &BlobHash) -> anyhow::Result<()> {
    let (mut file, size) = store.open_blob(hash).await?;
    let (mut send, mut recv) = link
        .open_stream(&StreamHeader::BlobPut {
            hash: hash.clone(),
            size,
        })
        .await?;
    tokio::io::copy(&mut file, &mut send).await?;
    send.shutdown().await?;
    let ack: BlobAck = read_frame(&mut recv).await?;
    anyhow::ensure!(
        ack.ok,
        "hub rejected blob {hash}: {}",
        ack.error.unwrap_or_default()
    );
    Ok(())
}

/// `BlobGet`: fetch a blob from the Hub vault into the local store (hash-verified).
pub async fn download_blob(
    link: &HubLink,
    store: &BlobStore,
    hash: &BlobHash,
) -> anyhow::Result<()> {
    let (mut send, mut recv) = link
        .open_stream(&StreamHeader::BlobGet { hash: hash.clone() })
        .await?;
    send.shutdown().await?;
    let ack: BlobAck = read_frame(&mut recv).await?;
    anyhow::ensure!(
        ack.ok,
        "hub has no blob {hash}: {}",
        ack.error.unwrap_or_default()
    );
    store.put_verified(hash, (&mut recv).take(ack.size)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn relevance_filter() {
        let root = Path::new("/w");
        assert!(is_relevant(root, Path::new("/w/src/main.rs")));
        assert!(!is_relevant(root, Path::new("/w/vendor/x/.git/index")));
        assert!(is_relevant(root, Path::new("/w/.gitignore")));
        let of_git = |p: &str| of_git(Path::new("/g/worktrees/w"), Path::new(p));
        for (p, yes) in [
            ("index", true),
            ("HEAD", true),
            ("logs/HEAD", true),
            ("MERGE_HEAD", true),
            ("index.lock", false),
            ("turnout-index-1-0", false),
            ("objects/ab/cd", false),
            ("refs/heads/main", false),
        ] {
            assert_eq!(of_git(&format!("/g/worktrees/w/{p}")), Some(yes), "{p}");
        }
        assert_eq!(of_git("/w/src/main.rs"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn debounce_coalesces_bursts() {
        let (tx, rx) = mpsc::unbounded_channel();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let cancel = CancellationToken::new();
        let task = tokio::spawn(debounce_loop(
            rx,
            Duration::from_millis(500),
            cancel.clone(),
            move || {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                }
            },
        ));
        for _ in 0..10 {
            tx.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "fires only after quiet window"
        );
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        tx.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(count.load(Ordering::SeqCst), 2);
        cancel.cancel();
        task.await.unwrap();
    }

    #[test]
    fn same_tree_ignores_seq() {
        let a = CasManifest {
            seq: 1,
            branch: "b".into(),
            base_commit: "c".into(),
            ..Default::default()
        };
        let mut b = a.clone();
        b.seq = 2;
        assert!(same_tree(&a, &b));
        b.deleted.push("x".into());
        assert!(!same_tree(&a, &b));
    }

    /// Offline sync records locally, increments seq, and dedupes unchanged trees.
    #[tokio::test]
    async fn offline_sync_records_locally() {
        use crate::runner::workspace::tests::init_repo;
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("wt");
        init_repo(&wt).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let link = HubLink::new(cache.clone());
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let cas = Arc::new(CasSync::new(
            store,
            link,
            cache.clone(),
            Duration::from_millis(50),
        ));
        let p = ProjectId::new();
        cas.hold_lease(p, "main", 4, 10).await.unwrap();

        tokio::fs::write(wt.join("README.md"), "changed\n")
            .await
            .unwrap();
        let o = match cas.sync_now(p, "main", &wt).await {
            Ok(o) => o,
            Err(e) if format!("{e:#}").contains("not implemented") => return, // W1 CAS pending
            Err(e) => panic!("{e:#}"),
        };
        assert_eq!(o, SyncOutcome::Offline(11));
        let l = cache.lease(p, "main").await.unwrap().unwrap();
        assert!(l.offline);
        assert_eq!((l.base_epoch, l.base_seq, l.latest_seq), (4, 10, 11));
        // Unchanged tree -> no new seq.
        assert_eq!(
            cas.sync_now(p, "main", &wt).await.unwrap(),
            SyncOutcome::Unchanged(11)
        );
        tokio::fs::write(wt.join("new.txt"), "n\n").await.unwrap();
        assert_eq!(
            cas.sync_now(p, "main", &wt).await.unwrap(),
            SyncOutcome::Offline(12)
        );
        assert_eq!(cache.offline_leases().await.unwrap().len(), 1);
    }

    /// An agent switched the worktree: its commits must not end up on the workspace's branch,
    /// and nothing may be lost.
    #[tokio::test]
    async fn a_switched_worktree_never_pushes_to_the_wrong_branch() {
        use crate::runner::workspace::{self, tests::init_repo};
        let tmp = tempfile::tempdir().unwrap();
        let (hub, wt) = (tmp.path().join("hub"), tmp.path().join("wt"));
        init_repo(&wt).await;
        let run = async |dir: &Path, args: &[&str]| git(dir, args).await.unwrap();
        run(&wt, &["init", "-q", "--bare", hub.to_str().unwrap()]).await;
        run(
            &wt,
            &["remote", "add", TURNOUT_REMOTE, hub.to_str().unwrap()],
        )
        .await;
        let cache = LocalCache::in_memory().await.unwrap();
        let link = HubLink::new(cache.clone());
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let cas = CasSync::new(store, link, cache, Duration::from_millis(50));
        let p = ProjectId::new();
        let first = run(&wt, &["rev-parse", "HEAD"]).await;
        cas.push_branch(p, "main", &wt).await.unwrap();

        run(&wt, &["checkout", "-q", "-b", "other"]).await;
        run(&wt, &["commit", "-q", "--allow-empty", "-m", "elsewhere"]).await;
        let other = run(&wt, &["rev-parse", "HEAD"]).await;
        cas.push_branch(p, "main", &wt).await.unwrap();
        assert_eq!(run(&hub, &["rev-parse", "main"]).await, first);
        let side = "refs/turnout/worktree/main";
        assert_eq!(run(&hub, &["rev-parse", side]).await, other);

        // Uncommitted work keeps the worktree where it is; otherwise it goes back.
        tokio::fs::write(wt.join("README.md"), "wip\n")
            .await
            .unwrap();
        let on = workspace::return_to_branch(&wt, "main").await;
        assert_eq!(on.as_deref(), Some("other"));
        run(&wt, &["checkout", "-q", "README.md"]).await;

        // Meanwhile `main` can move without touching the files of `other`.
        let tree = run(&wt, &["rev-parse", "HEAD^{tree}"]).await;
        let next = run(&wt, &["commit-tree", "-m", "n", "-p", &first, &tree]).await;
        workspace::fast_forward(&wt, "main", &next).await.unwrap();
        assert_eq!(run(&wt, &["rev-parse", "HEAD"]).await, other);
        assert!(workspace::fast_forward(&wt, "main", &other).await.is_err());
        cas.push_branch(p, "main", &wt).await.unwrap();
        assert_eq!(run(&hub, &["rev-parse", "main"]).await, next);

        let on = workspace::return_to_branch(&wt, "main").await;
        assert_eq!(on.as_deref(), Some("main"));
        // Commits on no branch stay checked out.
        run(&wt, &["checkout", "-q", "--detach"]).await;
        run(&wt, &["commit", "-q", "--allow-empty", "-m", "loose"]).await;
        assert_eq!(workspace::return_to_branch(&wt, "main").await, None);

        // Taking over such a snapshot elsewhere doesn't move the branch either.
        let there = tmp.path().join("there");
        run(&hub, &["symbolic-ref", "HEAD", "refs/heads/main"]).await;
        let clone = ["clone", "-q", "-o", TURNOUT_REMOTE];
        let clone = [
            &clone[..],
            &[hub.to_str().unwrap(), there.to_str().unwrap()],
        ]
        .concat();
        run(tmp.path(), &clone).await;
        let m = CasManifest {
            branch: "main".into(),
            base_commit: other.clone(),
            ..Default::default()
        };
        cas.hydrate(&there, &m).await.unwrap();
        assert_eq!(run(&there, &["rev-parse", "HEAD"]).await, other);
        assert_eq!(run(&there, &["rev-parse", "main"]).await, next);
    }

    /// What the Hub has replaces what an old folder still had, but only when the branch comes here.
    #[tokio::test]
    async fn a_snapshot_is_restored_once() {
        use crate::runner::workspace::tests::init_repo;
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("wt");
        init_repo(&wt).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let link = HubLink::new(cache.clone());
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let text = store.put_bytes(b"from the hub").await.unwrap();
        let cas = CasSync::new(store, link, cache, Duration::from_millis(50));
        let p = ProjectId::new();
        let mut m = CasManifest {
            branch: "main".into(),
            seq: 3,
            files: [("new.txt".to_owned(), text)].into(),
            deleted: vec!["README.md".into()],
            ..Default::default()
        };
        let disk = |f: &str| std::fs::read_to_string(wt.join(f)).ok();
        let start = async |epoch: i64, m: &CasManifest| {
            cas.restore(p, epoch, &wt, m, false).await.unwrap();
            cas.hold_lease(p, "main", epoch, m.seq).await.unwrap();
        };
        std::fs::write(wt.join("old.txt"), "old").unwrap();
        start(2, &m).await;
        assert_eq!(disk("new.txt").unwrap(), "from the hub");
        assert_eq!((disk("README.md"), disk("old.txt")), (None, None));

        // The next chat goes on with what the last one left.
        std::fs::write(wt.join("new.txt"), "newer").unwrap();
        start(2, &m).await;
        assert_eq!(disk("new.txt").unwrap(), "newer");

        // It was elsewhere in between, where everything was undone.
        m.files.clear();
        m.deleted.clear();
        m.seq = 4;
        start(3, &m).await;
        assert_eq!(disk("new.txt"), None);
        assert!(disk("README.md").is_some());
        assert_eq!(git(&wt, &["status", "--porcelain"]).await.unwrap(), "");
    }
}
