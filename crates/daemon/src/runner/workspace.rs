//! Workspaces: sibling `git worktree` at `<code_root>/<repo>-turnout/<branch-slug>` on
//! hosts, plain `git clone` from the `turnout` remote on ephemeral VMs; port slots via
//! `turnout_protocol::ports`; `.turnout.toml` `setup_cmd`. OWNER: W4.

use super::git::{git, git_ok};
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

pub struct WorkspaceManager {
    code_root: PathBuf,
    tier: IsolationTier,
    cache: LocalCache,
    lock: tokio::sync::Mutex<()>,
}

impl WorkspaceManager {
    pub fn new(code_root: PathBuf, tier: IsolationTier, cache: LocalCache) -> Self {
        Self {
            code_root,
            tier,
            cache,
            lock: Default::default(),
        }
    }

    pub fn kind(&self) -> WorkspaceKind {
        match self.tier {
            IsolationTier::Host => WorkspaceKind::Worktree,
            IsolationTier::Sandboxed => WorkspaceKind::Clone,
        }
    }

    pub fn anchor_path(&self, project: &Project) -> PathBuf {
        self.code_root.join(repo_dir_name(project))
    }

    /// Where the workspace for `(project, branch)` lives.
    pub fn workspace_path(&self, project: &Project, branch: &str) -> PathBuf {
        match self.kind() {
            WorkspaceKind::Worktree => self
                .code_root
                .join(format!("{}-turnout", repo_dir_name(project)))
                .join(branch_slug(branch)),
            WorkspaceKind::Clone => self.code_root.join(repo_dir_name(project)),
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
        repo_cfg: Option<&RepoConfig>,
    ) -> anyhow::Result<WorkspaceInfo> {
        let _guard = self.lock.lock().await;
        let path = self.workspace_path(project, branch);
        let existing = self.cache.workspace(project.id, branch).await?;

        let slot_id = match &existing {
            Some(w) => w.slot_id,
            None => match slot_hint.filter(|s| port_offset(*s).is_some()) {
                Some(s) if self.cache.slot_owner(s).await?.is_none() => s,
                _ => self.cache.free_slot().await?,
            },
        };

        let created = !is_git_checkout(&path).await;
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

        if created {
            let cfg = match repo_cfg {
                Some(c) => Some(c.clone()),
                None => read_repo_config(&path).await,
            };
            if let Some(cmd) = cfg.and_then(|c| c.setup_cmd) {
                run_setup_cmd(&path, &cmd, &info.env()).await?;
            }
        }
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
        if !is_git_checkout(&anchor).await {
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
        let path_s = path.to_string_lossy().into_owned();
        if branch_exists(&anchor, branch).await {
            git(&anchor, &["worktree", "add", &path_s, branch]).await?;
        } else {
            let start =
                resolve_start(&anchor, branch, base_branch, &project.default_branch).await?;
            git(&anchor, &["worktree", "add", "-b", branch, &path_s, &start]).await?;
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
        if !is_git_checkout(path).await {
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

async fn is_git_checkout(path: &Path) -> bool {
    tokio::fs::try_exists(path.join(".git"))
        .await
        .unwrap_or(false)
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
/// branch from `turnout/`, local, or `origin/`, else `HEAD`.
async fn resolve_start(
    repo: &Path,
    branch: &str,
    base: Option<&str>,
    default_branch: &str,
) -> anyhow::Result<String> {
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
            return Ok(c);
        }
    }
    git(repo, &["rev-parse", "HEAD"]).await
}

async fn checkout_branch(
    repo: &Path,
    branch: &str,
    base: Option<&str>,
    default_branch: &str,
) -> anyhow::Result<()> {
    let current = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or_default();
    if current == branch {
        return Ok(());
    }
    if branch_exists(repo, branch).await {
        git(repo, &["checkout", branch]).await?;
    } else {
        let start = resolve_start(repo, branch, base, default_branch).await?;
        git(repo, &["checkout", "-b", branch, &start]).await?;
    }
    Ok(())
}

pub async fn read_repo_config(worktree: &Path) -> Option<RepoConfig> {
    let s = tokio::fs::read_to_string(worktree.join(REPO_CONFIG_FILE))
        .await
        .ok()?;
    match RepoConfig::from_toml_str(&s) {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!(error = %e, "invalid {REPO_CONFIG_FILE}");
            None
        }
    }
}

/// Run `.turnout.toml` `setup_cmd` via `sh -c` in the workspace with its port env.
pub async fn run_setup_cmd(dir: &Path, cmd: &str, env: &[(String, String)]) -> anyhow::Result<()> {
    tracing::info!(dir = %dir.display(), cmd, "running setup_cmd");
    let out = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .output()
        .await?;
    if !out.status.success() {
        anyhow::bail!(
            "setup_cmd `{cmd}` failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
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

        let ws = mgr
            .ensure(&p, "feat/x", None, Some(3), None, None)
            .await
            .unwrap();
        assert!(ws.created);
        assert_eq!(ws.slot_id, 3);
        assert_eq!(ws.kind, WorkspaceKind::Worktree);
        assert_eq!(
            ws.path,
            code_root.join("demo-turnout").join(branch_slug("feat/x"))
        );
        // Anchor stays on its own branch, worktree is on the new branch.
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
        // setup_cmd ran with the workspace port env.
        assert_eq!(
            tokio::fs::read_to_string(ws.path.join(".setup-ran"))
                .await
                .unwrap()
                .trim(),
            "10300"
        );

        // Idempotent: same path/slot, not re-created.
        let again = mgr
            .ensure(&p, "feat/x", None, Some(9), None, None)
            .await
            .unwrap();
        assert!(!again.created);
        assert_eq!(again.slot_id, 3);

        // Second branch: hint 3 is taken -> lowest free slot.
        let ws2 = mgr
            .ensure(&p, "feat/y", None, Some(3), None, None)
            .await
            .unwrap();
        assert_eq!(ws2.slot_id, 1);
        assert_ne!(ws2.path, ws.path);

        mgr.remove(&p, "feat/y").await.unwrap();
        assert!(!ws2.path.exists());
        assert!(mgr.get(p.id, "feat/y").await.unwrap().is_none());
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
            .ensure(&p, "feat/z", None, None, Some(&url), None)
            .await
            .unwrap();
        assert_eq!(ws.kind, WorkspaceKind::Clone);
        assert_eq!(ws.path, tmp.path().join("code/demo"));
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
