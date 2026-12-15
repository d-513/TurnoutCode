//! Freeing disk space: how big the folders of branches are ([`Runner::folders`]), and
//! deleting them ([`Runner::delete_folder`]) without losing anything the Hub doesn't have.
//!
//! A folder is renamed, forgotten, and only then deleted, so an interrupted deletion never looks
//! like a checkout. [`CasSync::keep_tidy`] finishes those, and drops blobs nobody needs.

use super::{
    Runner,
    cas_sync::{
        CasSync, SyncOutcome, last_manifest_key, last_push_key, offline_ref, restored_key,
        same_tree,
    },
    git::{self, current_branch, git, git_ok, head_commit},
    publish::common_dir,
    switch::{cant_leave, carried_ref},
    workspace::{self, TRASH, TURNOUT_REMOTE, WorkspaceInfo, read_repo_config},
};
use crate::{
    hub_client::{HubOffline, rpc_err},
    local_cache::LocalLease,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    cas::{BlobHash, CasManifest},
    ids::ProjectId,
    model::{Project, WorkspaceKind},
    rpc::{DaemonResponse, DeleteFolder, FolderInfo, RpcResult, rpc_error_codes as codes},
};

const TIDY_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Files looked at in an ignored folder before it counts as holding something.
const PEEK: usize = 2_000;

/// Ignored folders that a build, an install or a tool makes again.
const REBUILT_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    "out",
    "output",
    "bin",
    "obj",
    "lib",
    "venv",
    ".venv",
    "env",
    "__pycache__",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    ".astro",
    ".turbo",
    ".nx",
    ".vite",
    ".parcel-cache",
    ".cache",
    "cache",
    ".gradle",
    ".mvn",
    "coverage",
    "htmlcov",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".nox",
    ".eggs",
    "vendor",
    "Pods",
    "DerivedData",
    ".build",
    ".swiftpm",
    ".terraform",
    ".dart_tool",
    "elm-stuff",
    "_build",
    "deps",
    "zig-out",
    "zig-cache",
    ".zig-cache",
    "dist-newstyle",
    ".stack-work",
    ".direnv",
    ".idea",
    "tmp",
    "temp",
    ".tmp",
    "log",
    "logs",
    "playwright-report",
    "test-results",
    ".tools",
    ".bin",
    ".pnpm-store",
    ".yarn",
    "storybook-static",
];
const REBUILT_FILES: &[&str] = &[
    ".DS_Store",
    "Thumbs.db",
    ".eslintcache",
    ".stylelintcache",
    ".coverage",
    "result",
    "next-env.d.ts",
    ".pnp.cjs",
    ".pnp.loader.mjs",
];
const REBUILT_ENDINGS: &[&str] = &[
    ".log",
    ".pyc",
    ".pyo",
    ".o",
    ".a",
    ".so",
    ".dylib",
    ".dll",
    ".exe",
    ".class",
    ".jar",
    ".rlib",
    ".rmeta",
    ".d",
    ".tsbuildinfo",
    ".swp",
    ".swo",
    ".tmp",
    ".pid",
    ".egg-info",
    "~",
];

/// Whether a file or folder that Git ignores can be made again.
fn rebuilt(path: &str) -> bool {
    let mut parts = path.trim_end_matches('/').split('/').rev();
    let name = parts.next().unwrap_or_default();
    REBUILT_FILES.contains(&name)
        || REBUILT_ENDINGS.iter().any(|e| name.ends_with(e))
        || (path.ends_with('/') && REBUILT_DIRS.contains(&name))
        || parts.any(|p| REBUILT_DIRS.contains(&p))
}

/// What would be gone with the folder although neither Git nor Turnout keeps it: ignored files,
/// repositories inside this one, stashes of a clone.
async fn only_there(dir: &Path, clone: bool) -> anyhow::Result<Vec<String>> {
    let cfg = read_repo_config(dir).await.unwrap_or_default();
    let synced = turnout_cas::snapshot::env_candidates(dir, &cfg).await?;
    let ls = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "-z",
    ];
    let mut out = Vec::new();
    for path in git(dir, &ls).await?.split('\0') {
        let known = |p: &str| rebuilt(p) || synced.contains(p);
        if path.is_empty() || known(path) {
            continue;
        }
        if path.ends_with('/') {
            let (root, rel) = (dir.to_owned(), path.to_owned());
            let files = tokio::task::spawn_blocking(move || files_below(&root, &rel)).await?;
            if files.len() < PEEK && files.iter().all(|f| known(f)) {
                continue;
            }
        }
        out.push(path.to_owned());
    }
    // A repository inside shows up as a folder; one that Git knows of as a submodule.
    let quoted = ["-c", "core.quotepath=off"];
    let status = ["status", "--porcelain=v2", "--untracked-files=all"];
    for line in git(dir, &[&quoted[..], &status].concat()).await?.lines() {
        if let Some(path) = line.strip_prefix("? ").filter(|p| p.ends_with('/')) {
            out.push(path.to_owned());
        } else if line.starts_with("1 ") {
            let mut fields = line.splitn(9, ' ').skip(2);
            let changed = fields
                .next()
                .is_some_and(|f| f.starts_with('S') && f != "S...");
            out.extend(fields.last().filter(|_| changed).map(str::to_owned));
        }
    }
    if clone {
        let n = git(dir, &["stash", "list"]).await?.lines().count();
        if n > 0 {
            out.push(format!("{n} stash{}", if n == 1 { "" } else { "es" }));
        }
    }
    Ok(out)
}

/// What was stashed on `branch` in the repository of `dir`, newest first. Worktrees share their
/// stashes; Git names the branch in each.
pub(super) async fn stashes_of(dir: &Path, branch: &str) -> Vec<String> {
    let Ok(list) = git(dir, &["stash", "list", "--format=%gs"]).await else {
        return vec![];
    };
    let on = [format!("WIP on {branch}: "), format!("On {branch}: ")];
    list.lines()
        .filter_map(|l| on.iter().find_map(|p| l.strip_prefix(p.as_str())))
        .map(str::to_owned)
        .collect()
}

/// Files below `rel`, relative to `root`; at most [`PEEK`].
fn files_below(root: &Path, rel: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![rel.trim_end_matches('/').to_owned()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(root.join(&dir))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = format!("{dir}/{}", e.file_name().to_string_lossy());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !rebuilt(&format!("{path}/")) {
                    todo.push(path);
                }
            } else {
                out.push(path);
            }
            if out.len() >= PEEK {
                return out;
            }
        }
    }
    out
}

/// `a, b, c and 4 more`.
fn list(items: &[String]) -> String {
    const SHOWN: usize = 4;
    let mut s = items[..items.len().min(SHOWN)].join(", ");
    if items.len() > SHOWN {
        s.push_str(&format!(" and {} more", items.len() - SHOWN));
    }
    s
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Measured {
    /// What deleting the folder gives back: allocated blocks, files that are linked from
    /// elsewhere too (a package store) not counted.
    bytes: u64,
    /// Something else is mounted below it.
    mounts: Vec<PathBuf>,
}

fn measure(dir: &Path) -> Measured {
    let mut out = Measured::default();
    let Ok(top) = std::fs::symlink_metadata(dir) else {
        return out;
    };
    out.bytes = top.blocks() * 512;
    // Links seen so far of files that have several.
    let mut linked: HashMap<u64, u64> = HashMap::new();
    let mut todo = vec![dir.to_owned()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.dev() != top.dev() {
                out.mounts.push(e.path());
                continue;
            }
            if !m.is_dir() && m.nlink() > 1 {
                let seen = linked.entry(m.ino()).or_default();
                *seen += 1;
                if *seen < m.nlink() {
                    continue;
                }
            }
            out.bytes += m.blocks() * 512;
            if m.is_dir() {
                todo.push(e.path());
            }
        }
    }
    out
}

/// Sizes measured so far. Measuring goes on when nobody waits for it any more, so a folder that
/// takes too long the first time is there the next.
pub(super) struct Sizes {
    known: Mutex<HashMap<PathBuf, u64>>,
    running: Mutex<HashMap<PathBuf, watch::Receiver<()>>>,
    /// Disks don't get faster by asking everything at once.
    disk: Semaphore,
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            known: Default::default(),
            running: Default::default(),
            disk: Semaphore::new(4),
        }
    }
}

impl Sizes {
    /// Measure `dir`, or wait for who is doing that already.
    async fn refresh(self: Arc<Self>, dir: PathBuf) {
        let mut done = {
            let mut running = self.running.lock().unwrap();
            match running.get(&dir) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = watch::channel(());
                    running.insert(dir.clone(), rx.clone());
                    let me = self.clone();
                    tokio::spawn(async move {
                        let _tx = tx;
                        let _one = me.disk.acquire().await;
                        let path = dir.clone();
                        let m = tokio::task::spawn_blocking(move || measure(&path)).await;
                        if let Ok(m) = m {
                            me.known.lock().unwrap().insert(dir.clone(), m.bytes);
                        }
                        me.running.lock().unwrap().remove(&dir);
                    });
                    rx
                }
            }
        };
        // An error: the sender is gone, so it is done.
        let _ = done.changed().await;
    }
}

/// `rm -rf`, also where a tool made folders read-only (Go's module cache). Returns what is left.
fn delete_all(dir: &Path) -> Option<std::io::Error> {
    let gone = |r: std::io::Result<()>| match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Some(e),
        _ => None,
    };
    gone(std::fs::remove_dir_all(dir))?;
    let mut todo = vec![dir.to_owned()];
    while let Some(d) = todo.pop() {
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push(e.path());
            }
        }
    }
    let first = gone(std::fs::remove_dir_all(dir))?;
    // Stopped at the first file that can't go (a container's, owned by root). Take the rest.
    let mut dirs = vec![dir.to_owned()];
    let mut at = 0;
    while at < dirs.len() {
        for e in std::fs::read_dir(&dirs[at]).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(e.path());
            } else {
                let _ = std::fs::remove_file(e.path());
            }
        }
        at += 1;
    }
    for d in dirs.iter().rev() {
        let _ = std::fs::remove_dir(d);
    }
    dir.exists().then_some(first)
}

impl Runner {
    pub(super) async fn folders(
        &self,
        project_id: ProjectId,
        branches: &[String],
        within: Duration,
    ) -> anyhow::Result<Vec<FolderInfo>> {
        let all = self.cache.workspaces().await?;
        let dirs: Vec<(String, PathBuf)> = all
            .into_iter()
            .filter(|w| w.project_id == project_id && branches.contains(&w.branch))
            .map(|w| (w.branch, PathBuf::from(w.path)))
            .collect();
        let measuring = dirs
            .iter()
            .map(|(_, d)| tokio::spawn(self.sizes.clone().refresh(d.clone())));
        let _ = tokio::time::timeout(within, futures::future::join_all(measuring)).await;
        let mut out = Vec::with_capacity(dirs.len());
        for (branch, dir) in dirs {
            let stashes = match dir.exists() {
                true => stashes_of(&dir, &branch).await,
                false => vec![],
            };
            let bytes = self.sizes.known.lock().unwrap().get(&dir).copied();
            out.push(FolderInfo {
                branch,
                bytes,
                stashes,
            });
        }
        Ok(out)
    }

    pub(super) async fn delete_folder(&self, r: DeleteFolder) -> RpcResult<DaemonResponse> {
        let _one = self.switching.lock().await;
        let (p, branch) = (r.project.id, r.branch.as_str());
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, format!("{e:#}"));
        if self.is_branch_busy(p, branch) {
            return Err(rpc_err(codes::BUSY, "a chat is working there"));
        }
        for id in &r.chats {
            self.forget_chat(*id).await.map_err(internal)?;
        }
        let ws = self.workspaces.get(p, branch).await.map_err(internal)?;
        let there = ws.filter(|w| w.path.exists());
        let mut notes = Vec::new();
        let mut bytes = 0;
        if let Some(ws) = &there {
            let lost = match self.check_folder(ws, &mut bytes).await {
                Ok(lost) => lost,
                // Whatever is wrong with the repository, the user wants it gone.
                Err(e) if r.force && !r.save => {
                    tracing::warn!(%branch, error = %e, "deleting a folder that can't be checked");
                    None
                }
                Err(e) => return Err(internal(e)),
            };
            match lost {
                Some(why) if !r.force => return Ok(DaemonResponse::FolderKept { why }),
                Some(why) => notes.push(format!("Also deleted: {why}.")),
                None => {}
            }
        }
        self.let_go(p, branch).await.map_err(internal)?;
        if r.save {
            let saved = match &there {
                Some(ws) => self.save_folder(ws, r.branch_too).await,
                None if r.branch_too => self.offer_branches(&r.project).await,
                None => Ok(()),
            };
            saved.map_err(internal)?;
        }

        let repo = match &there {
            Some(w) if w.kind == WorkspaceKind::Worktree => common_dir(&w.path).await.ok(),
            Some(w) => {
                let common = common_dir(&w.path).await.unwrap_or(w.path.join(".git"));
                if let Some(w) = self.cas.ref_watchers.lock().unwrap().remove(&common) {
                    w.cancel.cancel();
                }
                None
            }
            None => None,
        };
        let left = self.drop_folder(p, branch, there.as_ref()).await;
        if let Some(left) = left.map_err(internal)? {
            bytes = bytes.saturating_sub(left.0);
            notes.push(left.1);
        }
        if r.branch_too {
            notes.extend(
                self.drop_branch(&r.project, branch, repo)
                    .await
                    .map_err(internal)?,
            );
        }
        let cas = self.cas.clone();
        tokio::spawn(async move { cas.drop_blobs().await });
        tracing::info!(%branch, bytes, branch_too = r.branch_too, "folder deleted");
        Ok(DaemonResponse::FolderDeleted {
            freed_bytes: bytes,
            note: (!notes.is_empty()).then(|| notes.join(" ")),
        })
    }

    /// What deleting the folder would lose although everything is synced, and its size.
    async fn check_folder(
        &self,
        ws: &WorkspaceInfo,
        bytes: &mut u64,
    ) -> anyhow::Result<Option<String>> {
        let path = ws.path.clone();
        let size = tokio::task::spawn_blocking(move || measure(&path)).await?;
        *bytes = size.bytes;
        if let Some(m) = size.mounts.first() {
            anyhow::bail!(
                "another disk is mounted at {}. Unmount it first",
                m.display()
            );
        }
        // Others are synced like everything else.
        if let Some(op) = git::unfinished(&ws.path).await
            && cant_leave(&ws.path, &ws.branch).await.is_some()
        {
            return Ok(Some(format!("a {op} that is not finished")));
        }
        let clone = ws.kind == WorkspaceKind::Clone;
        let lost = only_there(&ws.path, clone).await?;
        Ok((!lost.is_empty()).then(|| format!("{}, which Git ignores", list(&lost))))
    }

    /// End everything that runs in the folder: idle agents, terminals.
    async fn let_go(&self, p: ProjectId, branch: &str) -> anyhow::Result<()> {
        self.forget_open(p, branch);
        self.stop_branch(p, branch);
        // Terminals opened after the daemon was restarted.
        for id in self.cache.cached_blocks_on(p, branch).await? {
            self.ptys.close_block(id);
        }
        Ok(())
    }

    async fn forget_chat(&self, id: turnout_protocol::ids::BlockId) -> anyhow::Result<()> {
        self.stop_block(id);
        self.strays.lock().unwrap().remove(&id);
        self.cache.forget_block(id).await
    }

    async fn save_folder(&self, ws: &WorkspaceInfo, gone: bool) -> anyhow::Result<()> {
        let p = ws.project_id;
        workspace::ensure_remote(&ws.path, &self.git_proxy.url(p)).await?;
        // Other branches that were made in there.
        self.cas.publish_branches(p, &ws.path).await?;
        self.cas.save(p, &ws.branch, &ws.path, gone).await
    }

    /// Repositories of the project on this node that outlive its folders.
    async fn repositories(&self, project: &Project) -> anyhow::Result<BTreeSet<PathBuf>> {
        let mut out = BTreeSet::new();
        for w in self.cache.workspaces().await? {
            if w.project_id == project.id
                && let Ok(d) = common_dir(Path::new(&w.path)).await
            {
                out.insert(d);
            }
        }
        // None left: the one they were made from. It may also be something else by now.
        let anchor = self.workspaces.anchor_path(project).await?;
        let id = project.id.to_string();
        if anchor.join(".git").exists()
            && git(&anchor, &["remote", "get-url", TURNOUT_REMOTE])
                .await
                .is_ok_and(|url| url.ends_with(&id))
        {
            out.insert(common_dir(&anchor).await?);
        }
        Ok(out)
    }

    async fn offer_branches(&self, project: &Project) -> anyhow::Result<()> {
        for repo in self.repositories(project).await? {
            workspace::ensure_remote(&repo, &self.git_proxy.url(project.id)).await?;
            self.cas.publish_branches(project.id, &repo).await?;
        }
        Ok(())
    }

    /// Delete the folder and what is remembered about it. Returns the bytes that are still there
    /// and why, if some are.
    async fn drop_folder(
        &self,
        p: ProjectId,
        branch: &str,
        ws: Option<&WorkspaceInfo>,
    ) -> anyhow::Result<Option<(u64, String)>> {
        let lock = self.cas.lock_for(&(p, branch.to_owned()));
        let _syncing = lock.lock().await;
        self.cas.revoke(p, branch).await?;
        let trash = self.workspaces.remove(p, branch).await?;
        // The next folder starts from what the Hub has.
        for key in [last_manifest_key(p, branch), restored_key(p, branch)] {
            self.cache.meta_delete(&key).await?;
        }
        if let Some(ws) = ws {
            let setup = format!("setup:{}:", ws.path.display());
            self.cache.meta_delete_like(&setup).await?;
            self.sizes.known.lock().unwrap().remove(&ws.path);
        }
        let Some(trash) = trash else {
            return Ok(None);
        };
        let dir = trash.clone();
        let left =
            tokio::task::spawn_blocking(move || delete_all(&dir).map(|e| (measure(&dir).bytes, e)))
                .await?;
        if let Some((bytes, e)) = left {
            let at = trash.display();
            return Ok(Some((
                bytes,
                format!("Some files in {at} could not be deleted: {e}."),
            )));
        }
        self.cache
            .meta_delete(&format!("{TRASH}{}", trash.display()))
            .await?;
        let roots = self.workspaces.roots();
        if let Some(parent) = trash.parent()
            && parent != roots.code_root
            && Some(parent) != roots.worktree_root.as_deref()
        {
            let _ = std::fs::remove_dir(parent); // only if it was the last one
        }
        Ok(None)
    }

    /// Remove a branch that was deleted from the project's repositories here. `owner` is the one
    /// its folder belonged to; elsewhere, a branch with commits the Hub has never seen stays.
    async fn drop_branch(
        &self,
        project: &Project,
        branch: &str,
        owner: Option<PathBuf>,
    ) -> anyhow::Result<Vec<String>> {
        let p = project.id;
        let mut notes = Vec::new();
        if let Err(e) = self.free_branch(p, branch).await {
            notes.push(format!("{e:#}"));
        }
        let mut repos = self.repositories(project).await?;
        repos.extend(owner.clone());
        for repo in repos {
            let _ = git(&repo, &["worktree", "prune"]).await;
            let local = format!("refs/heads/{branch}");
            if let Ok(tip) = git(&repo, &["rev-parse", "--verify", "--quiet", &local]).await {
                if owner.as_ref() != Some(&repo)
                    && !self.cas.has_commit(p, branch, &repo, &tip).await?
                {
                    notes.push(format!(
                        "{branch} in {} has commits that were never in Turnout, so it stays there.",
                        repo.display()
                    ));
                    continue;
                }
                if let Err(e) = git(&repo, &["branch", "--quiet", "-D", "--", branch]).await {
                    notes.push(format!("{e:#}."));
                }
            }
            let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
            for name in [theirs, carried_ref(branch)] {
                let _ = git(&repo, &["update-ref", "-d", &name]).await;
            }
        }
        for name in [
            branch.to_owned(),
            offline_ref(branch),
            format!("refs/turnout/worktree/{branch}"),
        ] {
            self.cache.meta_delete(&last_push_key(p, &name)).await?;
        }
        Ok(notes)
    }
}

impl CasSync {
    /// Make sure the Hub has all that is in `dir`, the folder of `branch`. What it doesn't take
    /// for that branch (`gone`: it was deleted) it gets as offline work.
    async fn save(&self, p: ProjectId, branch: &str, dir: &Path, gone: bool) -> anyhow::Result<()> {
        anyhow::ensure!(self.link.is_online(), HubOffline);
        let mut handed_over = false;
        loop {
            let lease = self.cache.lease(p, branch).await?;
            match &lease {
                Some(l) if !l.offline => {
                    let synced = match self.sync_now(p, branch, dir).await {
                        Ok(SyncOutcome::Offline(_)) => Err(HubOffline.into()),
                        Ok(_) => self.push_branch(p, branch, dir).await,
                        Err(e) => Err(e),
                    };
                    match synced {
                        Ok(()) => return Ok(()),
                        Err(e) if handed_over || e.is::<HubOffline>() => return Err(e),
                        Err(e) => {
                            tracing::info!(%branch, error = %e, "not synced; handing it over")
                        }
                    }
                }
                None if handed_over || self.nothing_new(p, branch, dir).await? => return Ok(()),
                _ => {}
            }
            self.hand_over(p, branch, dir, lease).await?;
            handed_over = true;
            if gone {
                return Ok(());
            }
        }
    }

    async fn fresh_manifest(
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

    /// Without a lease nothing is synced. Is the folder still as it was when it was?
    async fn nothing_new(&self, p: ProjectId, branch: &str, dir: &Path) -> anyhow::Result<bool> {
        let head = head_commit(dir).await?;
        if !head.is_empty() && !self.has_commit(p, branch, dir, &head).await? {
            return Ok(false);
        }
        let now = self.fresh_manifest(branch, dir, 0).await?;
        Ok(
            (now.files.is_empty() && now.deleted.is_empty() && now.unfinished.is_none())
                || self
                    .last_manifest(p, branch)
                    .await?
                    .is_some_and(|last| same_tree(&last, &now)),
        )
    }

    /// The Hub has this commit, as far as `repo` can tell.
    async fn has_commit(
        &self,
        p: ProjectId,
        branch: &str,
        repo: &Path,
        commit: &str,
    ) -> anyhow::Result<bool> {
        let side = format!("refs/turnout/worktree/{branch}");
        for name in [branch, &offline_ref(branch), &side] {
            if self.last_push(p, name).await?.as_deref() == Some(commit) {
                return Ok(true);
            }
        }
        let args = ["rev-list", "--max-count=1", commit, "--not", "--remotes"];
        Ok(git(repo, &args).await?.is_empty())
    }

    async fn hand_over(
        &self,
        p: ProjectId,
        branch: &str,
        dir: &Path,
        lease: Option<LocalLease>,
    ) -> anyhow::Result<()> {
        // What is checked out goes over. Is that all?
        if current_branch(dir).await.as_deref() != Some(branch) {
            let local = format!("refs/heads/{branch}");
            if let Ok(tip) = git(dir, &["rev-parse", "--verify", "--quiet", &local]).await
                && !git_ok(dir, &["merge-base", "--is-ancestor", &tip, "HEAD"]).await
                && !self.has_commit(p, branch, dir, &tip).await?
            {
                anyhow::bail!(
                    "{} is not on {branch}, which has commits that are not in Turnout yet",
                    dir.display()
                );
            }
        }
        let lock = self.lock_for(&(p, branch.to_owned()));
        let _syncing = lock.lock().await;
        let mut lease = lease.unwrap_or(LocalLease {
            project_id: p,
            branch: branch.to_owned(),
            lease_epoch: 1,
            base_epoch: 1,
            base_seq: 0,
            latest_seq: 0,
            base_commit: None,
            offline: true,
        });
        lease.latest_seq += 1;
        lease.offline = true;
        let m = self.fresh_manifest(branch, dir, lease.latest_seq).await?;
        let json = serde_json::to_string(&m)?;
        self.cache
            .meta_set(&last_manifest_key(p, branch), &json)
            .await?;
        self.cache.upsert_lease(&lease).await?;
        self.reconcile(&lease, dir).await
    }

    /// Delete blobs that belong to nothing this node last synced. The Hub has them if a branch
    /// needs them again.
    pub(super) async fn drop_blobs(&self) {
        let res = async {
            let mut keep: HashSet<BlobHash> = HashSet::new();
            for (_, json) in self.cache.meta_like("cas_last:").await? {
                if let Ok(m) = serde_json::from_str::<CasManifest>(&json) {
                    keep.extend(m.blob_hashes().into_iter().cloned());
                }
            }
            anyhow::Ok(self.store.sweep(keep, turnout_cas::store::GRACE).await?)
        };
        match res.await {
            Ok(0) => {}
            Ok(bytes) => tracing::info!(bytes, "deleted old blobs"),
            Err(e) => tracing::warn!(error = %e, "deleting old blobs failed"),
        }
    }

    pub(super) async fn keep_tidy(self: Arc<Self>, shutdown: CancellationToken) {
        match self.cache.meta_like(TRASH).await {
            Ok(all) => {
                for (key, _) in all {
                    let dir = PathBuf::from(&key[TRASH.len()..]);
                    let left = tokio::task::spawn_blocking(move || delete_all(&dir)).await;
                    if matches!(left, Ok(None)) {
                        let _ = self.cache.meta_delete(&key).await;
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "reading what is to be deleted failed"),
        }
        loop {
            self.drop_blobs().await;
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(TIDY_EVERY) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        hub_client::HubLink,
        local_cache::LocalCache,
        runner::workspace::{
            WorkspaceManager,
            tests::{init_repo, project},
        },
    };
    use turnout_cas::BlobStore;
    use turnout_protocol::model::IsolationTier;

    fn write(dir: &Path, path: &str, text: &str) {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn measures_what_deleting_gives_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, store) = (tmp.path().join("wt"), tmp.path().join("store"));
        write(&dir, "a/one", "1");
        write(&store, "pkg", "shared with other folders");
        write(&store, "big/data", "x");
        let before = measure(&dir).bytes;
        assert!(before > 0);
        // Links to things elsewhere give nothing back but themselves.
        std::os::unix::fs::symlink(store.join("big"), dir.join("link")).unwrap();
        let link = dir.join("link").symlink_metadata().unwrap().blocks() * 512;
        let folder = |d: &Path| d.symlink_metadata().unwrap().blocks() * 512;
        std::fs::hard_link(store.join("pkg"), dir.join("a/pkg")).unwrap();
        let file = |p: &str| dir.join(p).metadata().unwrap().blocks() * 512;
        let sum = |files: &[&str]| {
            let files: u64 = files.iter().map(|f| file(f)).sum();
            folder(&dir) + folder(&dir.join("a")) + link + files
        };
        assert_eq!(measure(&dir).bytes, sum(&["a/one"]));
        // Two names in the folder are one file.
        std::fs::hard_link(dir.join("a/one"), dir.join("a/uno")).unwrap();
        assert_eq!(measure(&dir).bytes, sum(&["a/one"]));
        assert_eq!(measure(&tmp.path().join("none")), Measured::default());
    }

    #[test]
    fn deletes_read_only_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("wt");
        write(&dir, "mod/cache/x.go", "package x");
        for d in ["mod/cache", "mod"] {
            let ro = std::fs::Permissions::from_mode(0o555);
            std::fs::set_permissions(dir.join(d), ro).unwrap();
        }
        assert!(delete_all(&dir).is_none() && !dir.exists());
        assert!(delete_all(&dir).is_none());
    }

    #[tokio::test]
    async fn finds_what_is_nowhere_else() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        init_repo(&dir).await;
        let ignore = "target/\nnode_modules\n*.log\n.env*\n*.db\ndata/\ncerts/\nnested/\n";
        write(&dir, ".gitignore", ignore);
        write(
            &dir,
            ".turnout.toml",
            "include_ignored = [\"certs/dev.pem\"]\n",
        );
        git(&dir, &["add", "-A"]).await.unwrap();
        git(&dir, &["commit", "-qm", "ignore"]).await.unwrap();
        for made_again in ["target/debug/app", "web/node_modules/x/i.js", "npm.log"] {
            write(&dir, made_again, "x");
        }
        write(&dir, ".env.local", "synced like every env file");
        write(&dir, "certs/dev.pem", "synced because the repo says so");
        write(&dir, "new.txt", "uncommitted, and synced");
        assert_eq!(only_there(&dir, true).await.unwrap(), [""; 0]);

        write(&dir, "app.db", "x");
        write(&dir, "data/dump.sql", "x");
        write(&dir, "certs/own.pem", "x");
        init_repo(&dir.join("inner")).await;
        git(&dir, &["stash", "push", "-q", "--", "README.md"])
            .await
            .unwrap();
        write(&dir, "README.md", "changed");
        git(&dir, &["stash", "push", "-q", "--", "README.md"])
            .await
            .unwrap();
        let mut found = only_there(&dir, true).await.unwrap();
        found.sort();
        let all = ["1 stash", "app.db", "certs/", "data/", "inner/"];
        assert_eq!(found, all);
        // Worktrees share their stashes with the repository they belong to.
        let found = only_there(&dir, false).await.unwrap();
        assert!(!found.iter().any(|f| f.contains("stash")));
        assert_eq!(list(&found[..2]), found[..2].join(", "));
        let many: Vec<String> = (0..6).map(|n| n.to_string()).collect();
        assert_eq!(list(&many), "0, 1, 2, 3 and 2 more");
    }

    #[tokio::test]
    async fn only_folders_that_turnout_made_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let code = tmp.path().join("code");
        let mgr = WorkspaceManager::new(code.clone(), IsolationTier::Host, cache.clone());
        let p = project("demo", &origin);
        let ws = mgr.ensure(&p, "feat/x", None, None, None).await.unwrap();

        // However it got into the list, a repository of the user's is not ours to delete.
        let mut row = cache.workspace(p.id, "feat/x").await.unwrap().unwrap();
        row.path = origin.display().to_string();
        row.branch = "main".into();
        row.slot_id = 9;
        cache.upsert_workspace(&row).await.unwrap();
        let err = mgr.remove(p.id, "main").await.unwrap_err();
        assert!(err.to_string().contains("a repository of its own"), "{err}");
        assert!(origin.join(".git").is_dir());

        // Interrupted between moving it away and deleting it: done at the next start.
        let trash = mgr.remove(p.id, "feat/x").await.unwrap().unwrap();
        assert!(trash.exists() && !ws.path.exists());
        let blobs = tmp.path().join("blobs");
        let store = BlobStore::open(&blobs).await.unwrap();
        let link = HubLink::new(cache.clone());
        let cas = CasSync::new(store, link, cache.clone(), Duration::from_millis(50));
        let stop = CancellationToken::new();
        stop.cancel();
        Arc::new(cas).keep_tidy(stop).await;
        assert!(!trash.exists());
        assert!(cache.meta_like(TRASH).await.unwrap().is_empty());
        assert!(code.join("demo/.git").is_dir());
        let list = git(&code.join("demo"), &["worktree", "list"]).await;
        assert_eq!(list.unwrap().lines().count(), 1);
        // And it can be made again.
        let again = mgr.ensure(&p, "feat/x", None, None, None).await.unwrap();
        assert!(again.created && again.path == ws.path);
    }

    #[tokio::test]
    async fn blobs_of_the_last_snapshots_stay() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = LocalCache::in_memory().await.unwrap();
        let store = BlobStore::open(tmp.path()).await.unwrap();
        let (used, old) = (
            store.put_bytes(b"used").await,
            store.put_bytes(b"old").await,
        );
        let (used, old) = (used.unwrap(), old.unwrap());
        for h in [&used, &old] {
            let f = std::fs::File::open(store.blob_path(h)).unwrap();
            let ago = std::time::SystemTime::now() - 2 * turnout_cas::store::GRACE;
            f.set_modified(ago).unwrap();
        }
        let m = CasManifest {
            branch: "feat/x".into(),
            files: [("a".to_owned(), used.clone())].into(),
            ..Default::default()
        };
        let key = last_manifest_key(ProjectId::new(), "feat/x");
        let json = serde_json::to_string(&m).unwrap();
        cache.meta_set(&key, &json).await.unwrap();
        let link = HubLink::new(cache.clone());
        let cas = CasSync::new(store.clone(), link, cache, Duration::from_millis(50));
        cas.drop_blobs().await;
        assert!(store.blob_path(&used).exists() && !store.blob_path(&old).exists());
    }
}
