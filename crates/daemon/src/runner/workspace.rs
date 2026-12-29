//! Workspaces: sibling `git worktree` at `<code_root>/<repo>-turnout/<branch-slug>` (or
//! `<worktree_root>/<repo>/<branch-slug>` when a worktree root is configured) on
//! hosts, plain `git clone` from the `turnout` remote on ephemeral VMs; `.turnout.toml` `setup_cmd`.
//! Ports are the chats' own, not the folders' (`ports.rs`). OWNER: W4.
//!
//! Remotes: `turnout` is the Hub (internal, for syncing). `origin` is the project's real origin,
//! exactly as the user gave it, so plain `git push`, `git pull` and `git status` mean what people
//! expect; whether that works is up to the credentials on the node. A folder origin is only set
//! where that folder exists. An `origin` that a folder already has is left alone.
//!
//! Origin is fetched in the background ([`link_origin`]). Such a fetch writes into its folder (and
//! the repository a worktree belongs to) until its last process is gone, so whatever moves or
//! deletes folders stops the fetches there first ([`WorkspaceManager::stop_fetches`]).

use super::git::{current_branch, git, git_ok, is_clean, unfinished};
use crate::local_cache::{LocalCache, LocalWorkspace};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    config::{REPO_CONFIG_FILE, RepoConfig},
    ids::{NodeId, ProjectId},
    model::{IsolationTier, Project, Workspace, WorkspaceKind},
    now_ms,
};

/// Name of the Git remote that points at the Hub (via the loopback git proxy).
pub const TURNOUT_REMOTE: &str = "turnout";
/// `meta` keys of folders that are to be deleted.
pub const TRASH: &str = "trash:";
/// Cache keys: what a project's folders are called in a code root, see `dir_name`.
const DIR_NAME: &str = "dir_name:";
/// `meta` keys: where a project's artifacts folder is.
const ARTIFACTS: &str = "artifacts_dir:";
/// Name of the artifacts folder next to the branch folders. No branch slug starts with a dot.
pub const ARTIFACTS_DIR: &str = ".artifacts";
/// What the `HEAD` of an empty anchor checkout points at.
pub const ANCHOR_UNBORN: &str = "turnout-anchor-unborn";

/// Filesystem-safe, deterministic slug for a branch name. Lossy rewrites get a short
/// BLAKE3 suffix so `feat/a` and `feat-a` never collide.
pub fn branch_slug(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    let mut last_dash = false;
    for c in branch.chars() {
        let keep = c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-';
        if keep {
            out.push(c);
            last_dash = c == '-';
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.').to_owned();
    let trimmed = if trimmed.is_empty() {
        "branch".to_owned()
    } else {
        trimmed
    };
    if trimmed == branch {
        trimmed
    } else {
        let h = blake3::hash(branch.as_bytes()).to_hex();
        format!("{trimmed}-{}", &h[..6])
    }
}

/// Directory name of a project's anchor repo (`~/code/<repo>`).
pub fn repo_dir_name(project: &Project) -> String {
    let base = project
        .repo
        .as_deref()
        .and_then(|r| r.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .unwrap_or(&project.name);
    let slug = branch_slug(base);
    if slug.is_empty() {
        project.id.to_string()
    } else {
        slug
    }
}

/// A ready workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub project_id: ProjectId,
    pub branch: String,
    pub path: PathBuf,
    pub kind: WorkspaceKind,
    /// Created by this call (setup_cmd ran).
    pub created: bool,
    /// The project's artifacts folder.
    pub artifacts: PathBuf,
}

impl WorkspaceInfo {
    /// Variables of the folder (its artifacts). A chat adds its own (ports, credentials).
    pub fn env(&self) -> Vec<(String, String)> {
        vec![(
            turnout_protocol::artifacts::ENV_VAR.into(),
            self.artifacts.display().to_string(),
        )]
    }
    pub fn to_wire(&self, node_id: NodeId) -> Workspace {
        Workspace {
            node_id,
            project_id: self.project_id,
            branch: self.branch.clone(),
            path: self.path.display().to_string(),
            kind: self.kind,
            updated_at: now_ms(),
        }
    }
}

/// Filesystem roots for new workspaces. Swappable at runtime (in-app Settings): already
/// created workspaces keep the path recorded in the local cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRoots {
    /// Anchor checkouts: `<code_root>/<repo>`.
    pub code_root: PathBuf,
    /// Custom worktree root: `<worktree_root>/<repo>/<slug>`; `None` = sibling
    /// `<code_root>/<repo>-turnout/<slug>`.
    pub worktree_root: Option<PathBuf>,
}

pub struct WorkspaceManager {
    roots: std::sync::RwLock<WorkspaceRoots>,
    tier: IsolationTier,
    cache: LocalCache,
    lock: tokio::sync::Mutex<()>,
    fetches: Fetches,
}

/// Fetches of origin running in the background, by folder.
#[derive(Default)]
struct Fetches(std::sync::Mutex<Vec<Fetch>>);

struct Fetch {
    folder: PathBuf,
    /// The repository's `.git`, which the fetch writes into too (the anchor's, for a worktree).
    git_dir: PathBuf,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl Fetches {
    async fn start(&self, folder: PathBuf, branch: String) {
        let git_dir = super::publish::common_dir(&folder)
            .await
            .unwrap_or_else(|_| folder.clone());
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|f| !f.task.is_finished());
        if all.iter().any(|f| f.folder == folder) {
            return;
        }
        let cancel = CancellationToken::new();
        let task = tokio::spawn(link_origin(folder.clone(), branch, cancel.clone()));
        all.push(Fetch {
            folder,
            git_dir,
            cancel,
            task,
        });
    }

    /// Stops every fetch that writes somewhere under `dir`, and waits until its processes are gone.
    async fn stop(&self, dir: &Path) {
        let stopped: Vec<Fetch> = {
            let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let (stop, keep) = std::mem::take(&mut *all)
                .into_iter()
                .partition(|f| f.folder.starts_with(dir) || f.git_dir.starts_with(dir));
            *all = keep;
            stop
        };
        for f in stopped {
            f.cancel.cancel();
            let _ = f.task.await;
        }
    }
}

impl Drop for Fetches {
    fn drop(&mut self) {
        let all = self.0.get_mut().unwrap_or_else(|e| e.into_inner());
        for f in all.iter() {
            f.cancel.cancel();
        }
    }
}

impl WorkspaceManager {
    /// `code_root` is made absolute (against the current dir) so it is safe to hand to
    /// `git -C <dir>`; see [`crate::config::absolutize`].
    pub fn new(code_root: PathBuf, tier: IsolationTier, cache: LocalCache) -> Self {
        Self {
            roots: std::sync::RwLock::new(WorkspaceRoots {
                code_root: abs_from_cwd(&code_root),
                worktree_root: None,
            }),
            tier,
            cache,
            lock: Default::default(),
            fetches: Default::default(),
        }
    }

    /// Stops the background fetches that write under `dir` and waits for them. Call it before
    /// moving or deleting a folder by other means than [`Self::remove`].
    pub async fn stop_fetches(&self, dir: &Path) {
        self.fetches.stop(dir).await;
    }

    /// Current roots (absolute).
    pub fn roots(&self) -> WorkspaceRoots {
        self.roots.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replace the roots used for **new** workspaces (relative paths resolve against cwd).
    pub fn set_roots(&self, code_root: PathBuf, worktree_root: Option<PathBuf>) {
        *self.roots.write().unwrap_or_else(|e| e.into_inner()) = WorkspaceRoots {
            code_root: abs_from_cwd(&code_root),
            worktree_root: worktree_root.as_deref().map(abs_from_cwd),
        };
    }

    async fn heal_checkout(&self, path: &Path, project_id: ProjectId) -> anyhow::Result<bool> {
        heal_checkout(&self.fetches, path, project_id).await
    }

    fn code_root(&self) -> PathBuf {
        self.roots().code_root
    }

    pub fn kind(&self) -> WorkspaceKind {
        match self.tier {
            IsolationTier::Host => WorkspaceKind::Worktree,
            IsolationTier::Sandboxed => WorkspaceKind::Clone,
        }
    }

    pub async fn anchor_path(&self, project: &Project) -> anyhow::Result<PathBuf> {
        if let Some(custom) = self.cache.project_folder(project.id).await? {
            return Ok(PathBuf::from(custom));
        }
        Ok(self.code_root().join(self.dir_name(project).await?))
    }

    /// Parent directory for a project's non-default branch worktrees (and `.artifacts`).
    pub async fn worktrees_dir(&self, project: &Project) -> anyhow::Result<PathBuf> {
        let roots = self.roots();
        if let Some(custom) = self.cache.project_folder(project.id).await? {
            let anchor = PathBuf::from(custom);
            let name = anchor
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| repo_dir_name(project));
            return Ok(match &roots.worktree_root {
                Some(wt) => wt.join(name),
                None => anchor
                    .parent()
                    .unwrap_or(&anchor)
                    .join(format!("{name}-turnout")),
            });
        }
        let name = self.dir_name(project).await?;
        Ok(match &roots.worktree_root {
            Some(wt) => wt.join(name),
            None => roots.code_root.join(format!("{name}-turnout")),
        })
    }

    /// What this project's folders are called here. Usually like the repository, unless that name
    /// belongs to something else: another project, or a folder that the user made.
    async fn dir_name(&self, project: &Project) -> anyhow::Result<String> {
        let root = self.code_root();
        let here = format!("{DIR_NAME}{}:", root.display());
        let key = format!("{here}{}", project.id);
        if let Some(name) = self.cache.meta_get(&key).await? {
            return Ok(name);
        }
        let name = repo_dir_name(project);
        let taken = self
            .cache
            .meta_like(&here)
            .await?
            .iter()
            .any(|(_, n)| *n == name)
            || !is_ours(&root.join(&name), project.id).await;
        let name = if taken {
            let id = project.id.to_string();
            format!("{name}-{}", &id[id.len() - 6..])
        } else {
            name
        };
        self.cache.meta_set(&key, &name).await?;
        Ok(name)
    }

    /// Where the workspace for `(project, branch)` lives.
    ///
    /// On hosts (`Worktree`), the project's default branch (`main`/`master`) always runs in the
    /// main folder (`anchor_path`), and other branches get sibling worktrees. In sandboxes
    /// (`Clone`), every branch gets its own clone.
    pub async fn workspace_path(&self, project: &Project, branch: &str) -> anyhow::Result<PathBuf> {
        if self.kind() == WorkspaceKind::Worktree && branch == project.default_branch {
            return self.anchor_path(project).await;
        }
        Ok(self.worktrees_dir(project).await?.join(branch_slug(branch)))
    }

    pub async fn get(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<WorkspaceInfo>> {
        let Some(w) = self.cache.workspace(project_id, branch).await? else {
            return Ok(None);
        };
        let path = PathBuf::from(w.path);
        Ok(Some(WorkspaceInfo {
            project_id: w.project_id,
            branch: w.branch,
            artifacts: self.artifacts_dir(project_id, &path).await?,
            path,
            kind: w.kind,
            created: false,
        }))
    }

    /// The project's artifacts folder: next to its branch worktrees, never inside a checkout
    /// and never directly in `code_root`.
    pub async fn artifacts_dir(
        &self,
        project_id: ProjectId,
        near: &Path,
    ) -> anyhow::Result<PathBuf> {
        let key = format!("{ARTIFACTS}{project_id}");
        if let Some(dir) = self.cache.meta_get(&key).await? {
            return Ok(PathBuf::from(dir));
        }
        let parent = if near.join(".git").is_dir() {
            let name = near.file_name().unwrap_or_default().to_string_lossy();
            near.parent()
                .unwrap_or(near)
                .join(format!("{name}-turnout"))
        } else {
            near.parent().unwrap_or(near).to_path_buf()
        };
        let dir = parent.join(ARTIFACTS_DIR);
        self.cache
            .meta_set(&key, &dir.display().to_string())
            .await?;
        Ok(dir)
    }

    async fn artifacts_dir_for(&self, project: &Project) -> anyhow::Result<PathBuf> {
        let key = format!("{ARTIFACTS}{}", project.id);
        if let Some(dir) = self.cache.meta_get(&key).await? {
            return Ok(PathBuf::from(dir));
        }
        let dir = self.worktrees_dir(project).await?.join(ARTIFACTS_DIR);
        self.cache
            .meta_set(&key, &dir.display().to_string())
            .await?;
        Ok(dir)
    }

    /// Every project with an artifacts folder here.
    pub async fn artifacts_dirs(&self) -> anyhow::Result<Vec<(ProjectId, PathBuf)>> {
        for w in self.cache.workspaces().await? {
            self.artifacts_dir(w.project_id, Path::new(&w.path)).await?;
        }
        Ok(self
            .cache
            .meta_like(ARTIFACTS)
            .await?
            .into_iter()
            .filter_map(|(k, v)| Some((k[ARTIFACTS.len()..].parse().ok()?, PathBuf::from(v))))
            .collect())
    }

    /// Create (or reuse) the workspace for `(project, branch)`.
    ///
    /// * `remote_url`: loopback URL of the Hub bare repo (`turnout` remote). Falls back to
    ///   `project.origin_url` for the very first clone when absent.
    /// * `base_branch`: start point for a new branch (default: `project.default_branch`).
    pub async fn ensure(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        remote_url: Option<&str>,
    ) -> anyhow::Result<WorkspaceInfo> {
        let _guard = self.lock.lock().await;
        let existing = self.cache.workspace(project.id, branch).await?;
        let path = match &existing {
            // Stay where the work is (a folder whose branch was renamed keeps its name), but only
            // while that branch is really checked out there.
            Some(w)
                if git(Path::new(&w.path), &["symbolic-ref", "--short", "HEAD"])
                    .await
                    .is_ok_and(|b| b == branch) =>
            {
                PathBuf::from(&w.path)
            }
            _ => self.workspace_path(project, branch).await?,
        };

        let created = !self.heal_checkout(&path, project.id).await?;
        match self.kind() {
            WorkspaceKind::Worktree if branch == project.default_branch => {
                if created {
                    self.create_default_checkout(project, branch, base_branch, &path, remote_url)
                        .await?;
                } else {
                    if let Some(url) = remote_url {
                        ensure_remote(&path, url).await?;
                        if let Err(e) = git(&path, &["fetch", "--prune", TURNOUT_REMOTE]).await {
                            tracing::warn!(error = %e, "git fetch turnout failed; using local refs");
                        }
                    }
                    self.ensure_default_branch(&path, branch, base_branch, &project.default_branch)
                        .await?;
                }
            }
            WorkspaceKind::Worktree => {
                if created {
                    self.create_worktree(project, branch, base_branch, &path, remote_url)
                        .await?;
                } else if let Some(url) = remote_url {
                    ensure_remote(&path, url).await?;
                }
            }
            WorkspaceKind::Clone => {
                if created {
                    self.create_clone(project, branch, base_branch, &path, remote_url)
                        .await?;
                } else if let Some(url) = remote_url {
                    ensure_remote(&path, url).await?;
                }
            }
        }
        ensure_origin(&path, project.origin_url.as_deref()).await?;
        if self.tier == IsolationTier::Sandboxed
            && let Err(e) = super::credentials::use_chat_logins(&path).await
        {
            tracing::warn!(error = %e, "git can't take logins from chats here");
        }

        let info = WorkspaceInfo {
            project_id: project.id,
            branch: branch.to_owned(),
            path: path.clone(),
            kind: self.kind(),
            created,
            artifacts: self.artifacts_dir_for(project).await?,
        };
        self.cache
            .upsert_workspace(&LocalWorkspace {
                project_id: project.id,
                branch: branch.to_owned(),
                path: path.display().to_string(),
                kind: info.kind,
            })
            .await?;
        let key = format!("branch.{branch}.remote");
        if created || git(&path, &["config", "--get", &key]).await.ok().as_deref() != Some("origin")
        {
            self.fetches.start(path, branch.to_owned()).await;
        }
        Ok(info)
    }

    async fn create_default_checkout(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        path: &Path,
        remote_url: Option<&str>,
    ) -> anyhow::Result<()> {
        let url = remote_url
            .or(project.origin_url.as_deref())
            .ok_or_else(|| anyhow::anyhow!("no remote to clone {} from", project.name))?;
        clone(url, path).await?;
        // Pushing a new branch creates it on origin and makes it the upstream.
        git(path, &["config", "push.autoSetupRemote", "true"]).await?;
        checkout_branch(path, branch, base_branch, &project.default_branch).await
    }

    async fn ensure_default_branch(
        &self,
        path: &Path,
        branch: &str,
        base_branch: Option<&str>,
        default_branch: &str,
    ) -> anyhow::Result<()> {
        if git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .await
            .ok()
            .as_deref()
            == Some(branch)
        {
            return Ok(());
        }
        anyhow::ensure!(
            is_clean(path).await.unwrap_or(false) && unfinished(path).await.is_none(),
            "{} is not on {branch} and has uncommitted changes. Commit or switch to {branch} first.",
            path.display()
        );
        checkout_branch(path, branch, base_branch, default_branch).await
    }

    async fn create_worktree(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        path: &Path,
        remote_url: Option<&str>,
    ) -> anyhow::Result<()> {
        let anchor = self.anchor_path(project).await?;
        if !self.heal_checkout(&anchor, project.id).await? {
            let url = remote_url
                .or(project.origin_url.as_deref())
                .ok_or_else(|| anyhow::anyhow!("no remote to clone {} from", project.name))?;
            clone(url, &anchor).await?;
            // Pushing a new branch creates it on origin and makes it the upstream.
            git(&anchor, &["config", "push.autoSetupRemote", "true"]).await?;
        }
        if let Some(url) = remote_url {
            ensure_remote(&anchor, url).await?;
            if let Err(e) = git(&anchor, &["fetch", "--prune", TURNOUT_REMOTE]).await {
                tracing::warn!(error = %e, "git fetch turnout failed; using local refs");
            }
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Stale worktree registration (dir deleted by hand)?
        let _ = git(&anchor, &["worktree", "prune"]).await;
        // The main folder keeps the default branch checked out; only move it if it currently
        // holds the non-default branch we're trying to create a worktree for.
        if git(&anchor, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .await
            .ok()
            .as_deref()
            == Some(branch)
        {
            anyhow::ensure!(
                is_clean(&anchor).await.unwrap_or(false) && unfinished(&anchor).await.is_none(),
                "{branch} is checked out in {} with uncommitted changes. Commit or switch branches there first.",
                anchor.display()
            );
            if branch != project.default_branch
                && branch_exists(&anchor, &project.default_branch).await
            {
                git(&anchor, &["checkout", "--quiet", &project.default_branch]).await?;
            } else {
                release_anchor_branch(&anchor).await?;
            }
        }
        let path_s = path.to_string_lossy().into_owned();
        if branch_exists(&anchor, branch).await {
            fast_forward_local(&anchor, branch).await;
            git(&anchor, &["worktree", "add", &path_s, branch]).await?;
        } else {
            match resolve_start(&anchor, branch, base_branch, &project.default_branch).await {
                Some(start) => {
                    let args = [
                        "worktree",
                        "add",
                        "--no-track",
                        "-b",
                        branch,
                        &path_s,
                        &start,
                    ];
                    git(&anchor, &args).await?;
                }
                // Nothing to branch from (remote repo truly has no commits): new worktree
                // on an unborn branch. The first commit there creates the branch.
                None => {
                    git(
                        &anchor,
                        &["worktree", "add", "--orphan", "-b", branch, &path_s],
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }

    async fn create_clone(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        path: &Path,
        remote_url: Option<&str>,
    ) -> anyhow::Result<()> {
        let url = remote_url
            .or(project.origin_url.as_deref())
            .ok_or_else(|| anyhow::anyhow!("no remote to clone {} from", project.name))?;
        if !self.heal_checkout(path, project.id).await? {
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let path_s = path.to_string_lossy().into_owned();
            git(
                path.parent().unwrap_or(Path::new(".")),
                &["clone", "--origin", TURNOUT_REMOTE, url, &path_s],
            )
            .await?;
            git(path, &["config", "push.autoSetupRemote", "true"]).await?;
        }
        checkout_branch(path, branch, base_branch, &project.default_branch).await
    }

    /// Take the folder of a branch out of the way and forget it. Returns where the
    /// folder is now; deleting it can take long, and is up to the caller ([`super::cleanup`]).
    pub async fn remove(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<PathBuf>> {
        let _guard = self.lock.lock().await;
        let Some(w) = self.cache.workspace(project_id, branch).await? else {
            return Ok(None);
        };
        let path = PathBuf::from(&w.path);
        let others = self.cache.workspaces().await?;
        let shared = others.iter().any(|o| o.path == w.path && *o != w);
        let mut trash = None;
        if !shared && tokio::fs::symlink_metadata(&path).await.is_ok() {
            anyhow::ensure!(
                w.kind == WorkspaceKind::Clone || !path.join(".git").is_dir(),
                "{} is a repository of its own, not a folder that Turnout made",
                path.display()
            );
            let common = super::publish::common_dir(&path).await.ok();
            self.fetches.stop(&path).await;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let to = path.with_file_name(format!(".deleted-{name}-{}", now_ms()));
            // First: whatever happens next, it is not forgotten.
            self.cache
                .meta_set(&format!("{TRASH}{}", to.display()), "")
                .await?;
            tokio::fs::rename(&path, &to).await?;
            if let Some(common) = common.filter(|_| w.kind == WorkspaceKind::Worktree) {
                let _ = git(&common, &["worktree", "prune"]).await;
            }
            trash = Some(to);
        }
        self.cache.delete_workspace(project_id, branch).await?;
        Ok(trash)
    }
}

/// Validate a per-project folder path on this node (expands `~`, requires absolute).
///
/// The folder may not exist yet (it will be cloned lazily when first needed). If it does exist
/// and is inside a Git repository, it must be the repository root and not already belong to a
/// different Turnout project.
pub async fn validate_project_folder(project_id: ProjectId, path: &str) -> anyhow::Result<PathBuf> {
    let p = crate::config::normalize_user_path(path)?;
    match tokio::fs::metadata(&p).await {
        Ok(m) => {
            anyhow::ensure!(m.is_dir(), "{} is not a directory", p.display());
            if git(&p, &["rev-parse", "--is-inside-work-tree"])
                .await
                .is_ok_and(|s| s.trim() == "true")
            {
                anyhow::ensure!(
                    is_checkout_root(&p).await,
                    "{} is inside a Git repository; pick the repository root instead",
                    p.display()
                );
                if let Ok(url) = git(&p, &["remote", "get-url", TURNOUT_REMOTE]).await
                    && let Some(other) = remote_project_id(&url)
                    && other != project_id.to_string()
                {
                    anyhow::bail!("{} is already used by another Turnout project", p.display());
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(p)
}

fn abs_from_cwd(p: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    crate::config::absolutize(&cwd, p)
}

/// Project id encoded in a loopback git-proxy URL (`http://127.0.0.1:<port>/git/<id>`).
fn remote_project_id(url: &str) -> Option<&str> {
    let (_, rest) = url.trim_end_matches('/').rsplit_once("/git/")?;
    (!rest.is_empty() && !rest.contains('/')).then_some(rest)
}

/// `path` is the top level of a working Git checkout (clone or worktree) — not merely a
/// directory nested inside some *other* repo (e.g. `.dev/code` inside this repo).
async fn is_checkout_root(path: &Path) -> bool {
    if !tokio::fs::try_exists(path.join(".git"))
        .await
        .unwrap_or(false)
    {
        return false;
    }
    let Ok(top) = git(path, &["rev-parse", "--show-toplevel"]).await else {
        return false;
    };
    match (
        tokio::fs::canonicalize(&top).await,
        tokio::fs::canonicalize(path).await,
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Nothing is at `path`, or a repository that Turnout made there for this project.
async fn is_ours(path: &Path, project_id: ProjectId) -> bool {
    let Ok(meta) = tokio::fs::symlink_metadata(path).await else {
        return true;
    };
    // Not recursive: only removes an empty one.
    if meta.is_dir() && tokio::fs::remove_dir(path).await.is_ok() {
        return true;
    }
    is_checkout_root(path).await
        && git(path, &["remote", "get-url", TURNOUT_REMOTE])
            .await
            .is_ok_and(|url| remote_project_id(&url).is_none_or(|id| id == project_id.to_string()))
}

/// Make `path` safe to (re)use as the checkout of `project_id`.
///
/// Returns `true` if it already is a valid checkout of this project (reuse it; callers
/// refresh the `turnout` remote URL, since the git proxy port changes on every daemon
/// start). Anything else at `path` (a leftover or corrupt dir, a file, a checkout whose `turnout`
/// remote points at a different project) is moved aside, never deleted: there may be work in it.
async fn heal_checkout(
    fetches: &Fetches,
    path: &Path,
    project_id: ProjectId,
) -> anyhow::Result<bool> {
    let meta = match tokio::fs::symlink_metadata(path).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let reason = if !meta.is_dir() {
        "not a directory"
    } else if !is_checkout_root(path).await {
        if tokio::fs::remove_dir(path).await.is_ok() {
            return Ok(false); // It was empty.
        }
        "not a git checkout"
    } else {
        let remote = git(path, &["remote", "get-url", TURNOUT_REMOTE]).await.ok();
        match remote.as_deref().and_then(remote_project_id) {
            Some(id) if id != project_id.to_string() => "checkout of another project",
            _ => return Ok(true),
        }
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let aside = path.with_file_name(format!("{name}.old-{}", now_ms()));
    tracing::warn!(path = %path.display(), to = %aside.display(), reason, "moved out of the way");
    fetches.stop(path).await;
    tokio::fs::rename(path, &aside).await?;
    Ok(false)
}

async fn clone(url: &str, dest: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let dest_s = dest.to_string_lossy().into_owned();
    git(
        dest.parent().unwrap_or(Path::new(".")),
        &["clone", "--origin", TURNOUT_REMOTE, url, &dest_s],
    )
    .await?;
    Ok(())
}

/// `url` points at the Hub through this node's git proxy.
fn is_hub_url(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:") && remote_project_id(url).is_some()
}

/// `origin` is the project's origin: added if missing, replaced (or removed) if it points at the
/// Hub or is still the one Turnout set (`turnout.origin`, so a project's new origin reaches its
/// folders), left alone otherwise (a folder that had its own, or one an agent changed). A folder
/// origin only where that folder exists.
pub async fn ensure_origin(repo: &Path, origin_url: Option<&str>) -> anyhow::Result<()> {
    const OURS: &str = "turnout.origin";
    let want = origin_url.filter(|u| match local_path(u) {
        Some(p) => p.is_dir(),
        None => true,
    });
    let cur = git(repo, &["remote", "get-url", "origin"]).await.ok();
    let ours = git(repo, &["config", OURS]).await.ok();
    let replace = cur
        .as_deref()
        .is_some_and(|c| is_hub_url(c) || ours.as_deref() == Some(c) || want == Some(c));
    match (cur, want) {
        (Some(_), _) if !replace => return Ok(()),
        (Some(c), Some(url)) if c == url => {}
        (Some(_), Some(url)) => drop(git(repo, &["remote", "set-url", "origin", url]).await?),
        (Some(_), None) => drop(git(repo, &["remote", "remove", "origin"]).await?),
        (None, Some(url)) => drop(git(repo, &["remote", "add", "origin", url]).await?),
        (None, None) => {}
    }
    // Written only when it changes: every chat start comes here, and each write of the config
    // can collide with another writer (`git_env` waits those out).
    match (want, ours.as_deref()) {
        (Some(url), Some(o)) if o == url => {}
        (Some(url), _) => drop(git(repo, &["config", OURS, url]).await?),
        (None, Some(_)) => drop(git(repo, &["config", "--unset", OURS]).await.ok()),
        (None, None) => {}
    }
    Ok(())
}

/// The folder an origin URL names (`/abs/path`, `file:///abs/path`).
fn local_path(url: &str) -> Option<PathBuf> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        return rest.starts_with('/').then(|| PathBuf::from(rest));
    }
    Path::new(url).is_absolute().then(|| PathBuf::from(url))
}

/// Ask origin what it has (with the node's own credentials; never asks), then let `branch` follow
/// `origin/<branch>` if there is one. A branch that follows the Hub stops doing so: plain `git
/// push` and `git pull` are about origin. Slow or failing hosts only cost the upstream.
pub async fn link_origin(worktree: PathBuf, branch: String, cancel: CancellationToken) {
    let (worktree, branch) = (worktree.as_path(), branch.as_str());
    if git(worktree, &["remote", "get-url", "origin"])
        .await
        .is_err()
    {
        return;
    }
    match fetch_origin(worktree, &cancel).await {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => tracing::info!(error = %e, "origin not fetched"),
    }
    if let Err(e) = set_upstream(worktree, branch).await {
        tracing::warn!(%branch, error = %e, "can't set the upstream");
    }
}

/// `git fetch origin` in a process group of its own, which is killed (with everything git started:
/// remote helpers, `index-pack`) when `cancel` fires or after two minutes, and only then returns.
/// `Ok(false)`: stopped.
async fn fetch_origin(dir: &Path, cancel: &CancellationToken) -> anyhow::Result<bool> {
    use tokio::io::AsyncReadExt;
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["fetch", "--quiet", "--prune", "--no-tags", "origin"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=15",
        )
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut group = Group(child.id());
    let mut stderr = child.stderr.take();
    let finished = async {
        let mut err = String::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut err).await;
        }
        (child.wait().await, err)
    };
    let out = tokio::select! {
        out = finished => Some(out),
        _ = cancel.cancelled() => None,
        _ = tokio::time::sleep(std::time::Duration::from_secs(120)) => {
            tracing::info!(dir = %dir.display(), "fetching origin took too long");
            None
        }
    };
    let Some((status, err)) = out else {
        group.signal(libc::SIGKILL);
        let _ = child.wait().await;
        group.gone().await;
        return Ok(false);
    };
    group.0 = None;
    anyhow::ensure!(status?.success(), "git fetch origin: {}", err.trim());
    Ok(true)
}

/// A process group that is killed when this is dropped, unless it finished.
struct Group(Option<u32>);

impl Group {
    fn signal(&self, sig: i32) -> bool {
        // SAFETY: plain syscall; a pid of 0 would be our own group and never gets here.
        self.0
            .filter(|&id| id > 0)
            .is_some_and(|id| unsafe { libc::killpg(id as i32, sig) } == 0)
    }

    /// Waits (up to 5 s) until none of the group's processes is left; reap the leader first.
    async fn gone(&mut self) {
        for _ in 0..500 {
            if !self.signal(0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

async fn set_upstream(repo: &Path, branch: &str) -> anyhow::Result<()> {
    let key = format!("branch.{branch}.remote");
    let remote = git(repo, &["config", "--get", &key]).await.ok();
    let theirs = format!("refs/remotes/origin/{branch}");
    if git_ok(repo, &["rev-parse", "--verify", "--quiet", &theirs]).await {
        if remote.as_deref() != Some("origin") {
            let to = format!("--set-upstream-to=origin/{branch}");
            git(repo, &["branch", "--quiet", &to, branch]).await?;
        }
    } else if remote.as_deref() == Some(TURNOUT_REMOTE) {
        git(repo, &["branch", "--quiet", "--unset-upstream", branch]).await?;
    }
    Ok(())
}

/// Add or update the `turnout` remote.
pub async fn ensure_remote(repo: &Path, url: &str) -> anyhow::Result<()> {
    match git(repo, &["remote", "get-url", TURNOUT_REMOTE]).await {
        Ok(cur) if cur == url => Ok(()),
        Ok(_) => git(repo, &["remote", "set-url", TURNOUT_REMOTE, url])
            .await
            .map(drop),
        Err(_) => git(repo, &["remote", "add", TURNOUT_REMOTE, url])
            .await
            .map(drop),
    }
}

/// Detach the anchor checkout's `HEAD` so all branches are free for worktrees. On an
/// unborn anchor (empty remote) `HEAD` is parked on a placeholder unborn branch instead.
async fn release_anchor_branch(anchor: &Path) -> anyhow::Result<()> {
    if git(anchor, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .is_err()
    {
        return Ok(()); // already detached
    }
    if super::git::is_unborn(anchor).await {
        git(
            anchor,
            &[
                "symbolic-ref",
                "HEAD",
                &format!("refs/heads/{ANCHOR_UNBORN}"),
            ],
        )
        .await?;
    } else {
        git(anchor, &["checkout", "--quiet", "--detach"]).await?;
    }
    Ok(())
}

/// Move a local branch that is not checked out anywhere up to `turnout/<branch>` when it
/// is strictly behind (the Hub's copy advanced, e.g. pushed from another machine).
async fn fast_forward_local(repo: &Path, branch: &str) {
    let remote = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
    let local = format!("refs/heads/{branch}");
    if git_ok(repo, &["rev-parse", "--verify", "--quiet", &remote]).await
        && git_ok(repo, &["merge-base", "--is-ancestor", &local, &remote]).await
        && let Err(e) = git(repo, &["update-ref", &local, &remote]).await
    {
        tracing::warn!(%branch, error = %e, "fast-forwarding local branch failed");
    }
}

/// Fast-forward `branch` to `commit`. If it is checked out in `worktree` the files follow;
/// if the worktree was switched to something else, only the branch moves.
pub async fn fast_forward(worktree: &Path, branch: &str, commit: &str) -> anyhow::Result<()> {
    if current_branch(worktree).await.as_deref() == Some(branch) {
        git(worktree, &["merge", "--ff-only", "--quiet", commit]).await?;
        return Ok(());
    }
    let local = format!("refs/heads/{branch}");
    let old = git(worktree, &["rev-parse", "--verify", &local]).await?;
    git(worktree, &["merge-base", "--is-ancestor", &old, commit]).await?;
    git(worktree, &["update-ref", &local, commit, &old]).await?;
    Ok(())
}

/// Check `branch` out again in its worktree if something else is there (an agent switched).
/// Stays put if that could lose or mix up work. Returns what is checked out afterwards.
pub async fn return_to_branch(worktree: &Path, branch: &str) -> Option<String> {
    let on = current_branch(worktree).await;
    if on.as_deref() == Some(branch) {
        return on;
    }
    let safe = unfinished(worktree).await.is_none()
        && is_clean(worktree).await.unwrap_or(false)
        // Commits on a detached HEAD that no branch has would be hard to find again.
        && (on.is_some()
            || git(worktree, &["for-each-ref", "--count=1", "--contains", "HEAD"])
                .await
                .is_ok_and(|r| !r.is_empty()));
    if safe && git_ok(worktree, &["checkout", "--quiet", branch, "--"]).await {
        tracing::info!(%branch, was = ?on, "switched the worktree back to its branch");
        return Some(branch.to_owned());
    }
    on
}

async fn branch_exists(repo: &Path, branch: &str) -> bool {
    git_ok(
        repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await
}

/// Start point for a new branch: `turnout/<branch>` if the Hub has it, else the base
/// branch from `turnout/`, local, or `origin/`, else `HEAD`. `None` if the repo has no
/// commit to start from at all (unborn `HEAD`, empty remote).
async fn resolve_start(
    repo: &Path,
    branch: &str,
    base: Option<&str>,
    default_branch: &str,
) -> Option<String> {
    let base = base.unwrap_or(default_branch);
    let candidates = [
        format!("refs/remotes/{TURNOUT_REMOTE}/{branch}"),
        format!("refs/remotes/{TURNOUT_REMOTE}/{base}"),
        format!("refs/heads/{base}"),
        format!("refs/remotes/origin/{base}"),
    ];
    for c in candidates {
        if git_ok(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{c}^{{commit}}"),
            ],
        )
        .await
        {
            return Some(c);
        }
    }
    git(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await
        .ok()
}

async fn checkout_branch(
    repo: &Path,
    branch: &str,
    base: Option<&str>,
    default_branch: &str,
) -> anyhow::Result<()> {
    // `symbolic-ref` (unlike `rev-parse --abbrev-ref`) also works on an unborn HEAD.
    let current = git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await
        .unwrap_or_default();
    if current == branch {
        return Ok(());
    }
    if branch_exists(repo, branch).await {
        git(repo, &["checkout", branch]).await?;
    } else {
        match resolve_start(repo, branch, base, default_branch).await {
            Some(start) => {
                git(repo, &["checkout", "--no-track", "-b", branch, &start]).await?;
            }
            // Empty repo: switch the unborn HEAD to the new branch name.
            None => {
                git(
                    repo,
                    &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// The branch's `.turnout.toml`; defaults when there is none. `Err` says what is wrong with it.
pub async fn load_repo_config(worktree: &Path) -> Result<RepoConfig, String> {
    match tokio::fs::read_to_string(worktree.join(REPO_CONFIG_FILE)).await {
        Ok(s) => RepoConfig::from_toml_str(&s),
        Err(_) => Ok(RepoConfig::default()),
    }
}

/// Like [`load_repo_config`] where nobody is there to tell.
pub async fn read_repo_config(worktree: &Path) -> Option<RepoConfig> {
    load_repo_config(worktree)
        .await
        .inspect_err(|e| tracing::warn!(error = %e, "invalid {REPO_CONFIG_FILE}"))
        .ok()
}

/// Run `.turnout.toml` `setup_cmd` via `sh -c` in the workspace with the chat's variables, as a
/// process of the chat ([`super::procs`]); `started` gets its process group. Returns the end of
/// its output, or of its errors. Dropping the future kills it.
pub async fn run_setup_cmd(
    dir: &Path,
    cmd: &str,
    env: &[(String, String)],
    started: impl FnOnce(u32),
) -> Result<String, String> {
    tracing::info!(dir = %dir.display(), cmd, "running setup_cmd");
    // One pipe for both streams keeps them in order.
    let argv = ["sh", "-c", "exec 2>&1; eval \"$0\"", cmd].map(String::from);
    let mut c = super::procs::command(argv.to_vec(), dir, env);
    c.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let child = c.spawn().map_err(|e| e.to_string())?;
    if let Some(id) = child.id() {
        started(id);
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    let text = tail(&String::from_utf8_lossy(&out.stdout), 8 * 1024);
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{text}\n({})", out.status).trim_start().to_owned())
    }
}

fn tail(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() <= max {
        return s.to_owned();
    }
    let mut at = s.len() - max;
    while !s.is_char_boundary(at) {
        at += 1;
    }
    format!("…{}", &s[at..])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use turnout_protocol::ids::ProjectId;

    pub(crate) async fn init_repo(dir: &Path) {
        tokio::fs::create_dir_all(dir).await.unwrap();
        git(dir, &["init", "-q", "-b", "main"]).await.unwrap();
        git(dir, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        git(dir, &["config", "user.name", "t"]).await.unwrap();
        git(dir, &["config", "commit.gpgsign", "false"])
            .await
            .unwrap();
        tokio::fs::write(dir.join("README.md"), "hello\n")
            .await
            .unwrap();
        tokio::fs::write(
            dir.join(REPO_CONFIG_FILE),
            "setup_cmd = \"echo $TURNOUT_PORT_RANGE_START > .setup-ran\"\n",
        )
        .await
        .unwrap();
        tokio::fs::write(dir.join(".gitignore"), ".setup-ran\n")
            .await
            .unwrap();
        git(dir, &["add", "."]).await.unwrap();
        git(dir, &["commit", "-q", "-m", "init"]).await.unwrap();
    }

    pub(crate) fn project(name: &str, origin: &Path) -> Project {
        Project {
            id: ProjectId::new(),
            name: name.into(),
            bare_repo_path: String::new(),
            origin_url: Some(origin.display().to_string()),
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: 0,
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(branch_slug("main"), "main");
        assert_eq!(branch_slug("feat-a"), "feat-a");
        let s = branch_slug("feat/a");
        assert!(
            s.starts_with("feat-a-") && s.len() == "feat-a-".len() + 6,
            "{s}"
        );
        assert_ne!(branch_slug("feat/a"), branch_slug("feat-a"));
        assert_eq!(branch_slug("feat/a"), branch_slug("feat/a"));
        assert!(!branch_slug("../../etc").contains('/'));
    }

    /// Waits until `branch` follows `want` (or nothing), as `link_origin` sets it in the background.
    async fn upstream_becomes(repo: &Path, branch: &str, want: Option<&str>) {
        let spec = format!("{branch}@{{upstream}}");
        for _ in 0..200 {
            let now = git(repo, &["rev-parse", "--abbrev-ref", &spec]).await.ok();
            if now.as_deref() == want {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{branch} never followed {want:?}");
    }

    #[tokio::test]
    async fn origin_is_the_real_upstream() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        git(&origin, &["branch", "feat/up"]).await.unwrap();
        // The Hub's mirror, reached as `turnout`.
        let hub = tmp.path().join("hub.git");
        let (o, h) = (origin.display().to_string(), hub.display().to_string());
        git(tmp.path(), &["clone", "-q", "--bare", &o, &h])
            .await
            .unwrap();
        let p = project("demo", &origin);

        for tier in [IsolationTier::Host, IsolationTier::Sandboxed] {
            let code_root = tmp.path().join(format!("code-{tier}"));
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root, tier, cache);
            let ws = mgr.ensure(&p, "feat/up", None, Some(&h)).await.unwrap();
            let url = async |r: &str| git(&ws.path, &["remote", "get-url", r]).await.unwrap();
            assert_eq!(url("origin").await, o, "{tier}");
            assert_eq!(url(TURNOUT_REMOTE).await, h, "{tier}");
            // Origin has the branch: `git push` / `git pull` / `git status` are about it.
            upstream_becomes(&ws.path, "feat/up", Some("origin/feat/up")).await;
            // Origin doesn't: no upstream at all (not the Hub's), the first push makes one.
            let b = format!("feat/new-{tier}");
            let new = mgr.ensure(&p, &b, None, Some(&h)).await.unwrap();
            link_origin(new.path.clone(), b.clone(), CancellationToken::new()).await;
            upstream_becomes(&new.path, &b, None).await;
            let auto = git(&new.path, &["config", "push.autoSetupRemote"]).await;
            assert_eq!(auto.unwrap(), "true", "{tier}");
            git(&new.path, &["push", "-q"]).await.unwrap();
            assert!(git_ok(&origin, &["rev-parse", "--verify", &b]).await);
            upstream_becomes(&new.path, &b, Some(&format!("origin/{b}"))).await;
        }
    }

    /// A fetch of origin that hangs (here: a host that never answers) is stopped, with the
    /// processes git started for it, before its folder is taken away.
    #[tokio::test]
    async fn folders_are_removed_only_after_their_fetches_stopped() {
        use tokio::io::AsyncReadExt;
        let tmp = tempfile::tempdir().unwrap();
        let hub = tmp.path().join("hub");
        init_repo(&hub).await;
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut p = project("demo", &hub);
        p.origin_url = Some(format!("http://{}/r.git", silent.local_addr().unwrap()));
        let h = hub.display().to_string();
        for tier in [IsolationTier::Host, IsolationTier::Sandboxed] {
            let code_root = tmp.path().join(format!("code-{tier}"));
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root.clone(), tier, cache);
            let ws = mgr.ensure(&p, "feat/f", None, Some(&h)).await.unwrap();
            // git-remote-http, two processes below the daemon, is waiting for an answer.
            let (mut conn, _) = silent.accept().await.unwrap();
            let t = std::time::Instant::now();
            let trash = mgr.remove(p.id, "feat/f").await.unwrap().unwrap();
            assert!(t.elapsed() < std::time::Duration::from_secs(10));
            assert!(!ws.path.exists());
            let mut buf = vec![0; 4096];
            while conn.read(&mut buf).await.is_ok_and(|n| n > 0) {}
            tokio::fs::remove_dir_all(&trash).await.unwrap();
            // The same for everything under a folder (the anchor, the code root).
            mgr.ensure(&p, "feat/g", None, Some(&h)).await.unwrap();
            let (mut conn, _) = silent.accept().await.unwrap();
            mgr.stop_fetches(&code_root).await;
            while conn.read(&mut buf).await.is_ok_and(|n| n > 0) {}
            tokio::fs::remove_dir_all(&code_root).await.unwrap();
        }
    }

    #[tokio::test]
    async fn origin_is_left_alone_unless_turnout_set_it() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo).await;
        let get = async || git(&repo, &["remote", "get-url", "origin"]).await.ok();
        let hub = "http://127.0.0.1:4567/git/0193f2a0-0000-7000-8000-000000000000";

        ensure_origin(&repo, None).await.unwrap();
        assert_eq!(get().await, None);
        ensure_origin(&repo, Some("git@gitlab.com:g/r.git"))
            .await
            .unwrap();
        assert_eq!(get().await.as_deref(), Some("git@gitlab.com:g/r.git"));
        // The user's (or an agent's) own stays.
        git(
            &repo,
            &["remote", "set-url", "origin", "git@gitlab.com:me/fork.git"],
        )
        .await
        .unwrap();
        ensure_origin(&repo, Some("git@gitlab.com:g/r.git"))
            .await
            .unwrap();
        assert_eq!(get().await.as_deref(), Some("git@gitlab.com:me/fork.git"));
        // One that points at the Hub never stays.
        git(&repo, &["remote", "set-url", "origin", hub])
            .await
            .unwrap();
        ensure_origin(&repo, Some("https://gitlab.com/g/r.git"))
            .await
            .unwrap();
        assert_eq!(get().await.as_deref(), Some("https://gitlab.com/g/r.git"));
        // A folder origin only where the folder is.
        git(&repo, &["remote", "set-url", "origin", hub])
            .await
            .unwrap();
        ensure_origin(&repo, Some("/nowhere/on/this/node"))
            .await
            .unwrap();
        assert_eq!(get().await, None);
        let here = tmp.path().display().to_string();
        ensure_origin(&repo, Some(&format!("file://{here}")))
            .await
            .unwrap();
        assert_eq!(get().await, Some(format!("file://{here}")));
        // The project got another origin: the one Turnout set follows, then goes.
        ensure_origin(&repo, Some("git@github.com:g/new.git"))
            .await
            .unwrap();
        assert_eq!(get().await.as_deref(), Some("git@github.com:g/new.git"));
        ensure_origin(&repo, None).await.unwrap();
        assert_eq!(get().await, None);
    }

    #[tokio::test]
    async fn creates_sibling_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let code_root = tmp.path().join("code");
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(code_root.clone(), IsolationTier::Host, cache);
        let p = project("demo", &origin);

        let ws = mgr.ensure(&p, "feat/x", None, None).await.unwrap();
        assert!(ws.created);
        assert_eq!(ws.kind, WorkspaceKind::Worktree);
        assert_eq!(
            ws.path,
            code_root.join("demo-turnout").join(branch_slug("feat/x"))
        );
        // Anchor stays on main (the default branch), worktree is on the new branch.
        assert_eq!(
            git(
                &code_root.join("demo"),
                &["rev-parse", "--abbrev-ref", "HEAD"]
            )
            .await
            .unwrap(),
            "main"
        );
        assert_eq!(
            git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "feat/x"
        );
        // setup_cmd sees the chat's variables, in a group of its own.
        let cfg = load_repo_config(&ws.path).await.unwrap();
        let env = [("TURNOUT_PORT_RANGE_START".to_owned(), "20010".to_owned())];
        let mut group = None;
        run_setup_cmd(&ws.path, cfg.setup_cmd.as_deref().unwrap(), &env, |g| {
            group = Some(g)
        })
        .await
        .unwrap();
        assert!(group.is_some());
        assert_eq!(
            tokio::fs::read_to_string(ws.path.join(".setup-ran"))
                .await
                .unwrap()
                .trim(),
            "20010"
        );
        let err = run_setup_cmd(&ws.path, "echo out; echo oops >&2; exit 3", &[], |_| {})
            .await
            .unwrap_err();
        assert!(err.starts_with("out\noops") && err.contains('3'), "{err}");
        tokio::fs::write(ws.path.join(REPO_CONFIG_FILE), "setup = 1")
            .await
            .unwrap();
        assert!(
            load_repo_config(&ws.path)
                .await
                .unwrap_err()
                .contains("setup")
        );

        // Idempotent: same path, not re-created.
        let again = mgr.ensure(&p, "feat/x", None, None).await.unwrap();
        assert!(!again.created);

        let ws2 = mgr.ensure(&p, "feat/y", None, None).await.unwrap();
        assert_ne!(ws2.path, ws.path);

        let trash = mgr.remove(p.id, "feat/y").await.unwrap().unwrap();
        assert!(trash.join("README.md").exists());
        assert!(!ws2.path.exists());
        assert!(mgr.get(p.id, "feat/y").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn sandbox_branches_get_their_own_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let code_root = tmp.path().join("code");
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(code_root.clone(), IsolationTier::Sandboxed, cache.clone());
        let p = project("demo", &origin);
        let head = async |path: &Path| git(path, &["branch", "--show-current"]).await.unwrap();

        // Old layout: the project's only clone, shared by two branches.
        let old = code_root.join("demo");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "-o",
                TURNOUT_REMOTE,
                &origin.display().to_string(),
                &old.display().to_string(),
            ],
        )
        .await
        .unwrap();
        git(&old, &["switch", "-q", "-c", "feat/a"]).await.unwrap();
        for branch in ["feat/a", "feat/b"] {
            cache
                .upsert_workspace(&LocalWorkspace {
                    project_id: p.id,
                    branch: branch.into(),
                    path: old.display().to_string(),
                    kind: WorkspaceKind::Clone,
                })
                .await
                .unwrap();
        }
        let a = mgr.ensure(&p, "feat/a", None, None).await.unwrap();
        let b = mgr.ensure(&p, "feat/b", None, None).await.unwrap();
        assert_eq!(a.path, old);
        assert_ne!(b.path, old);
        assert_eq!(head(&a.path).await, "feat/a");
        assert_eq!(head(&b.path).await, "feat/b");
    }

    #[tokio::test]
    async fn a_renamed_branch_keeps_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr =
            WorkspaceManager::new(tmp.path().join("code"), IsolationTier::Host, cache.clone());
        let p = project("demo", &origin);
        let x = mgr.ensure(&p, "feat/x", None, None).await.unwrap();
        git(&x.path, &["branch", "-m", "feat/x", "feat/y"])
            .await
            .unwrap();
        cache
            .rename_branch(p.id, "feat/x", "feat/y", &[])
            .await
            .unwrap();

        let y = mgr.ensure(&p, "feat/y", None, None).await.unwrap();
        assert_eq!(y.path, x.path);
        assert!(!y.created);
    }

    #[tokio::test]
    async fn custom_worktree_root_places_worktrees_under_repo_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let code_root = tmp.path().join("code");
        let wt_root = tmp.path().join("trees");
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(code_root.clone(), IsolationTier::Host, cache);
        let p = project("demo", &origin);
        assert_eq!(
            mgr.workspace_path(&p, "feat/x").await.unwrap(),
            code_root.join("demo-turnout").join(branch_slug("feat/x"))
        );

        mgr.set_roots(code_root.clone(), Some(wt_root.clone()));
        let ws = mgr.ensure(&p, "feat/x", None, None).await.unwrap();
        assert!(ws.created);
        assert_eq!(ws.path, wt_root.join("demo").join(branch_slug("feat/x")));
        assert!(ws.path.join(".git").exists());
        // Anchor still lives under code_root.
        assert!(code_root.join("demo").join(".git").is_dir());
        assert!(!code_root.join("demo-turnout").exists());
        assert_eq!(
            git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "feat/x"
        );
        mgr.remove(p.id, "feat/x").await.unwrap();
        assert!(!ws.path.exists());

        // Back to the default sibling layout: default branch is the main folder, others are worktrees.
        mgr.set_roots(code_root.clone(), None);
        assert_eq!(mgr.roots().worktree_root, None);
        assert_eq!(
            mgr.workspace_path(&p, "main").await.unwrap(),
            code_root.join("demo")
        );
        assert_eq!(
            mgr.workspace_path(&p, "feat/z").await.unwrap(),
            code_root.join("demo-turnout").join(branch_slug("feat/z"))
        );
    }

    /// `abs` expressed relative to the current dir (via `..`), without `set_current_dir`.
    fn relative_to_cwd(abs: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        let mut rel = PathBuf::new();
        for _ in cwd.components().skip(1) {
            rel.push("..");
        }
        rel.join(abs.strip_prefix("/").unwrap())
    }

    #[test]
    fn remote_project_ids() {
        assert_eq!(
            remote_project_id("http://127.0.0.1:50525/git/abc"),
            Some("abc")
        );
        assert_eq!(
            remote_project_id("http://127.0.0.1:1/git/abc/"),
            Some("abc")
        );
        assert_eq!(remote_project_id("/tmp/origin"), None);
        assert_eq!(remote_project_id("https://github.com/o/r.git"), None);
    }

    #[tokio::test]
    async fn relative_code_root_never_double_nests() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let abs_root = tmp.path().join("code");
        let rel_root = relative_to_cwd(&abs_root);
        assert!(rel_root.is_relative());
        let url = origin.display().to_string();
        for tier in [IsolationTier::Sandboxed, IsolationTier::Host] {
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(rel_root.clone(), tier, cache);
            assert!(mgr.code_root().is_absolute());
            let p = project("demo", &origin);
            let ws = mgr.ensure(&p, "feat/r", None, Some(&url)).await.unwrap();
            assert!(ws.path.is_absolute() && ws.path.starts_with(&abs_root));
            assert!(ws.path.join(".git").exists());
            mgr.stop_fetches(&abs_root).await;
            tokio::fs::remove_dir_all(&abs_root).await.unwrap();
        }
        // Nothing was created under `<code_root>/<relative code_root>`.
        let mut rd = tokio::fs::read_dir(tmp.path()).await.unwrap();
        while let Some(e) = rd.next_entry().await.unwrap() {
            assert_eq!(e.file_name(), "origin", "unexpected {:?}", e.path());
        }
    }

    #[tokio::test]
    async fn recovers_from_non_git_dir_at_checkout_path() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        // code_root nested inside an unrelated repo (like `.dev/code` inside TurnoutCode):
        // `git rev-parse` succeeds in the stale dir, but it's not a checkout root.
        let outer = tmp.path().join("outer");
        init_repo(&outer).await;
        let url = origin.display().to_string();
        for tier in [IsolationTier::Sandboxed, IsolationTier::Host] {
            let code_root = outer.join("code");
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root.clone(), tier, cache);
            let p = project("demo", &origin);
            // Leftover junk at the clone/anchor path and the worktree path.
            let anchor = mgr.anchor_path(&p).await.unwrap();
            for dir in [anchor, mgr.workspace_path(&p, "feat/j").await.unwrap()] {
                tokio::fs::create_dir_all(dir.join("sub")).await.unwrap();
                tokio::fs::write(dir.join("junk.txt"), "x").await.unwrap();
            }
            let ws = mgr.ensure(&p, "feat/j", None, Some(&url)).await.unwrap();
            assert!(ws.created);
            assert!(!ws.path.join("junk.txt").exists());
            let beside = std::fs::read_dir(ws.path.parent().unwrap()).unwrap();
            let kept = beside.filter(|e| e.as_ref().unwrap().path().join("junk.txt").exists());
            assert_eq!(kept.count(), 1);
            assert!(ws.path.join("README.md").exists());
            assert_eq!(
                git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .await
                    .unwrap(),
                "feat/j"
            );
            mgr.stop_fetches(&code_root).await;
            tokio::fs::remove_dir_all(&code_root).await.unwrap();
        }
    }

    #[tokio::test]
    async fn reuses_checkout_when_proxy_url_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let url1 = origin.display().to_string();
        let url2 = format!("file://{}", origin.display());
        for tier in [IsolationTier::Sandboxed, IsolationTier::Host] {
            let code_root = tmp.path().join("code");
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root.clone(), tier, cache);
            let p = project("demo", &origin);
            let ws = mgr.ensure(&p, "feat/u", None, Some(&url1)).await.unwrap();
            assert!(ws.created);
            tokio::fs::write(ws.path.join("dirty.txt"), "keep me")
                .await
                .unwrap();
            // Daemon restart: new proxy port -> new URL; the cache forgot the workspace.
            mgr.stop_fetches(&code_root).await;
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root.clone(), tier, cache);
            let again = mgr.ensure(&p, "feat/u", None, Some(&url2)).await.unwrap();
            assert!(!again.created, "{tier:?}");
            assert_eq!(again.path, ws.path);
            assert!(again.path.join("dirty.txt").exists());
            assert_eq!(
                git(&ws.path, &["remote", "get-url", TURNOUT_REMOTE])
                    .await
                    .unwrap(),
                url2
            );
            mgr.stop_fetches(&code_root).await;
            tokio::fs::remove_dir_all(&code_root).await.unwrap();
        }
    }

    #[tokio::test]
    async fn never_takes_the_folder_of_somebody_else() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let root = tmp.path().join("code");
        // What the user has there: a repository and a plain folder, named like the projects.
        init_repo(&root.join("mine")).await;
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/todo.txt"), "x").unwrap();
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(root.clone(), IsolationTier::Host, cache);
        let url = origin.display().to_string();
        let mut paths = vec![];
        for name in ["mine", "notes", "twin", "twin"] {
            let p = project(name, &origin);
            let ws = mgr.ensure(&p, "main", None, Some(&url)).await;
            paths.push(ws.unwrap().path);
            // The same again.
            let again = mgr.ensure(&p, "main", None, Some(&url)).await;
            let again = again.unwrap();
            assert!(!again.created);
            assert_eq!(&again.path, paths.last().unwrap());
        }
        paths.dedup();
        assert_eq!(paths.len(), 4);
        assert!(paths.iter().all(|p| p.join("README.md").exists()));
        assert_eq!(paths[2], root.join("twin"));
        let mine = root.join("mine");
        assert_eq!(
            git(&mine, &["symbolic-ref", "--short", "HEAD"])
                .await
                .unwrap(),
            "main"
        );
        assert_eq!(git(&mine, &["remote"]).await.unwrap(), "");
        assert!(root.join("notes/todo.txt").exists());
    }

    #[tokio::test]
    async fn reclones_checkout_of_another_project() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let url = origin.display().to_string();
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(tmp.path().join("code"), IsolationTier::Sandboxed, cache);
        let p = project("demo", &origin);
        let ws = mgr.ensure(&p, "main", None, Some(&url)).await.unwrap();
        tokio::fs::write(ws.path.join("foreign.txt"), "x")
            .await
            .unwrap();
        let other = format!("http://127.0.0.1:9/git/{}", ProjectId::new());
        git(&ws.path, &["remote", "set-url", TURNOUT_REMOTE, &other])
            .await
            .unwrap();
        let again = mgr.ensure(&p, "main", None, Some(&url)).await.unwrap();
        assert!(again.created);
        assert!(!again.path.join("foreign.txt").exists());
        assert_eq!(
            git(&again.path, &["remote", "get-url", TURNOUT_REMOTE])
                .await
                .unwrap(),
            url
        );
    }

    #[tokio::test]
    async fn default_branch_uses_main_folder_and_other_branches_use_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let code_root = tmp.path().join("code");
        let mgr = WorkspaceManager::new(
            code_root.clone(),
            IsolationTier::Host,
            LocalCache::in_memory().await.unwrap(),
        );
        let p = project("demo", &origin);
        let main = mgr.ensure(&p, "main", None, None).await.unwrap();
        assert_eq!(main.path, code_root.join("demo"));
        assert_eq!(
            main.artifacts,
            code_root.join("demo-turnout").join(ARTIFACTS_DIR)
        );
        assert_eq!(
            git(&main.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "main"
        );
        let feat = mgr.ensure(&p, "feat/a", Some("main"), None).await.unwrap();
        assert_eq!(
            feat.path,
            code_root.join("demo-turnout").join(branch_slug("feat/a"))
        );
        assert_eq!(
            git(&feat.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "feat/a"
        );
        // Main folder stays untouched on main.
        assert_eq!(
            git(&main.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "main"
        );
    }

    #[tokio::test]
    async fn remembered_project_folder_adopts_existing_clone_and_falls_back_when_unset() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let existing = tmp.path().join("elsewhere").join("my-repo");
        init_repo(&existing).await;
        tokio::fs::write(existing.join("local-work.txt"), "hi")
            .await
            .unwrap();

        let code_root = tmp.path().join("code");
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(code_root.clone(), IsolationTier::Host, cache.clone());
        let p = project("demo", &origin);

        // Without an override, defaults to `<code_root>/<repo>`.
        assert_eq!(mgr.anchor_path(&p).await.unwrap(), code_root.join("demo"));

        // Remember the existing clone elsewhere on disk.
        let validated = validate_project_folder(p.id, &existing.display().to_string())
            .await
            .unwrap();
        cache
            .set_project_folder(p.id, &validated.display().to_string())
            .await
            .unwrap();

        // Default branch runs directly in the remembered folder without clobbering uncommitted files.
        let main = mgr.ensure(&p, "main", None, None).await.unwrap();
        assert_eq!(main.path, existing);
        assert!(!main.created);
        assert!(existing.join("local-work.txt").exists());
        assert!(!code_root.exists());

        // Other branches get sibling worktrees next to the remembered folder.
        let feat = mgr.ensure(&p, "feat/b", Some("main"), None).await.unwrap();
        assert_eq!(
            feat.path,
            tmp.path()
                .join("elsewhere")
                .join("my-repo-turnout")
                .join(branch_slug("feat/b"))
        );
        assert_eq!(
            git(&feat.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "feat/b"
        );
    }

    #[tokio::test]
    async fn unborn_remote_never_crashes() {
        // A remote with no commits at all: worktrees / clones start on an unborn branch.
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("empty.git");
        git(
            tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        )
        .await
        .unwrap();
        let p = project("empty", &origin);
        for tier in [IsolationTier::Host, IsolationTier::Sandboxed] {
            let mgr = WorkspaceManager::new(
                tmp.path().join(format!("code-{}", tier.as_str())),
                tier,
                LocalCache::in_memory().await.unwrap(),
            );
            for branch in ["main", "feat/b"] {
                let ws = mgr
                    .ensure(&p, branch, Some("main"), None)
                    .await
                    .unwrap_or_else(|e| panic!("{tier:?} {branch}: {e:#}"));
                assert_eq!(
                    git(&ws.path, &["symbolic-ref", "--short", "HEAD"])
                        .await
                        .unwrap(),
                    branch
                );
                assert_eq!(super::super::git::head_commit(&ws.path).await.unwrap(), "");
            }
        }
    }

    #[tokio::test]
    async fn sandboxed_uses_plain_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(tmp.path().join("code"), IsolationTier::Sandboxed, cache);
        let p = project("demo", &origin);
        let url = origin.display().to_string();
        let ws = mgr.ensure(&p, "feat/z", None, Some(&url)).await.unwrap();
        assert_eq!(ws.kind, WorkspaceKind::Clone);
        assert!(ws.path.starts_with(tmp.path().join("code/demo-turnout")));
        assert_eq!(
            git(&ws.path, &["remote", "get-url", TURNOUT_REMOTE])
                .await
                .unwrap(),
            url
        );
        assert_eq!(
            git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "feat/z"
        );
    }
}
