//! What of each branch folder the Hub does not have yet, and the progress of the sync that is
//! bringing it there (`protocol/src/sync.rs`). Reported to the Hub as [`DaemonEvent::Sync`],
//! which is never queued: [`CasSync::report_all`] resends everything after a reconnect.
//!
//! Also the sync mode: in manual mode the watchers only [`CasSync::scan`] (what differs from the
//! last snapshot the Hub took); [`CasSync::sync_now`] still runs when Turnout needs it.

use super::cas_sync::{CasSync, Key, same_tree};
use super::git::{git, head_commit};
use super::workspace::{TURNOUT_REMOTE, read_repo_config};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use turnout_protocol::{
    cas::CasManifest,
    ids::ProjectId,
    now_ms,
    rpc::DaemonEvent,
    sync::{BranchSync, ChangeKind, ChangedFile, MAX_FILES, SyncMode, SyncPhase, SyncProgress},
};

/// Progress is sent at most this often; phase changes always.
const THROTTLE: Duration = Duration::from_millis(200);

pub(super) struct Slot {
    cur: BranchSync,
    sent: Option<(BranchSync, Instant)>,
}

pub(super) fn synced_at_key(p: ProjectId, branch: &str) -> String {
    format!("sync_at:{p}:{branch}")
}

/// Files whose state the Hub does not have: `current` against the last manifest it took.
pub fn unsynced_files(current: &CasManifest, last: Option<&CasManifest>) -> Vec<ChangedFile> {
    let mut out = Vec::new();
    let had = |m: &CasManifest, p: &str| m.files.contains_key(p) || m.env_files.contains_key(p);
    let hash = |m: &CasManifest, p: &str| m.files.get(p).or_else(|| m.env_files.get(p)).cloned();
    for p in current.files.keys().chain(current.env_files.keys()) {
        let kind = match last {
            Some(l) if hash(l, p) == hash(current, p) => continue,
            Some(l) if had(l, p) || l.deleted.contains(p) => ChangeKind::Modified,
            _ => ChangeKind::Added,
        };
        out.push(ChangedFile {
            path: p.clone(),
            kind,
        });
    }
    for p in &current.deleted {
        if last.is_some_and(|l| l.deleted.contains(p)) {
            continue;
        }
        out.push(ChangedFile {
            path: p.clone(),
            kind: ChangeKind::Deleted,
        });
    }
    // The Hub has it as changed, here it is the same as the commit now. After a commit that is
    // the commit's news (`unpushed_commits`), not the file's.
    if let Some(l) = last
        && l.base_commit == current.base_commit
    {
        for p in l.files.keys().chain(l.env_files.keys()) {
            if !had(current, p) && !current.deleted.contains(p) {
                out.push(ChangedFile {
                    path: p.clone(),
                    kind: ChangeKind::Modified,
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// Commits of the branch that the Hub has not got.
async fn unpushed(worktree: &Path, branch: &str, last_push: Option<&str>) -> u32 {
    let local = format!("refs/heads/{branch}");
    let Ok(tip) = git(worktree, &["rev-parse", "--verify", "--quiet", &local]).await else {
        return 0;
    };
    if head_commit(worktree).await.unwrap_or_default().is_empty() || last_push == Some(&tip) {
        return 0;
    }
    let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
    let mut bases = vec![];
    if let Some(l) = last_push {
        bases.push(l.to_owned());
    }
    bases.push(theirs);
    for base in bases {
        let range = format!("{base}..{tip}");
        if let Ok(n) = git(worktree, &["rev-list", "--count", &range]).await
            && let Ok(n) = n.trim().parse::<u32>()
        {
            return n;
        }
    }
    1
}

impl CasSync {
    pub fn mode(&self) -> SyncMode {
        match self.manual.load(Ordering::Relaxed) {
            true => SyncMode::Manual,
            false => SyncMode::Automatic,
        }
    }

    pub fn is_manual(&self) -> bool {
        self.manual.load(Ordering::Relaxed)
    }

    /// The Hub's setting. Back to automatic: whatever waits is synced now.
    pub fn set_mode(self: &std::sync::Arc<Self>, mode: SyncMode) {
        let was = self
            .manual
            .swap(mode == SyncMode::Manual, Ordering::Relaxed);
        if was && mode == SyncMode::Automatic {
            let roots: Vec<_> = self.roots.lock().unwrap().clone().into_iter().collect();
            for ((p, branch), root) in roots {
                let this = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = this.sync_now(p, &branch, &root).await {
                        tracing::warn!(%branch, error = %e, "sync after switching to automatic failed");
                    }
                });
            }
        }
    }

    /// Change what is known of `key` and tell the Hub, unless that was just done.
    pub(super) async fn report(&self, key: &Key, force: bool, f: impl FnOnce(&mut BranchSync)) {
        let send = {
            let mut slots = self.slots.lock().unwrap();
            let slot = slots.entry(key.clone()).or_insert_with(|| Slot {
                cur: BranchSync {
                    project_id: key.0,
                    branch: key.1.clone(),
                    ..Default::default()
                },
                sent: None,
            });
            f(&mut slot.cur);
            let changed = slot.sent.as_ref().is_none_or(|(s, _)| *s != slot.cur);
            let due = force
                || slot
                    .sent
                    .as_ref()
                    .is_none_or(|(_, t)| t.elapsed() >= THROTTLE);
            if changed && due {
                slot.sent = Some((slot.cur.clone(), Instant::now()));
                Some(slot.cur.clone())
            } else {
                None
            }
        };
        if let Some(s) = send {
            self.link.emit(DaemonEvent::Sync(s)).await;
        }
    }

    /// The Hub forgot (it restarted) or the node was away: say everything again.
    pub async fn report_all(&self) {
        let all: Vec<_> = {
            let mut slots = self.slots.lock().unwrap();
            slots
                .values_mut()
                .map(|s| {
                    s.sent = Some((s.cur.clone(), Instant::now()));
                    s.cur.clone()
                })
                .collect()
        };
        for s in all {
            self.link.emit(DaemonEvent::Sync(s)).await;
        }
    }

    /// Something changed in the folder and nobody has looked at what yet.
    pub(super) async fn mark_waiting(&self, key: &Key) {
        self.report(key, true, |s| s.waiting = true).await;
    }

    pub(super) async fn forget_slot(&self, key: &Key) {
        self.slots.lock().unwrap().remove(key);
    }

    /// The folder as the Hub has it: nothing to bring.
    pub(super) async fn report_synced(&self, key: &Key, progress: Option<SyncProgress>) {
        let now = now_ms();
        let _ = self
            .cache
            .meta_set(&synced_at_key(key.0, &key.1), &now.to_string())
            .await;
        self.report(key, true, |s| {
            s.files.clear();
            s.files_total = 0;
            s.unpushed_commits = 0;
            s.waiting = false;
            s.recorded_offline = false;
            s.synced_at = Some(now);
            s.progress = progress;
        })
        .await;
    }

    pub(super) async fn report_failed(&self, key: &Key, why: String) {
        self.report(key, true, |s| {
            let mut p = s
                .progress
                .take()
                .unwrap_or_else(|| SyncProgress::at(SyncPhase::Failed));
            p.phase = SyncPhase::Failed;
            p.error = Some(why);
            s.progress = Some(p);
            s.waiting = false;
        })
        .await;
    }

    pub(super) async fn report_phase(&self, key: &Key, phase: SyncPhase) {
        self.report(key, true, |s| {
            let mut p = s.progress.take().unwrap_or_else(|| SyncProgress::at(phase));
            p.phase = phase;
            p.error = None;
            s.progress = Some(p);
        })
        .await;
    }

    /// Fill in what differs from what the Hub has: files (from `manifest`) and commits.
    pub(super) async fn report_unsynced(
        &self,
        key: &Key,
        worktree: &Path,
        manifest: &CasManifest,
        offline: bool,
    ) -> anyhow::Result<()> {
        let last = match offline {
            true => None,
            false => self.last_manifest(key.0, &key.1).await?,
        };
        let mut files = unsynced_files(manifest, last.as_ref());
        let total = files.len() as u32;
        files.truncate(MAX_FILES);
        let last_push = self.last_push(key.0, &key.1).await?;
        let commits = unpushed(worktree, &key.1, last_push.as_deref()).await;
        let synced_at = self
            .cache
            .meta_get(&synced_at_key(key.0, &key.1))
            .await?
            .and_then(|s| s.parse().ok());
        self.report(key, true, |s| {
            s.files = files;
            s.files_total = total;
            s.unpushed_commits = commits;
            s.waiting = false;
            s.recorded_offline = offline;
            s.synced_at = synced_at;
        })
        .await;
        Ok(())
    }

    /// Manual mode: look at what is not synced without syncing it.
    pub async fn scan(
        &self,
        project_id: ProjectId,
        branch: &str,
        worktree: &Path,
    ) -> anyhow::Result<()> {
        let key = (project_id, branch.to_owned());
        let lock = self.lock_for(&key);
        let _g = lock.lock().await;
        let Some(lease) = self.cache.lease(project_id, branch).await? else {
            return Ok(());
        };
        let cfg = read_repo_config(worktree).await.unwrap_or_default();
        let snap = turnout_cas::snapshot::snapshot_worktree(
            worktree,
            &self.store,
            branch,
            lease.latest_seq + 1,
            &cfg,
        )
        .await?;
        let last = self.last_manifest(project_id, branch).await?;
        let same = last.as_ref().is_some_and(|l| same_tree(l, &snap.manifest));
        self.report_unsynced(&key, worktree, &snap.manifest, lease.offline)
            .await?;
        if same && !lease.offline {
            let n = unpushed(
                worktree,
                branch,
                self.last_push(project_id, branch).await?.as_deref(),
            )
            .await;
            if n == 0 {
                // Same as the Hub's: say so, and leave the last sync's outcome alone.
                let now = now_ms();
                let k = synced_at_key(project_id, branch);
                let _ = self.cache.meta_set(&k, &now.to_string()).await;
                self.report(&key, true, |s| s.synced_at = Some(now)).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use turnout_protocol::cas::BlobHash;

    fn h(c: char) -> BlobHash {
        format!("blake3:{}", c.to_string().repeat(64))
            .parse()
            .unwrap()
    }

    fn m(base: &str, files: &[(&str, char)], deleted: &[&str]) -> CasManifest {
        CasManifest {
            base_commit: base.into(),
            files: files
                .iter()
                .map(|(p, c)| ((*p).to_owned(), h(*c)))
                .collect::<BTreeMap<_, _>>(),
            deleted: deleted.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        }
    }

    fn kinds(v: &[ChangedFile]) -> Vec<(&str, ChangeKind)> {
        v.iter().map(|f| (f.path.as_str(), f.kind)).collect()
    }

    #[test]
    fn same_tree_has_nothing_unsynced() {
        let a = m("c1", &[("a", 'a')], &["gone"]);
        assert!(unsynced_files(&a, Some(&a)).is_empty());
    }

    #[test]
    fn new_changed_and_deleted_files() {
        let last = m("c1", &[("a", 'a'), ("b", 'b')], &[]);
        let now = m("c1", &[("a", 'a'), ("b", 'c'), ("n", 'd')], &["x"]);
        assert_eq!(
            kinds(&unsynced_files(&now, Some(&last))),
            [
                ("b", ChangeKind::Modified),
                ("n", ChangeKind::Added),
                ("x", ChangeKind::Deleted)
            ]
        );
    }

    #[test]
    fn a_file_that_became_clean_is_news_unless_it_was_committed() {
        let last = m("c1", &[("a", 'a')], &[]);
        let reverted = m("c1", &[], &[]);
        assert_eq!(
            kinds(&unsynced_files(&reverted, Some(&last))),
            [("a", ChangeKind::Modified)]
        );
        let committed = m("c2", &[], &[]);
        assert!(unsynced_files(&committed, Some(&last)).is_empty());
    }

    #[test]
    fn without_a_last_manifest_everything_is_new() {
        let now = m("c1", &[("a", 'a')], &["x"]);
        assert_eq!(
            kinds(&unsynced_files(&now, None)),
            [("a", ChangeKind::Added), ("x", ChangeKind::Deleted)]
        );
    }

    /// Manual mode: a scan says which files are not on the Hub and leaves them alone; a sync
    /// that cannot reach the Hub keeps them listed and says it was recorded here only.
    #[tokio::test]
    async fn a_scan_lists_what_changed_and_a_sync_clears_or_keeps_it() {
        use crate::hub_client::HubLink;
        use crate::local_cache::LocalCache;
        use crate::runner::workspace::tests::init_repo;
        use std::sync::Arc;
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("wt");
        init_repo(&wt).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let store = turnout_cas::BlobStore::open(tmp.path().join("blobs"))
            .await
            .unwrap();
        let cas = Arc::new(CasSync::new(
            store,
            HubLink::new(cache.clone()),
            cache,
            Duration::from_millis(50),
        ));
        let p = ProjectId::new();
        cas.hold_lease(p, "main", 1, 0).await.unwrap();
        cas.set_mode(SyncMode::Manual);
        assert_eq!(cas.mode(), SyncMode::Manual);

        tokio::fs::write(wt.join("new.txt"), "n\n").await.unwrap();
        cas.scan(p, "main", &wt).await.unwrap();
        let state = |cas: &CasSync| {
            cas.slots.lock().unwrap()[&(p, "main".to_owned())]
                .cur
                .clone()
        };
        let s = state(&cas);
        assert_eq!(s.files_total, 1);
        assert_eq!(s.files[0].path, "new.txt");
        assert_eq!(s.files[0].kind, ChangeKind::Added);
        assert!(s.unsynced() && !s.waiting && !s.recorded_offline);
        // Scanning took no snapshot.
        assert_eq!(
            cas.cache
                .lease(p, "main")
                .await
                .unwrap()
                .unwrap()
                .latest_seq,
            0
        );

        // The Hub is not there: recorded on this node, still not synced.
        cas.sync_now(p, "main", &wt).await.unwrap();
        let s = state(&cas);
        assert!(s.recorded_offline && s.files_total == 1);
    }
}
