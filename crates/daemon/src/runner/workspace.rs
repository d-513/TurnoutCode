//! Workspaces: sibling `git worktree` at `<code_root>/<repo>-turnout/<branch-slug>` (or
//! `<worktree_root>/<repo>/<branch-slug>` when a worktree root is configured) on
//! hosts, plain `git clone` from the `turnout` remote on ephemeral VMs; port slots via
//! `turnout_protocol::ports`; `.turnout.toml` `setup_cmd`. OWNER: W4.

use super::git::{current_branch, git, git_ok, is_clean, unfinished};
use crate::local_cache::{LocalCache, LocalWorkspace};
use std::path::{Path, PathBuf};
use turnout_protocol::{
    config::{REPO_CONFIG_FILE, RepoConfig},
    ids::{NodeId, ProjectId},
    model::{IsolationTier, Project, Workspace, WorkspaceKind},
    now_ms,
    ports::{PORTS_PER_SLOT, port_env, port_offset},
};

/// Name of the Git remote that points at the Hub (via the loopback git proxy).
pub const TURNOUT_REMOTE: &str = "turnout";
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
        .github_repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&project.name);
    let slug = branch_slug(base);
    if slug.is_empty() {
        project.id.to_string()
    } else {
        slug
    }
}

/// All env vars injected into harness / PTY / setup processes of a workspace: the
/// blueprint set (`PORT`, `API_PORT`, `DB_PORT`, `TURNOUT_PORT_OFFSET`) plus
/// `TURNOUT_SLOT_ID`, `TURNOUT_PORT_RANGE_START`/`_END`, and `TURNOUT_VNC_PORT`
/// (last port of the block, used by the headless WayVNC).
pub fn workspace_env(slot_id: u16) -> Option<Vec<(String, String)>> {
    let offset = port_offset(slot_id)?;
    let mut env: Vec<(String, String)> = port_env(slot_id)?
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    env.push(("TURNOUT_SLOT_ID".into(), slot_id.to_string()));
    env.push(("TURNOUT_PORT_RANGE_START".into(), offset.to_string()));
    env.push((
        "TURNOUT_PORT_RANGE_END".into(),
        (offset + PORTS_PER_SLOT - 1).to_string(),
    ));
    env.push(("TURNOUT_VNC_PORT".into(), vnc_port(slot_id)?.to_string()));
    Some(env)
}

/// Port of the workspace's VNC server (last port of its block).
pub fn vnc_port(slot_id: u16) -> Option<u16> {
    Some(port_offset(slot_id)? + PORTS_PER_SLOT - 1)
}

/// A ready workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub project_id: ProjectId,
    pub branch: String,
    pub path: PathBuf,
    pub slot_id: u16,
    pub kind: WorkspaceKind,
    /// Created by this call (setup_cmd ran).
    pub created: bool,
}

impl WorkspaceInfo {
    pub fn env(&self) -> Vec<(String, String)> {
        workspace_env(self.slot_id).unwrap_or_default()
    }
    pub fn to_wire(&self, node_id: NodeId) -> Workspace {
        Workspace {
            node_id,
            project_id: self.project_id,
            branch: self.branch.clone(),
            path: self.path.display().to_string(),
            slot_id: i64::from(self.slot_id),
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
        }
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

    fn code_root(&self) -> PathBuf {
        self.roots().code_root
    }

    pub fn kind(&self) -> WorkspaceKind {
        match self.tier {
            IsolationTier::Host => WorkspaceKind::Worktree,
            IsolationTier::Sandboxed => WorkspaceKind::Clone,
        }
    }

    pub fn anchor_path(&self, project: &Project) -> PathBuf {
        self.code_root().join(repo_dir_name(project))
    }

    /// Where the workspace for `(project, branch)` lives.
    pub fn workspace_path(&self, project: &Project, branch: &str) -> PathBuf {
        let roots = self.roots();
        match self.kind() {
            // A sandbox has one clone per branch: branches run side by side there too.
            WorkspaceKind::Worktree | WorkspaceKind::Clone => match &roots.worktree_root {
                Some(wt) => wt.join(repo_dir_name(project)).join(branch_slug(branch)),
                None => roots
                    .code_root
                    .join(format!("{}-turnout", repo_dir_name(project)))
                    .join(branch_slug(branch)),
            },
        }
    }

    pub async fn get(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<WorkspaceInfo>> {
        Ok(self
            .cache
            .workspace(project_id, branch)
            .await?
            .map(|w| WorkspaceInfo {
                project_id: w.project_id,
                branch: w.branch,
                path: PathBuf::from(w.path),
                slot_id: w.slot_id,
                kind: w.kind,
                created: false,
            }))
    }

    /// Create (or reuse) the workspace for `(project, branch)`.
    ///
    /// * `slot_hint`: slot assigned by the Hub; used if free locally.
    /// * `remote_url`: loopback URL of the Hub bare repo (`turnout` remote). Falls back to
    ///   `project.origin_url` for the very first clone when absent.
    /// * `base_branch`: start point for a new branch (default: `project.default_branch`).
    pub async fn ensure(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        slot_hint: Option<u16>,
        remote_url: Option<&str>,
    ) -> anyhow::Result<WorkspaceInfo> {
        let _guard = self.lock.lock().await;
        let existing = self.cache.workspace(project.id, branch).await?;
        let path = match &existing {
            // Sandboxes from before clones were per branch: stay where the work is, but only
            // for the branch that is really checked out there.
            Some(w)
                if w.kind == WorkspaceKind::Clone
                    && git(Path::new(&w.path), &["symbolic-ref", "--short", "HEAD"])
                        .await
                        .is_ok_and(|b| b == branch) =>
            {
                PathBuf::from(&w.path)
            }
            _ => self.workspace_path(project, branch),
        };

        let slot_id = match &existing {
            Some(w) => w.slot_id,
            None => match slot_hint.filter(|s| port_offset(*s).is_some()) {
                Some(s) if self.cache.slot_owner(s).await?.is_none() => s,
                _ => self.cache.free_slot().await?,
            },
        };

        let created = !heal_checkout(&path, project.id).await?;
        if created {
            match self.kind() {
                WorkspaceKind::Worktree => {
                    self.create_worktree(project, branch, base_branch, &path, remote_url)
                        .await?
                }
                WorkspaceKind::Clone => {
                    self.create_clone(project, branch, base_branch, &path, remote_url)
                        .await?
                }
            }
        } else if let Some(url) = remote_url {
            ensure_remote(&path, url).await?;
        }

        let info = WorkspaceInfo {
            project_id: project.id,
            branch: branch.to_owned(),
            path: path.clone(),
            slot_id,
            kind: self.kind(),
            created,
        };
        self.cache
            .upsert_workspace(&LocalWorkspace {
                project_id: project.id,
                branch: branch.to_owned(),
                path: path.display().to_string(),
                slot_id,
                kind: info.kind,
            })
            .await?;
        Ok(info)
    }

    async fn create_worktree(
        &self,
        project: &Project,
        branch: &str,
        base_branch: Option<&str>,
        path: &Path,
        remote_url: Option<&str>,
    ) -> anyhow::Result<()> {
        let anchor = self.anchor_path(project);
        if !heal_checkout(&anchor, project.id).await? {
            let url = remote_url
                .or(project.origin_url.as_deref())
                .ok_or_else(|| anyhow::anyhow!("no remote to clone {} from", project.name))?;
            clone(url, &anchor).await?;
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
        // The anchor never holds a branch, otherwise `worktree add <path> <branch>` fails
        // with "'<branch>' is already used by worktree" (e.g. the default branch right
        // after the initial clone).
        release_anchor_branch(&anchor).await?;
        let path_s = path.to_string_lossy().into_owned();
        if branch_exists(&anchor, branch).await {
            fast_forward_local(&anchor, branch).await;
            git(&anchor, &["worktree", "add", &path_s, branch]).await?;
        } else {
            match resolve_start(&anchor, branch, base_branch, &project.default_branch).await {
                Some(start) => {
                    git(&anchor, &["worktree", "add", "-b", branch, &path_s, &start]).await?;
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
        if !heal_checkout(path, project.id).await? {
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let path_s = path.to_string_lossy().into_owned();
            git(
                path.parent().unwrap_or(Path::new(".")),
                &["clone", "--origin", TURNOUT_REMOTE, url, &path_s],
            )
            .await?;
        }
        checkout_branch(path, branch, base_branch, &project.default_branch).await
    }

    /// Remove a workspace (worktree or clone dir) and forget its slot.
    pub async fn remove(&self, project: &Project, branch: &str) -> anyhow::Result<()> {
        let _guard = self.lock.lock().await;
        if let Some(w) = self.cache.workspace(project.id, branch).await? {
            let path = PathBuf::from(&w.path);
            if w.kind == WorkspaceKind::Worktree {
                let anchor = self.anchor_path(project);
                let p = path.to_string_lossy().into_owned();
                if git(&anchor, &["worktree", "remove", "--force", &p])
                    .await
                    .is_err()
                {
                    let _ = tokio::fs::remove_dir_all(&path).await;
                    let _ = git(&anchor, &["worktree", "prune"]).await;
                }
            } else {
                let _ = tokio::fs::remove_dir_all(&path).await;
            }
            self.cache.delete_workspace(project.id, branch).await?;
        }
        Ok(())
    }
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

/// Make `path` safe to (re)use as the checkout of `project_id`.
///
/// Returns `true` if it already is a valid checkout of this project (reuse it; callers
/// refresh the `turnout` remote URL, since the git proxy port changes on every daemon
/// start). Anything else at `path` — a leftover/partial/empty/corrupt dir, a plain file,
/// or a checkout whose `turnout` remote points at a different project — is deleted so a
/// fresh clone / worktree can take its place; returns `false`.
async fn heal_checkout(path: &Path, project_id: ProjectId) -> anyhow::Result<bool> {
    let meta = match tokio::fs::symlink_metadata(path).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let reason = if !meta.is_dir() {
        "not a directory"
    } else if !is_checkout_root(path).await {
        "not a git checkout"
    } else {
        let remote = git(path, &["remote", "get-url", TURNOUT_REMOTE]).await.ok();
        match remote.as_deref().and_then(remote_project_id) {
            Some(id) if id != project_id.to_string() => "checkout of another project",
            _ => return Ok(true),
        }
    };
    tracing::warn!(path = %path.display(), reason, "removing stale workspace dir");
    if meta.is_dir() {
        tokio::fs::remove_dir_all(path).await?;
    } else {
        tokio::fs::remove_file(path).await?;
    }
    Ok(false)
}

async fn clone(url: &str, dest: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let dest_s = dest.to_string_lossy().into_owned();
    git(
        dest.parent().unwrap_or(Path::new(".")),
        &["clone", url, &dest_s],
    )
    .await?;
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

/// Fast-forward a branch to the Hub's copy if it is strictly behind. Git keeps local changes
/// and refuses if they overlap; then the worktree simply stays as it is.
pub async fn catch_up(worktree: &Path, branch: &str) {
    if let Err(e) = git(worktree, &["fetch", "--quiet", TURNOUT_REMOTE]).await {
        tracing::debug!(error = %e, "fetch before catching up failed");
        return;
    }
    let remote = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
    let local = format!("refs/heads/{branch}");
    if git_ok(worktree, &["merge-base", "--is-ancestor", &remote, &local]).await
        || !git_ok(worktree, &["merge-base", "--is-ancestor", &local, &remote]).await
    {
        return;
    }
    if let Err(e) = fast_forward(worktree, branch, &remote).await {
        tracing::warn!(%branch, error = %e, "worktree is behind the Hub and can't catch up");
    }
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
                git(repo, &["checkout", "-b", branch, &start]).await?;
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
        Ok(s) => RepoConfig::from_toml_str(&s).map_err(|e| e.to_string()),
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

/// Run `.turnout.toml` `setup_cmd` via `sh -c` in the workspace with its port env. Returns the
/// end of its output, or of its errors. Dropping the future kills it.
pub async fn run_setup_cmd(
    dir: &Path,
    cmd: &str,
    env: &[(String, String)],
) -> Result<String, String> {
    tracing::info!(dir = %dir.display(), cmd, "running setup_cmd");
    let mut c = tokio::process::Command::new("sh");
    // One pipe for both streams keeps them in order.
    c.arg("-c").arg("exec 2>&1; eval \"$0\"").arg(cmd);
    for k in crate::child_env::private_names() {
        c.env_remove(k);
    }
    let out = c
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| e.to_string())?;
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
            "setup_cmd = \"echo $PORT > .setup-ran\"\n",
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
            github_owner: None,
            github_repo: None,
            default_branch: "main".into(),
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

    #[test]
    fn port_env_generation() {
        let env = workspace_env(2).unwrap();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PORT"), Some("10200"));
        assert_eq!(get("API_PORT"), Some("10201"));
        assert_eq!(get("DB_PORT"), Some("10202"));
        assert_eq!(get("TURNOUT_PORT_OFFSET"), Some("10200"));
        assert_eq!(get("TURNOUT_SLOT_ID"), Some("2"));
        assert_eq!(get("TURNOUT_PORT_RANGE_END"), Some("10299"));
        assert_eq!(get("TURNOUT_VNC_PORT"), Some("10299"));
        assert!(workspace_env(0).is_none());
    }

    #[tokio::test]
    async fn creates_sibling_worktrees_with_slots() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let code_root = tmp.path().join("code");
        let cache = LocalCache::in_memory().await.unwrap();
        let mgr = WorkspaceManager::new(code_root.clone(), IsolationTier::Host, cache);
        let p = project("demo", &origin);

        let ws = mgr.ensure(&p, "feat/x", None, Some(3), None).await.unwrap();
        assert!(ws.created);
        assert_eq!(ws.slot_id, 3);
        assert_eq!(ws.kind, WorkspaceKind::Worktree);
        assert_eq!(
            ws.path,
            code_root.join("demo-turnout").join(branch_slug("feat/x"))
        );
        // Anchor is detached (holds no branch), worktree is on the new branch.
        assert_eq!(
            git(
                &code_root.join("demo"),
                &["rev-parse", "--abbrev-ref", "HEAD"]
            )
            .await
            .unwrap(),
            "HEAD"
        );
        assert_eq!(
            git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "feat/x"
        );
        // setup_cmd sees the workspace port env.
        let cfg = load_repo_config(&ws.path).await.unwrap();
        run_setup_cmd(&ws.path, cfg.setup_cmd.as_deref().unwrap(), &ws.env())
            .await
            .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(ws.path.join(".setup-ran"))
                .await
                .unwrap()
                .trim(),
            "10300"
        );
        let err = run_setup_cmd(&ws.path, "echo out; echo oops >&2; exit 3", &[])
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

        // Idempotent: same path/slot, not re-created.
        let again = mgr.ensure(&p, "feat/x", None, Some(9), None).await.unwrap();
        assert!(!again.created);
        assert_eq!(again.slot_id, 3);

        // Second branch: hint 3 is taken -> lowest free slot.
        let ws2 = mgr.ensure(&p, "feat/y", None, Some(3), None).await.unwrap();
        assert_eq!(ws2.slot_id, 1);
        assert_ne!(ws2.path, ws.path);

        mgr.remove(&p, "feat/y").await.unwrap();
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
        for (branch, slot_id) in [("feat/a", 1), ("feat/b", 2)] {
            cache
                .upsert_workspace(&LocalWorkspace {
                    project_id: p.id,
                    branch: branch.into(),
                    path: old.display().to_string(),
                    slot_id,
                    kind: WorkspaceKind::Clone,
                })
                .await
                .unwrap();
        }
        let a = mgr.ensure(&p, "feat/a", None, None, None).await.unwrap();
        let b = mgr.ensure(&p, "feat/b", None, None, None).await.unwrap();
        assert_eq!(a.path, old);
        assert_ne!(b.path, old);
        assert_eq!(head(&a.path).await, "feat/a");
        assert_eq!(head(&b.path).await, "feat/b");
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
            mgr.workspace_path(&p, "feat/x"),
            code_root.join("demo-turnout").join(branch_slug("feat/x"))
        );

        mgr.set_roots(code_root.clone(), Some(wt_root.clone()));
        let ws = mgr.ensure(&p, "feat/x", None, None, None).await.unwrap();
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
        mgr.remove(&p, "feat/x").await.unwrap();
        assert!(!ws.path.exists());

        // Back to the default sibling layout.
        mgr.set_roots(code_root.clone(), None);
        assert_eq!(mgr.roots().worktree_root, None);
        assert_eq!(
            mgr.workspace_path(&p, "main"),
            code_root.join("demo-turnout").join(branch_slug("main"))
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
            let ws = mgr
                .ensure(&p, "feat/r", None, None, Some(&url))
                .await
                .unwrap();
            assert!(ws.path.is_absolute() && ws.path.starts_with(&abs_root));
            assert!(ws.path.join(".git").exists());
            let _ = tokio::fs::remove_dir_all(&abs_root).await;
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
            for dir in [mgr.anchor_path(&p), mgr.workspace_path(&p, "feat/j")] {
                tokio::fs::create_dir_all(dir.join("sub")).await.unwrap();
                tokio::fs::write(dir.join("junk.txt"), "x").await.unwrap();
            }
            let ws = mgr
                .ensure(&p, "feat/j", None, None, Some(&url))
                .await
                .unwrap();
            assert!(ws.created);
            assert!(!ws.path.join("junk.txt").exists());
            assert!(ws.path.join("README.md").exists());
            assert_eq!(
                git(&ws.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .await
                    .unwrap(),
                "feat/j"
            );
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
            let ws = mgr
                .ensure(&p, "feat/u", None, None, Some(&url1))
                .await
                .unwrap();
            assert!(ws.created);
            tokio::fs::write(ws.path.join("dirty.txt"), "keep me")
                .await
                .unwrap();
            // Daemon restart: new proxy port -> new URL; the cache forgot the workspace.
            let cache = LocalCache::in_memory().await.unwrap();
            let mgr = WorkspaceManager::new(code_root.clone(), tier, cache);
            let again = mgr
                .ensure(&p, "feat/u", None, None, Some(&url2))
                .await
                .unwrap();
            assert!(!again.created, "{tier:?}");
            assert_eq!(again.path, ws.path);
            assert!(again.path.join("dirty.txt").exists());
            assert_eq!(
                git(&ws.path, &["remote", "get-url", TURNOUT_REMOTE])
                    .await
                    .unwrap(),
                url2
            );
            tokio::fs::remove_dir_all(&code_root).await.unwrap();
        }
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
        let ws = mgr
            .ensure(&p, "main", None, None, Some(&url))
            .await
            .unwrap();
        tokio::fs::write(ws.path.join("foreign.txt"), "x")
            .await
            .unwrap();
        let other = format!("http://127.0.0.1:9/git/{}", ProjectId::new());
        git(&ws.path, &["remote", "set-url", TURNOUT_REMOTE, &other])
            .await
            .unwrap();
        let again = mgr
            .ensure(&p, "main", None, None, Some(&url))
            .await
            .unwrap();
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
    async fn default_branch_gets_its_own_worktree() {
        // Regression: the anchor clone used to keep `main` checked out, so
        // `git worktree add <path> main` failed with "'main' is already used by worktree".
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let mgr = WorkspaceManager::new(
            tmp.path().join("code"),
            IsolationTier::Host,
            LocalCache::in_memory().await.unwrap(),
        );
        let p = project("demo", &origin);
        let main = mgr.ensure(&p, "main", None, None, None).await.unwrap();
        assert_eq!(
            git(&main.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "main"
        );
        let feat = mgr
            .ensure(&p, "feat/a", Some("main"), None, None)
            .await
            .unwrap();
        assert_eq!(
            git(&feat.path, &["branch", "--show-current"])
                .await
                .unwrap(),
            "feat/a"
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
                    .ensure(&p, branch, Some("main"), None, None)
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
        let ws = mgr
            .ensure(&p, "feat/z", None, None, Some(&url))
            .await
            .unwrap();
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
