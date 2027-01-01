//! Hub bare Git mirrors (blueprint §4 Layer 1, §5). OWNER: W3.
//! All operations shell out to system `git` via `tokio::process::Command`.
//!
//! Ref layout inside `<data_dir>/repos/<project-id>.git`:
//! * `refs/heads/*` — the **turnout** branches. Daemons push/fetch these over iroh
//!   (`StreamHeader::Git`, see [`RepoStore::stateless_rpc_command`]).
//! * `refs/remotes/origin/*` — the upstream mirror, refreshed by [`RepoStore::fetch_origin`].
//!   `origin` is only ever *pushed* on explicit user action ([`RepoStore::push_origin`]).
//!
//! `behind/ahead` badges compare `refs/heads/<b>` with `refs/remotes/origin/<b>`.
//! [`RepoStore::sync_heads_from_origin`] fast-forwards heads that are strictly behind origin
//! and not leased by a node; diverged heads are never touched. Branches only origin has get
//! their head when something starts on them ([`RepoStore::ensure_local`]).
//! What `origin` means for a project imported from a local folder: see [`refs`].
//!
//! Logins for Git hosts ([`RepoStore::set_credentials`], see `crate::forge::hosts`) are passed to
//! `git` through `GIT_CONFIG_*` env vars (never argv, never a config file, never logged).

pub mod browse;
pub mod collab;
pub mod history;
pub mod observe;
pub mod refs;
pub mod ssh;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, RwLock},
};
use tokio::process::Command;
use turnout_protocol::{
    api::FileChange,
    ids::{ProjectId, UserId},
    rpc::GitService,
};

/// `(commit, other commit)` -> `(behind, ahead)`.
type Counts = HashMap<(String, String), (i64, i64)>;

type CredentialsMap = HashMap<UserId, Vec<(String, String)>>;

#[derive(Clone)]
pub struct RepoStore {
    root: PathBuf,
    /// `<data_dir>/ssh`: per-user SSH keys for Git (`<user_id>.key`, [`ssh`]).
    ssh_dir: PathBuf,
    /// Per-user `(url prefix, header)`: `http.<prefix>.extraHeader` for each user's Git hosts.
    credentials: Arc<RwLock<CredentialsMap>>,
    /// Project -> owner mapping so `git` commands only use the owning user's credentials & SSH key.
    project_owners: Arc<RwLock<HashMap<ProjectId, UserId>>>,
    /// See [`RepoStore::behind_ahead_all`].
    counts: Arc<Mutex<Counts>>,
    collab: Arc<Mutex<collab::Memo>>,
}

impl std::fmt::Debug for RepoStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoStore")
            .field("root", &self.root)
            .field("credentials", &"<redacted>")
            .finish()
    }
}

/// Who a commit is by: `(name, email)`.
pub type Identity = (String, String);

/// Result of [`RepoStore::merge`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merged {
    /// Nothing to merge.
    UpToDate,
    /// New tip of the base branch.
    Commit(String),
    /// Conflicting paths; nothing was changed.
    Conflicts(Vec<String>),
}

fn turnout() -> Identity {
    ("Turnout".into(), "turnout@localhost".into())
}

/// Result of fast-forwarding one `refs/heads/<branch>` towards `origin/<branch>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastForward {
    UpToDate,
    /// Head did not exist; created at origin's commit.
    Created {
        to: String,
    },
    FastForwarded {
        from: String,
        to: String,
    },
    /// Head has commits origin doesn't (`ahead > 0`): left untouched.
    Diverged {
        behind: i64,
        ahead: i64,
    },
    /// Skipped by caller (e.g. branch is leased by a node).
    Skipped,
    /// No `origin/<branch>`.
    NoUpstream,
}

impl RepoStore {
    pub fn new(root: PathBuf) -> Self {
        Self {
            ssh_dir: root.parent().unwrap_or(&root).join("ssh"),
            root,
            credentials: Default::default(),
            project_owners: Default::default(),
            counts: Default::default(),
            collab: Default::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Logins for fetch/push over https for one user, as `(url prefix, header)`.
    pub fn set_credentials(&self, owner: UserId, credentials: Vec<(String, String)>) {
        self.credentials
            .write()
            .expect("credentials lock")
            .insert(owner, credentials);
    }

    pub fn clear_credentials(&self, owner: UserId) {
        self.credentials
            .write()
            .expect("credentials lock")
            .remove(&owner);
    }

    pub fn set_project_owner(&self, project_id: ProjectId, owner: UserId) {
        self.project_owners
            .write()
            .expect("project_owners lock")
            .insert(project_id, owner);
    }

    pub fn forget_project_owner(&self, project_id: ProjectId) {
        self.project_owners
            .write()
            .expect("project_owners lock")
            .remove(&project_id);
    }

    pub fn project_owner(&self, project_id: ProjectId) -> Option<UserId> {
        self.project_owners
            .read()
            .expect("project_owners lock")
            .get(&project_id)
            .copied()
    }

    /// `<data_dir>/repos/<project-id>.git`
    pub fn bare_path(&self, project_id: ProjectId) -> PathBuf {
        self.root.join(format!("{project_id}.git"))
    }

    pub async fn exists(&self, project_id: ProjectId) -> bool {
        tokio::fs::try_exists(self.bare_path(project_id).join("HEAD"))
            .await
            .unwrap_or(false)
    }

    fn base_cmd(&self, project_id: ProjectId) -> Command {
        self.cmd_with(project_id, &[])
    }

    /// Git in the project's bare repo, with extra `config` (passed through the environment).
    fn cmd_with(&self, project_id: ProjectId, config: &[(&str, &str)]) -> Command {
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir")
            .arg(self.bare_path(project_id))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let owner = self.project_owner(project_id);
        let credentials = owner
            .and_then(|u| {
                self.credentials
                    .read()
                    .expect("credentials lock")
                    .get(&u)
                    .cloned()
            })
            .unwrap_or_default();
        let auth: Vec<(String, &str)> = credentials
            .iter()
            .map(|(url, header)| (format!("http.{url}.extraheader"), header.as_str()))
            .collect();
        let mut n = 0;
        for (k, v) in config
            .iter()
            .copied()
            .chain(auth.iter().map(|(k, v)| (k.as_str(), *v)))
        {
            cmd.env(format!("GIT_CONFIG_KEY_{n}"), k)
                .env(format!("GIT_CONFIG_VALUE_{n}"), v);
            n += 1;
        }
        if n > 0 {
            cmd.env("GIT_CONFIG_COUNT", n.to_string());
        }
        cmd
    }

    /// Run git in the project's bare repo; returns trimmed stdout or an error with stderr.
    async fn git(&self, project_id: ProjectId, args: &[&str]) -> anyhow::Result<String> {
        let out = self.base_cmd(project_id).args(args).output().await?;
        if !out.status.success() {
            anyhow::bail!(
                "git {} failed ({}): {}",
                args.first().copied().unwrap_or_default(),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Like [`Self::git`] but returns `None` instead of failing (exit != 0).
    async fn git_opt(
        &self,
        project_id: ProjectId,
        args: &[&str],
    ) -> anyhow::Result<Option<String>> {
        let out = self.base_cmd(project_id).args(args).output().await?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
    }

    /// `git init --bare` (+ `remote add origin <url>` and initial `fetch --prune`).
    /// `url` may be a remote URL or an existing local repo (`/abs/path`, `file:///abs/path`,
    /// see [`local_repo_path`]); local repos are validated first.
    /// Idempotent: an existing repo only gets its `origin` URL updated. After the initial
    /// fetch, `HEAD` points at origin's default branch, the only one that gets a head here.
    pub async fn init_bare(
        &self,
        project_id: ProjectId,
        origin_url: Option<&str>,
    ) -> anyhow::Result<PathBuf> {
        let path = self.bare_path(project_id);
        tokio::fs::create_dir_all(&self.root).await?;
        if !self.exists(project_id).await {
            let out = Command::new("git")
                .args(["init", "--bare", "--quiet", "--initial-branch=main"])
                .arg(&path)
                .stdin(Stdio::null())
                .output()
                .await?;
            if !out.status.success() {
                anyhow::bail!(
                    "git init --bare failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            for (k, v) in [
                ("core.logAllRefUpdates", "true"),
                ("uploadpack.allowAnySHA1InWant", "true"),
                ("receive.denyDeletes", "false"),
                ("gc.auto", "0"),
            ] {
                self.git(project_id, &["config", k, v]).await?;
            }
        }
        if let Some(url) = origin_url {
            anyhow::ensure!(
                !url.starts_with('-'),
                "origin_url is not a valid Git address"
            );
            // Local origins (plain path / `file://`) must be existing git repos: fail early
            // with a clear message instead of an opaque `git fetch` error.
            if let Some(local) = local_repo_path(url) {
                inspect_local_repo(&local).await?;
            }
            if self
                .git_opt(project_id, &["remote", "get-url", "origin"])
                .await?
                .is_some()
            {
                self.git(project_id, &["remote", "set-url", "--", "origin", url])
                    .await?;
            } else {
                self.git(project_id, &["remote", "add", "--", "origin", url])
                    .await?;
            }
            self.fetch_origin(project_id).await?;
            if let Some(default) = self.origin_default_branch(project_id).await? {
                self.set_head(project_id, &default).await?;
                self.ensure_local(project_id, &default).await?;
            }
            self.sync_heads_from_origin(project_id, &HashSet::new())
                .await?;
        }
        Ok(path)
    }

    /// Make sure a freshly created mirror is never *unborn*: if the repo has no branch at
    /// all (no origin, or an empty origin), seed an empty "Initial commit" on
    /// `default_branch` (unsigned, Turnout identity) and point `HEAD` at it. If heads exist
    /// but `HEAD` dangles (e.g. `--initial-branch=main` vs. `default_branch=trunk`), `HEAD`
    /// is re-pointed at `default_branch` when that branch exists. Idempotent; returns the
    /// seeded commit, if any.
    pub async fn ensure_initial_commit(
        &self,
        project_id: ProjectId,
        default_branch: &str,
    ) -> anyhow::Result<Option<String>> {
        // Only origin has it so far: that is the commit to start from.
        self.ensure_local(project_id, default_branch).await?;
        let heads = self.list_refs(project_id, "refs/heads/").await?;
        if !heads.is_empty() {
            if heads.contains_key(default_branch)
                && self.rev_parse(project_id, "HEAD").await?.is_none()
            {
                self.set_head(project_id, default_branch).await?;
            }
            return Ok(None);
        }
        if !self
            .list_refs(project_id, "refs/remotes/origin/")
            .await?
            .is_empty()
        {
            return Ok(None); // there is history, just not on that branch
        }
        let empty_tree = self.git(project_id, &["mktree"]).await?;
        let sha = self
            .commit_tree(project_id, &empty_tree, &[], "Initial commit", &turnout())
            .await?;
        let r = format!("refs/heads/{default_branch}");
        // `""` as old value: only create, never clobber a concurrently pushed head.
        self.git(
            project_id,
            &["update-ref", "-m", "turnout: initial commit", &r, &sha, ""],
        )
        .await?;
        self.set_head(project_id, default_branch).await?;
        Ok(Some(sha))
    }

    /// `commit` is the empty "Initial commit" of [`Self::ensure_initial_commit`], with nothing
    /// before it.
    pub async fn is_seed(&self, project_id: ProjectId, commit: &str) -> anyhow::Result<bool> {
        let body = self
            .git(project_id, &["cat-file", "commit", commit])
            .await?;
        let (head, message) = body.split_once("\n\n").unwrap_or((&body, ""));
        let (_, email) = turnout();
        Ok(message.trim() == "Initial commit"
            && !head.lines().any(|l| l.starts_with("parent "))
            && head
                .lines()
                .any(|l| l.starts_with("author ") && l.contains(&format!("<{email}>")))
            && self.git(project_id, &["ls-tree", commit]).await?.is_empty())
    }

    /// Point the bare repo's `HEAD` at `refs/heads/<branch>`.
    pub async fn set_head(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        check_branch(branch)?;
        self.git(
            project_id,
            &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
        )
        .await?;
        Ok(())
    }

    /// Origin's default branch (`ls-remote --symref origin HEAD`), if reachable.
    pub async fn origin_default_branch(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<Option<String>> {
        let out = self
            .net(
                project_id,
                &[],
                ssh::Ssh::Hub,
                &["ls-remote", "--symref", "origin", "HEAD"],
            )
            .await
            .ok();
        Ok(out.and_then(|o| {
            o.lines().find_map(|l| {
                l.strip_prefix("ref: refs/heads/")
                    .and_then(|r| r.split_whitespace().next())
                    .map(str::to_owned)
            })
        }))
    }

    /// `refname -> sha` for every ref under `prefix` (e.g. `refs/heads/`), names stripped.
    pub async fn list_refs(
        &self,
        project_id: ProjectId,
        prefix: &str,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let out = self
            .git(
                project_id,
                &["for-each-ref", "--format=%(objectname) %(refname)", prefix],
            )
            .await?;
        Ok(out
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(sha, r)| {
                let name = r.strip_prefix(prefix)?;
                (name != "HEAD").then(|| (name.to_owned(), sha.to_owned()))
            })
            .collect())
    }

    /// Turnout branches (`refs/heads/*`) with their head commit.
    pub async fn list_branches(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        self.list_refs(project_id, "refs/heads/").await
    }

    /// `(behind, ahead)` of `refs/heads/<branch>` vs `refs/remotes/origin/<branch>`.
    /// Missing head -> `(0, 0)`; missing origin branch -> `(0, commits not on any origin ref)`.
    pub async fn behind_ahead(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<(i64, i64)> {
        check_branch(branch)?;
        let head = format!("refs/heads/{branch}");
        let origin = format!("refs/remotes/origin/{branch}");
        if self.rev_parse(project_id, &head).await?.is_none() {
            return Ok((0, 0));
        }
        if self.rev_parse(project_id, &origin).await?.is_none() {
            let n = self
                .git(
                    project_id,
                    &["rev-list", "--count", &head, "--not", "--remotes=origin"],
                )
                .await?;
            return Ok((0, n.parse()?));
        }
        let out = self
            .git(
                project_id,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("{origin}...{head}"),
                ],
            )
            .await?;
        let mut it = out.split_whitespace().map(str::parse::<i64>);
        match (it.next(), it.next()) {
            (Some(Ok(behind)), Some(Ok(ahead))) => Ok((behind, ahead)),
            _ => anyhow::bail!("unexpected rev-list output: {out:?}"),
        }
    }

    /// Fast-forward (or create) `refs/heads/<branch>` to `origin/<branch>` if it is strictly
    /// behind. Uses `update-ref <new> <old>` so a concurrent daemon push is never clobbered.
    pub async fn fast_forward_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<FastForward> {
        check_branch(branch)?;
        let head_ref = format!("refs/heads/{branch}");
        let Some(to) = self
            .rev_parse(project_id, &format!("refs/remotes/origin/{branch}"))
            .await?
        else {
            return Ok(FastForward::NoUpstream);
        };
        let Some(from) = self.rev_parse(project_id, &head_ref).await? else {
            // Create only if still absent (zero old value).
            self.git(
                project_id,
                &[
                    "update-ref",
                    &head_ref,
                    &to,
                    "0000000000000000000000000000000000000000",
                ],
            )
            .await?;
            return Ok(FastForward::Created { to });
        };
        if from == to {
            return Ok(FastForward::UpToDate);
        }
        let (behind, ahead) = self.behind_ahead(project_id, branch).await?;
        // The empty commit a project without history started with gives way to origin's.
        if ahead > 0 && !self.is_seed(project_id, &from).await? {
            return Ok(FastForward::Diverged { behind, ahead });
        }
        self.git(
            project_id,
            &[
                "update-ref",
                "-m",
                "turnout: fast-forward from origin",
                &head_ref,
                &to,
                &from,
            ],
        )
        .await?;
        Ok(FastForward::FastForwarded { from, to })
    }

    /// Apply [`Self::fast_forward_branch`] to every head that differs from origin's, except
    /// `skip` (leased branches: the holder's worktree must see a "behind origin" badge
    /// instead).
    pub async fn sync_heads_from_origin(
        &self,
        project_id: ProjectId,
        skip: &HashSet<String>,
    ) -> anyhow::Result<Vec<(String, FastForward)>> {
        let origin = self.list_refs(project_id, "refs/remotes/origin/").await?;
        let heads = self.list_refs(project_id, "refs/heads/").await?;
        let mut out = Vec::new();
        for (branch, sha) in heads {
            if origin.get(&branch).is_none_or(|o| *o == sha) {
                continue;
            }
            let r = if skip.contains(&branch) {
                FastForward::Skipped
            } else {
                self.fast_forward_branch(project_id, &branch).await?
            };
            out.push((branch, r));
        }
        Ok(out)
    }

    /// Create (or move, if `force`) `refs/heads/<branch>` at `commit`.
    pub async fn create_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        commit: &str,
        force: bool,
    ) -> anyhow::Result<()> {
        check_branch(branch)?;
        let sha = self
            .rev_parse(project_id, commit)
            .await?
            .ok_or_else(|| anyhow::anyhow!("unknown commit {commit}"))?;
        let head_ref = format!("refs/heads/{branch}");
        if force {
            self.git(project_id, &["update-ref", &head_ref, &sha])
                .await?;
        } else {
            self.git(
                project_id,
                &[
                    "update-ref",
                    &head_ref,
                    &sha,
                    "0000000000000000000000000000000000000000",
                ],
            )
            .await?;
        }
        Ok(())
    }

    /// Delete `branch` if it is still at `commit`.
    pub async fn delete_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        commit: &str,
    ) -> anyhow::Result<()> {
        check_branch(branch)?;
        let r = format!("refs/heads/{branch}");
        self.git(project_id, &["update-ref", "-d", &r, commit])
            .await
            .map(drop)
    }

    /// Move `branch` from `from` (what it must still be at) to `to`.
    pub async fn advance_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<()> {
        check_branch(branch)?;
        let r = format!("refs/heads/{branch}");
        // The message matters: see `last_pushed`.
        self.git(
            project_id,
            &["update-ref", "-m", "push: node", &r, to, from],
        )
        .await
        .map(drop)
    }

    /// Point any ref (full name) at `commit`, which has to be in the repo.
    pub async fn set_ref(
        &self,
        project_id: ProjectId,
        name: &str,
        commit: &str,
    ) -> anyhow::Result<()> {
        self.git(project_id, &["update-ref", name, commit])
            .await
            .map(drop)
    }

    /// Delete any ref (full name).
    pub async fn delete_ref(&self, project_id: ProjectId, name: &str) -> anyhow::Result<()> {
        self.git(project_id, &["update-ref", "-d", name])
            .await
            .map(drop)
    }

    /// Offline reconciliation after Force Unlock (blueprint §6): park `commit` on
    /// `<branch>-offline-<node_label>` (suffixed `-2`, `-3`, ... if taken). Never overwrites.
    /// Returns the quarantine branch name.
    pub async fn create_quarantine_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        node_label: &str,
        commit: &str,
    ) -> anyhow::Result<String> {
        check_branch(branch)?;
        let label = slugify(node_label);
        let base = format!("{branch}-offline-{label}");
        let existing = self.list_branches(project_id).await?;
        let mut name = base.clone();
        let mut n = 2;
        while existing.contains_key(&name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        self.create_branch(project_id, &name, commit, false).await?;
        Ok(name)
    }

    /// `git merge-base --is-ancestor`.
    pub async fn is_ancestor(
        &self,
        project_id: ProjectId,
        ancestor: &str,
        descendant: &str,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            !ancestor.starts_with('-') && !descendant.starts_with('-'),
            "invalid commit reference"
        );
        let st = self
            .base_cmd(project_id)
            .args([
                "merge-base",
                "--is-ancestor",
                "--end-of-options",
                ancestor,
                descendant,
            ])
            .status()
            .await?;
        Ok(st.success())
    }

    /// Try merging in memory. `Ok(tree)` or the conflicting paths. Touches no ref.
    pub async fn merge_tree(
        &self,
        project_id: ProjectId,
        ours: &str,
        theirs: &str,
    ) -> anyhow::Result<Result<String, Vec<String>>> {
        let out = self
            .base_cmd(project_id)
            .args(["-c", "core.quotepath=false", "merge-tree", "--write-tree"])
            .args(["--name-only", "--no-messages", ours, theirs])
            .output()
            .await?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines = text.lines();
        let tree = lines.next().unwrap_or_default().to_owned();
        match out.status.code() {
            Some(0) => Ok(Ok(tree)),
            Some(1) => Ok(Err(lines
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect())),
            _ => anyhow::bail!(
                "git merge-tree failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    /// Merge `theirs` (a full ref or commit) into the branch `base`: fast-forward when
    /// possible, else a merge commit. On conflicts nothing changes.
    pub async fn merge(
        &self,
        project_id: ProjectId,
        theirs: &str,
        base: &str,
        message: &str,
    ) -> anyhow::Result<Merged> {
        check_branch(base)?;
        let base_ref = format!("refs/heads/{base}");
        let tip = async |r: &str| {
            self.rev_parse(project_id, r)
                .await?
                .ok_or_else(|| anyhow::anyhow!("{r} does not exist"))
        };
        let ours = tip(&base_ref).await?;
        let theirs = tip(theirs).await?;
        if self.is_ancestor(project_id, &theirs, &ours).await? {
            return Ok(Merged::UpToDate);
        }
        let new = if self.is_ancestor(project_id, &ours, &theirs).await? {
            theirs
        } else {
            let tree = match self.merge_tree(project_id, &ours, &theirs).await? {
                Ok(tree) => tree,
                Err(paths) => return Ok(Merged::Conflicts(paths)),
            };
            self.commit_tree(project_id, &tree, &[&ours, &theirs], message, &turnout())
                .await?
        };
        // Old value = what we merged with: loses cleanly against a concurrent push.
        self.git(
            project_id,
            &["update-ref", "-m", "turnout: merge", &base_ref, &new, &ours],
        )
        .await?;
        Ok(Merged::Commit(new))
    }

    /// Commit `tree` on top of `tip`, which must still be the tip of `branch`. `merged`: further
    /// parents.
    pub async fn commit(
        &self,
        project_id: ProjectId,
        branch: &str,
        tip: &str,
        merged: &[String],
        tree: &str,
        message: &str,
    ) -> anyhow::Result<String> {
        check_branch(branch)?;
        let parents: Vec<&str> = [tip]
            .into_iter()
            .chain(merged.iter().map(String::as_str))
            .collect();
        let who = self.user(project_id).await?;
        let sha = self
            .commit_tree(project_id, tree, &parents, message, &who)
            .await?;
        let r = format!("refs/heads/{branch}");
        self.git(
            project_id,
            &["update-ref", "-m", "turnout: commit", &r, &sha, tip],
        )
        .await?;
        Ok(sha)
    }

    /// The user, as far as Git on this computer knows: in the folder the project was made from,
    /// else in general. Nodes do the same with theirs (`commit_all`).
    async fn user(&self, project_id: ProjectId) -> anyhow::Result<Identity> {
        let get = async |key: &str| {
            let origin = self
                .git_opt(project_id, &["remote", "get-url", "origin"])
                .await?;
            if let Some(dir) = origin.as_deref().and_then(local_repo_path)
                && let Some(v) = git_in(&dir, &["config", key]).await?
            {
                return anyhow::Ok(Some(v));
            }
            self.git_opt(project_id, &["config", key]).await
        };
        let (name, email) = (get("user.name").await?, get("user.email").await?);
        Ok(match (name, email) {
            (Some(n), Some(e)) if !n.is_empty() && !e.is_empty() => (n, e),
            _ => turnout(),
        })
    }

    /// `git commit-tree`, unsigned.
    async fn commit_tree(
        &self,
        project_id: ProjectId,
        tree: &str,
        parents: &[&str],
        message: &str,
        (name, email): &Identity,
    ) -> anyhow::Result<String> {
        let mut cmd = self.base_cmd(project_id);
        cmd.args(["-c", "commit.gpgsign=false", "commit-tree", "--no-gpg-sign"]);
        for p in parents {
            cmd.args(["-p", p]);
        }
        cmd.args(["-m", message, tree])
            .env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_COMMITTER_NAME", name)
            .env("GIT_COMMITTER_EMAIL", email);
        let out = cmd.output().await?;
        if !out.status.success() {
            anyhow::bail!(
                "git commit-tree failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Files `head` changed since it forked from `base`.
    pub async fn changed_files(
        &self,
        project_id: ProjectId,
        base: &str,
        head: &str,
    ) -> anyhow::Result<Vec<FileChange>> {
        let out = self
            .git(
                project_id,
                &[
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--numstat",
                    "--no-renames",
                    "--end-of-options",
                    &format!("{base}...{head}"),
                ],
            )
            .await?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut it = l.splitn(3, '\t');
                let (added, deleted) = (it.next()?.parse().ok(), it.next()?.parse().ok());
                Some(FileChange {
                    added,
                    deleted,
                    path: it.next()?.to_owned(),
                })
            })
            .collect())
    }

    /// Push `branch` to `origin` (only on explicit user action). Never forced; with `lease`, it
    /// replaces origin's branch only if that is still at `lease`.
    pub async fn push_origin(
        &self,
        project_id: ProjectId,
        branch: &str,
        lease: Option<&str>,
    ) -> anyhow::Result<()> {
        check_branch(branch)?;
        let spec = format!("refs/heads/{branch}:refs/heads/{branch}");
        anyhow::ensure!(
            self.rev_parse(project_id, &format!("refs/heads/{branch}"))
                .await?
                .is_some(),
            "{branch} has nothing to push: the Hub has no commits of its own on it"
        );
        let origin = self
            .git_opt(project_id, &["remote", "get-url", "origin"])
            .await?
            .ok_or_else(|| anyhow::anyhow!("this project has no origin to push to"))?;
        let mut args = vec!["push", "--quiet", "--porcelain"];
        // A local folder usually has the pushed branch checked out, which git refuses by
        // default. `updateInstead` updates its files too, and still refuses if dirty.
        if local_repo_path(&origin).is_some() {
            args.push("--receive-pack=git -c receive.denyCurrentBranch=updateInstead receive-pack");
        }
        let lease = lease.map(|sha| format!("--force-with-lease=refs/heads/{branch}:{sha}"));
        args.extend(lease.as_deref());
        args.extend(["origin", &spec]);
        if let Err(e) = self.net(project_id, &[], ssh::Ssh::Hub, &args).await {
            let text = e.to_string();
            if text.contains("(stale info)") {
                anyhow::bail!(
                    "origin's {branch} changed after Turnout last looked, so nothing was replaced \
                     there. Sync, then choose again."
                );
            }
            // "fetch first": never seen that commit. "non-fast-forward": seen, not merged.
            if text.contains("(fetch first)") || text.contains("(non-fast-forward)") {
                anyhow::bail!(
                    "origin has newer commits on {branch}. Pull them into the branch first, \
                     then push again."
                );
            }
            return Err(e);
        }
        // Keep the mirror's view of origin in sync without a full fetch.
        if let Some(sha) = self
            .rev_parse(project_id, &format!("refs/heads/{branch}"))
            .await?
        {
            self.git(
                project_id,
                &["update-ref", &format!("refs/remotes/origin/{branch}"), &sha],
            )
            .await?;
        }
        Ok(())
    }

    /// Resolve a ref to a commit SHA.
    pub async fn rev_parse(
        &self,
        project_id: ProjectId,
        rev: &str,
    ) -> anyhow::Result<Option<String>> {
        self.git_opt(
            project_id,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ],
        )
        .await
    }

    /// `git diff --stat <base>..<head>` (PR drafting, handoff context).
    pub async fn diff_stat(
        &self,
        project_id: ProjectId,
        base: &str,
        head: &str,
    ) -> anyhow::Result<String> {
        self.git(
            project_id,
            &[
                "diff",
                "--stat",
                "--end-of-options",
                &format!("{base}...{head}"),
            ],
        )
        .await
    }

    /// `git diff <base>...<head>`: what `head` changed since it left `base` (a task's reviewer).
    pub async fn diff_patch(
        &self,
        project_id: ProjectId,
        base: &str,
        head: &str,
    ) -> anyhow::Result<String> {
        self.git(
            project_id,
            &[
                "diff",
                "--no-color",
                "--end-of-options",
                &format!("{base}...{head}"),
            ],
        )
        .await
    }

    /// One-line log of `base..head` (PR drafting).
    pub async fn log_oneline(
        &self,
        project_id: ProjectId,
        base: &str,
        head: &str,
    ) -> anyhow::Result<Vec<String>> {
        let out = self
            .git(
                project_id,
                &[
                    "log",
                    "--format=%s",
                    "--end-of-options",
                    &format!("{base}..{head}"),
                ],
            )
            .await?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    /// `git <upload-pack|receive-pack> --stateless-rpc [--advertise-refs] <bare repo>` with
    /// piped stdin/stdout. Used by the iroh `StreamHeader::Git` tunnel. The output is raw
    /// git protocol (v0); for `--advertise-refs` the daemon's loopback smart-HTTP proxy must
    /// prepend the `# service=git-<svc>` pkt-line + flush itself.
    pub fn stateless_rpc_command(
        &self,
        project_id: ProjectId,
        service: GitService,
        advertise_refs: bool,
    ) -> Command {
        let mut cmd = Command::new("git");
        let sub = service.as_str().trim_start_matches("git-");
        cmd.arg("-c")
            .arg(format!("transfer.hideRefs={}", refs::FOLDER_REFS));
        cmd.arg(sub).arg("--stateless-rpc");
        if advertise_refs {
            cmd.arg("--advertise-refs");
        }
        cmd.arg(self.bare_path(project_id))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }
}

/// Local repository path for an origin URL that points at the Hub's filesystem: a plain
/// absolute path (`/Users/me/code/app`) or a `file://` URL (`file:///Users/me/code/app`,
/// `file://localhost/...`). `None` for remote URLs (https, ssh, scp-like `git@host:x`).
pub fn local_repo_path(url: &str) -> Option<PathBuf> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        return rest
            .starts_with('/')
            .then(|| PathBuf::from(percent_decode(rest)));
    }
    Path::new(url).is_absolute().then(|| PathBuf::from(url))
}

/// Minimal `%XX` decoding for `file://` URLs (spaces etc.); invalid escapes are kept.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What an existing local Git repository (bare or with a working tree) looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRepo {
    pub path: PathBuf,
    /// Branch `HEAD` points at (`None` when detached). May be unborn in an empty repo.
    pub head_branch: Option<String>,
    /// Local branches (`refs/heads/*`), sorted.
    pub branches: Vec<String>,
}

impl LocalRepo {
    pub fn has_branch(&self, b: &str) -> bool {
        self.branches.iter().any(|x| x == b)
    }

    /// Default branch for a project imported from this repo: `requested` if it exists (or
    /// the repo has no branches yet), else the repo's `HEAD` branch, else `fallback` if it
    /// exists, else the first branch, else `requested` / `fallback`.
    pub fn pick_default_branch(&self, requested: Option<&str>, fallback: &str) -> String {
        if let Some(r) = requested
            && (self.has_branch(r) || self.branches.is_empty())
        {
            return r.to_owned();
        }
        if let Some(h) = &self.head_branch
            && (self.has_branch(h) || self.branches.is_empty())
        {
            return h.clone();
        }
        if self.has_branch(fallback) {
            return fallback.to_owned();
        }
        self.branches
            .first()
            .cloned()
            .unwrap_or_else(|| requested.unwrap_or(fallback).to_owned())
    }
}

async fn git_in(dir: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// Validate that `path` exists and is a Git repository; report its `HEAD` + branches.
pub async fn inspect_local_repo(path: &Path) -> anyhow::Result<LocalRepo> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| anyhow::anyhow!("local repository {} not found: {e}", path.display()))?;
    if !meta.is_dir() {
        anyhow::bail!("local repository {} is not a directory", path.display());
    }
    // `--absolute-git-dir` also accepts bare repos; a plain dir nested inside another repo
    // would pass too, so require the repo root (or bare git dir) to be `path` itself.
    let git_dir = git_in(path, &["rev-parse", "--absolute-git-dir"])
        .await?
        .ok_or_else(|| anyhow::anyhow!("{} is not a git repository", path.display()))?;
    let bare = git_in(path, &["rev-parse", "--is-bare-repository"]).await?;
    let canon = tokio::fs::canonicalize(path).await?;
    let root = if bare.as_deref() == Some("true") {
        Some(PathBuf::from(&git_dir))
    } else {
        git_in(path, &["rev-parse", "--show-toplevel"])
            .await?
            .map(PathBuf::from)
    };
    let root = match root {
        Some(r) => tokio::fs::canonicalize(&r).await.unwrap_or(r),
        None => anyhow::bail!("{} is not a git repository", path.display()),
    };
    if root != canon {
        anyhow::bail!(
            "{} is inside the git repository {}; use the repository root",
            path.display(),
            root.display()
        );
    }
    let head_branch = git_in(path, &["symbolic-ref", "-q", "--short", "HEAD"])
        .await?
        .filter(|b| !b.is_empty());
    let branches = git_in(
        path,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )
    .await?
    .unwrap_or_default()
    .lines()
    .map(str::to_owned)
    .collect();
    Ok(LocalRepo {
        path: path.to_path_buf(),
        head_branch,
        branches,
    })
}

/// Reject names git wouldn't accept as a branch (also blocks option injection: `-x`).
pub fn check_branch(branch: &str) -> anyhow::Result<()> {
    let ok = !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.starts_with('/')
        && !branch.ends_with('/')
        && !branch.ends_with(".lock")
        && !branch.ends_with('.')
        && !branch.contains("..")
        && !branch.contains("//")
        && !branch.contains("@{")
        && branch != "@"
        && !branch
            .chars()
            .any(|c| c.is_ascii_control() || " ~^:?*[\\".contains(c));
    if ok {
        Ok(())
    } else {
        anyhow::bail!("invalid branch name {branch:?}")
    }
}

/// Lowercase DNS/branch-safe slug: non-alphanumerics -> `-`, collapsed and trimmed.
pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run git in `dir` with a fixed identity and no signing; panics on failure.
    async fn sh(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
                // Hermetic: ignore host signing config (e.g. global SSH commit signing).
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Creates an "upstream" bare repo with one commit on `main` plus a working clone.
    async fn upstream(tmp: &Path) -> (PathBuf, PathBuf) {
        let origin = tmp.join("origin.git");
        let work = tmp.join("work");
        tokio::fs::create_dir_all(&work).await.unwrap();
        sh(
            tmp,
            &[
                "init",
                "--bare",
                "-q",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        )
        .await;
        sh(&work, &["init", "-q", "-b", "main"]).await;
        sh(
            &work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        )
        .await;
        commit(&work, "a.txt", "one").await;
        sh(&work, &["push", "-q", "origin", "main"]).await;
        (origin, work)
    }

    async fn commit(work: &Path, file: &str, content: &str) -> String {
        tokio::fs::write(work.join(file), content).await.unwrap();
        sh(work, &["add", "."]).await;
        sh(work, &["commit", "-q", "-m", &format!("{file}={content}")]).await;
        sh(work, &["rev-parse", "HEAD"]).await
    }

    #[test]
    fn local_repo_paths() {
        assert_eq!(local_repo_path("/a/b"), Some(PathBuf::from("/a/b")));
        assert_eq!(local_repo_path("file:///a/b"), Some(PathBuf::from("/a/b")));
        assert_eq!(
            local_repo_path("file://localhost/a/my%20app"),
            Some(PathBuf::from("/a/my app"))
        );
        for remote in [
            "https://github.com/a/b.git",
            "git@github.com:a/b.git",
            "ssh://git@host/x",
            "relative/path",
            "file://relative",
        ] {
            assert_eq!(local_repo_path(remote), None, "{remote}");
        }
    }

    #[test]
    fn pick_default_branch() {
        let repo = |head: Option<&str>, branches: &[&str]| LocalRepo {
            path: PathBuf::from("/x"),
            head_branch: head.map(str::to_owned),
            branches: branches.iter().map(|b| b.to_string()).collect(),
        };
        let r = repo(Some("trunk"), &["feature", "trunk"]);
        assert_eq!(r.pick_default_branch(None, "main"), "trunk");
        assert_eq!(r.pick_default_branch(Some("feature"), "main"), "feature");
        assert_eq!(r.pick_default_branch(Some("nope"), "main"), "trunk");
        let detached = repo(None, &["a", "main"]);
        assert_eq!(detached.pick_default_branch(None, "main"), "main");
        assert_eq!(
            repo(None, &["a", "b"]).pick_default_branch(None, "main"),
            "a"
        );
        let empty = repo(Some("dev"), &[]);
        assert_eq!(empty.pick_default_branch(None, "main"), "dev");
        assert_eq!(empty.pick_default_branch(Some("x"), "main"), "x");
        assert_eq!(repo(None, &[]).pick_default_branch(None, "main"), "main");
    }

    #[test]
    fn helpers() {
        assert_eq!(
            base64_encode(b"x-access-token:abc"),
            "eC1hY2Nlc3MtdG9rZW46YWJj"
        );
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(slugify("Feat/Auth API"), "feat-auth-api");
        assert!(check_branch("feat/auth-api").is_ok());
        for bad in ["-x", "a..b", "a b", "a~1", "", "x.lock", "a//b", "@"] {
            assert!(check_branch(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn init_without_origin() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RepoStore::new(tmp.path().join("repos"));
        let pid = ProjectId::new();
        let path = store.init_bare(pid, None).await.unwrap();
        assert!(path.join("HEAD").exists());
        assert!(store.exists(pid).await);
        assert_eq!(store.rev_parse(pid, "HEAD").await.unwrap(), None);
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (0, 0));
        // Idempotent.
        store.init_bare(pid, None).await.unwrap();
    }

    #[tokio::test]
    async fn seeds_initial_commit_when_unborn() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RepoStore::new(tmp.path().join("repos"));
        let pid = ProjectId::new();
        store.init_bare(pid, None).await.unwrap();
        let sha = store
            .ensure_initial_commit(pid, "trunk")
            .await
            .unwrap()
            .expect("seeded");
        assert_eq!(
            store.rev_parse(pid, "HEAD").await.unwrap(),
            Some(sha.clone())
        );
        assert_eq!(
            store.rev_parse(pid, "trunk").await.unwrap(),
            Some(sha.clone())
        );
        // Idempotent: existing heads are left alone.
        assert_eq!(
            store.ensure_initial_commit(pid, "trunk").await.unwrap(),
            None
        );
        assert_eq!(store.rev_parse(pid, "trunk").await.unwrap(), Some(sha));
        assert!(store.ensure_initial_commit(pid, "-bad").await.is_err());
    }

    #[tokio::test]
    async fn mirror_fetch_ff_push_quarantine() {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, work) = upstream(tmp.path()).await;
        let store = RepoStore::new(tmp.path().join("repos"));
        let pid = ProjectId::new();
        store
            .init_bare(pid, Some(origin.to_str().unwrap()))
            .await
            .unwrap();
        let c1 = sh(&work, &["rev-parse", "HEAD"]).await;
        assert_eq!(
            store.rev_parse(pid, "main").await.unwrap(),
            Some(c1.clone())
        );
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (0, 0));
        assert_eq!(
            store.list_branches(pid).await.unwrap().get("main"),
            Some(&c1)
        );

        // Upstream moves: fetch reports it, head is behind, then fast-forwards.
        let c2 = commit(&work, "a.txt", "two").await;
        sh(&work, &["push", "-q", "origin", "main"]).await;
        sh(&work, &["checkout", "-q", "-b", "feat/x"]).await;
        let fx = commit(&work, "b.txt", "x").await;
        sh(&work, &["push", "-q", "origin", "feat/x"]).await;
        let updated = store.fetch_origin(pid).await.unwrap();
        assert_eq!(
            updated.updated,
            vec![
                ("feat/x".to_string(), fx.clone()),
                ("main".to_string(), c2.clone())
            ]
        );
        assert!(store.fetch_origin(pid).await.unwrap().is_empty());
        // Only origin has it: no head of our own yet.
        assert_eq!(store.list_branches(pid).await.unwrap().len(), 1);
        assert_eq!(store.behind_ahead(pid, "feat/x").await.unwrap(), (0, 0));
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (1, 0));
        let skip = HashSet::from(["main".to_string()]);
        let res = store.sync_heads_from_origin(pid, &skip).await.unwrap();
        assert_eq!(res, vec![("main".to_string(), FastForward::Skipped)]);
        let skip = HashSet::new();
        let res = store.sync_heads_from_origin(pid, &skip).await.unwrap();
        assert_eq!(
            res,
            vec![(
                "main".to_string(),
                FastForward::FastForwarded {
                    from: c1.clone(),
                    to: c2.clone()
                }
            ),]
        );
        assert_eq!(
            store.fast_forward_branch(pid, "feat/x").await.unwrap(),
            FastForward::Created { to: fx.clone() }
        );
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (0, 0));

        // A daemon pushes a commit to the hub mirror (turnout remote) -> ahead 1.
        let hub_clone = tmp.path().join("hubclone");
        sh(
            tmp.path(),
            &[
                "clone",
                "-q",
                store.bare_path(pid).to_str().unwrap(),
                hub_clone.to_str().unwrap(),
            ],
        )
        .await;
        sh(&hub_clone, &["checkout", "-q", "main"]).await;
        let local = commit(&hub_clone, "c.txt", "local").await;
        sh(&hub_clone, &["push", "-q", "origin", "main"]).await;
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (0, 1));
        assert!(store.is_ancestor(pid, &c2, &local).await.unwrap());
        assert!(
            store
                .diff_stat(pid, &c2, &local)
                .await
                .unwrap()
                .contains("c.txt")
        );
        assert_eq!(
            store.log_oneline(pid, &c2, &local).await.unwrap(),
            vec!["c.txt=local".to_string()]
        );

        // Upstream also moves -> diverged; FF refuses.
        sh(&work, &["checkout", "-q", "main"]).await;
        commit(&work, "a.txt", "three").await;
        sh(&work, &["push", "-q", "origin", "main"]).await;
        store.fetch_origin(pid).await.unwrap();
        assert_eq!(store.behind_ahead(pid, "main").await.unwrap(), (1, 1));
        assert_eq!(
            store.fast_forward_branch(pid, "main").await.unwrap(),
            FastForward::Diverged {
                behind: 1,
                ahead: 1
            }
        );
        assert_eq!(
            store.rev_parse(pid, "main").await.unwrap(),
            Some(local.clone())
        );

        // Quarantine never overwrites; second one gets a suffix.
        let q1 = store
            .create_quarantine_branch(pid, "main", "Laptop 1", &local)
            .await
            .unwrap();
        assert_eq!(q1, "main-offline-laptop-1");
        let q2 = store
            .create_quarantine_branch(pid, "main", "Laptop 1", &c2)
            .await
            .unwrap();
        assert_eq!(q2, "main-offline-laptop-1-2");
        assert_eq!(
            store.rev_parse(pid, &q1).await.unwrap(),
            Some(local.clone())
        );
        assert!(store.create_branch(pid, &q1, &c2, false).await.is_err());
        store.delete_branch(pid, &q2, &c2).await.unwrap();
        assert_eq!(store.rev_parse(pid, &q2).await.unwrap(), None);

        // Push a new hub-only branch to origin; it then has an upstream at the same commit.
        store
            .create_branch(pid, "feat/new", &local, false)
            .await
            .unwrap();
        assert_eq!(store.behind_ahead(pid, "feat/new").await.unwrap(), (0, 1));
        store.push_origin(pid, "feat/new", None).await.unwrap();
        assert_eq!(store.behind_ahead(pid, "feat/new").await.unwrap(), (0, 0));
        let upstream_sha = sh(&origin, &["rev-parse", "refs/heads/feat/new"]).await;
        assert_eq!(upstream_sha, local);
        // Non-fast-forward push to origin is refused.
        let e = store.push_origin(pid, "main", None).await.unwrap_err();
        assert!(e.to_string().contains("Pull them"), "{e}");
    }

    #[tokio::test]
    async fn rejects_option_injection() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RepoStore::new(tmp.path().to_path_buf());
        let pid = ProjectId::new();
        store.init_bare(pid, None).await.unwrap();
        assert!(store.push_origin(pid, "--mirror", None).await.is_err());
        assert_eq!(store.rev_parse(pid, "--all").await.unwrap(), None);
    }
}
