//! Branches of a mirror in bulk, and where `refs/remotes/origin/*` comes from.
//!
//! # What "origin" is
//!
//! Usually the project's remote, fetched as is. If the project was imported from a folder on
//! this computer, `origin` is **that folder plus its own remote**: the branches the folder
//! has, and the branches only its remote (say GitHub) has. That is what `git switch <b>`
//! would give in the folder. Where both have a branch, the folder's counts, even if it is
//! behind: pushing goes to the folder, so that is what ahead/behind must compare with.
//!
//! The folder is only ever read. Its branches, its remote-tracking refs and what its remote
//! has right now (fetched by the Hub, as the user, without prompts) go to
//! `refs/turnout/folder/{heads,tracking,remote}/*` in the mirror, and
//! `refs/remotes/origin/*` is composed from them. Its remote can't be reached: the last
//! successful fetch counts, or, if there never was one, the tracking refs.

use super::{RepoStore, browse::parse_log, check_branch, git_in, local_repo_path, ssh::Ssh};
use futures::{StreamExt, TryStreamExt};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use turnout_protocol::{
    api::{CommitInfo, GraphCommit},
    ids::ProjectId,
};

/// Longest a fetch or push may take.
const NET_TIMEOUT: Duration = Duration::from_secs(300);
/// Git processes at once while counting commits.
const PARALLEL: usize = 8;
const ORIGIN: &str = "refs/remotes/origin/";
/// Not offered to nodes.
pub const FOLDER_REFS: &str = "refs/turnout/folder";

/// Every branch of a mirror with its latest commit (`on_origin` not filled in).
#[derive(Clone, Debug, Default)]
pub struct Tips {
    pub heads: BTreeMap<String, CommitInfo>,
    pub origin: BTreeMap<String, CommitInfo>,
}

/// What a fetch changed in `refs/remotes/origin/*`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    /// New or moved branches with their new commit.
    pub updated: Vec<(String, String)>,
    /// Deleted branches with their last commit.
    pub removed: Vec<(String, String)>,
    /// Branches that moved, with the commit they had before.
    pub replaced: Vec<(String, String)>,
}

impl Fetched {
    pub fn is_empty(&self) -> bool {
        self.updated.is_empty() && self.removed.is_empty()
    }

    fn between(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Self {
        let pairs = |a: &BTreeMap<String, String>, keep: &dyn Fn(&str, &String) -> bool| {
            a.iter()
                .filter(|(b, sha)| keep(b, sha))
                .map(|(b, sha)| (b.clone(), sha.clone()))
                .collect()
        };
        Self {
            updated: pairs(after, &|b, sha| before.get(b) != Some(sha)),
            removed: pairs(before, &|b, _| !after.contains_key(b)),
            replaced: pairs(before, &|b, sha| after.get(b).is_some_and(|a| a != sha)),
        }
    }
}

/// Remote of a local folder.
struct FolderRemote {
    name: String,
    url: String,
    ssh_command: Option<String>,
}

/// `a` and `a/b` can't both be branches.
pub fn name_clash<'a>(names: &'a BTreeSet<String>, name: &str) -> Option<&'a String> {
    let below = format!("{name}/");
    let mut at = 0;
    while let Some(i) = name[at..].find('/') {
        if let Some(n) = names.get(&name[..at + i]) {
            return Some(n);
        }
        at += i + 1;
    }
    names
        .range(below.clone()..)
        .next()
        .filter(|n| n.starts_with(&below))
}

impl RepoStore {
    /// One git process, however many branches there are.
    pub async fn branch_tips(&self, project_id: ProjectId) -> anyhow::Result<Tips> {
        let out = self
            .git_raw(
                project_id,
                None,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(parent)%00%(authorname)%00\
                     %(committerdate:unix)%00%(contents)%00",
                    "refs/heads/",
                    ORIGIN,
                ],
                None,
            )
            .await?;
        let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
        let mut tips = Tips::default();
        for f in fields.chunks_exact(6) {
            let name = String::from_utf8_lossy(f[0]);
            let name = name.trim_start();
            let (map, branch) = if let Some(b) = name.strip_prefix("refs/heads/") {
                (&mut tips.heads, b)
            } else if let Some(b) = name.strip_prefix(ORIGIN).filter(|b| *b != "HEAD") {
                (&mut tips.origin, b)
            } else {
                continue;
            };
            map.insert(branch.to_owned(), parse_log(&f[1..]));
        }
        Ok(tips)
    }

    /// [`RepoStore::behind_ahead`] of every branch in `tips.heads`. Counts depend on commits
    /// only, so they are remembered; commits are only walked for pairs never seen before.
    pub async fn behind_ahead_all(
        &self,
        project_id: ProjectId,
        tips: &Tips,
    ) -> anyhow::Result<HashMap<String, (i64, i64)>> {
        let mut h = DefaultHasher::new();
        for c in tips.origin.values() {
            c.sha.hash(&mut h);
        }
        let all_origin = format!("all:{:x}", h.finish());
        let mut out = HashMap::with_capacity(tips.heads.len());
        let mut todo = Vec::new();
        {
            let known = self.counts.lock().expect("counts lock");
            for (branch, c) in &tips.heads {
                let other = tips.origin.get(branch).map_or(&all_origin, |o| &o.sha);
                if *other == c.sha {
                    out.insert(branch.clone(), (0, 0));
                } else {
                    let key = (c.sha.clone(), other.clone());
                    match known.get(&key) {
                        Some(n) => {
                            out.insert(branch.clone(), *n);
                        }
                        None => todo.push((branch.clone(), key)),
                    }
                }
            }
        }
        let counted: Vec<_> = futures::stream::iter(todo)
            .map(|(branch, key)| async move {
                let n = self.behind_ahead(project_id, &branch).await?;
                anyhow::Ok((branch, key, n))
            })
            .buffer_unordered(PARALLEL)
            .try_collect()
            .await?;
        let mut known = self.counts.lock().expect("counts lock");
        if known.len() > 50_000 {
            known.clear();
        }
        for (branch, key, n) in counted {
            out.insert(branch, n);
            known.insert(key, n);
        }
        Ok(out)
    }

    /// Make sure the Hub has `branch` itself, starting from `origin/<branch>`. `false`: it
    /// exists nowhere.
    pub async fn ensure_local(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<bool> {
        check_branch(branch)?;
        let head = format!("refs/heads/{branch}");
        if self.rev_parse(project_id, &head).await?.is_some() {
            return Ok(true);
        }
        let Some(sha) = self
            .rev_parse(project_id, &format!("{ORIGIN}{branch}"))
            .await?
        else {
            return Ok(false);
        };
        if let Err(e) = self.create_branch(project_id, branch, &sha, false).await {
            // Somebody else was faster?
            if self.rev_parse(project_id, &head).await?.is_none() {
                return Err(e);
            }
        }
        Ok(true)
    }

    /// `tip` and the commits before it along first parents, at most `max`: the line a branch
    /// went along, without what merges brought in.
    pub async fn first_parents(
        &self,
        project_id: ProjectId,
        tip: &str,
        max: u32,
    ) -> anyhow::Result<HashSet<String>> {
        let max = format!("--max-count={max}");
        let args = [
            "rev-list",
            "--first-parent",
            &max,
            "--end-of-options",
            tip,
            "--",
        ];
        let out = self.git(project_id, &args).await?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    /// A branch's own commits, newest first: from `tip` along first parents until a commit in
    /// `stop` (the line of the branch it left), at most `limit`. `true`: there are more.
    pub async fn lane_commits(
        &self,
        project_id: ProjectId,
        tip: &str,
        stop: &HashSet<String>,
        limit: u32,
    ) -> anyhow::Result<(Vec<GraphCommit>, bool)> {
        let max = format!("--max-count={}", limit + 1);
        let out = self
            .git_raw(
                project_id,
                None,
                &[
                    "log",
                    "-z",
                    "--first-parent",
                    "--no-patch",
                    "--no-color",
                    "--no-show-signature",
                    "--no-notes",
                    "--encoding=UTF-8",
                    "--format=tformat:%H%x00%P%x00%an%x00%ct%x00%s",
                    &max,
                    "--end-of-options",
                    tip,
                    "--",
                ],
                None,
            )
            .await?;
        let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
        let mut commits = Vec::new();
        for c in fields.chunks_exact(5).map(parse_log) {
            if stop.contains(&c.sha) {
                return Ok((commits, false));
            }
            if commits.len() as u32 == limit {
                return Ok((commits, true));
            }
            commits.push(GraphCommit {
                sha: c.sha,
                parents: c.parents,
                author: c.author,
                subject: c.subject,
                at: c.committed_at,
                ci: None,
            });
        }
        Ok((commits, false))
    }

    /// Latest commit of the Hub's copy, else of origin's.
    pub async fn tip(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<Option<String>> {
        check_branch(branch)?;
        for prefix in ["refs/heads/", ORIGIN] {
            let sha = self
                .rev_parse(project_id, &format!("{prefix}{branch}"))
                .await?;
            if sha.is_some() {
                return Ok(sha);
            }
        }
        Ok(None)
    }

    /// How many commits only `branch` has: they are in no other branch here or on origin.
    /// `on_origin`: `origin/<branch>` doesn't count either, it goes too.
    pub async fn own_commits(
        &self,
        project_id: ProjectId,
        branch: &str,
        on_origin: bool,
    ) -> anyhow::Result<u32> {
        check_branch(branch)?;
        let theirs = format!("{ORIGIN}{branch}");
        let mut from = vec![
            format!("refs/heads/{branch}"),
            // What its folder has checked out instead.
            format!("refs/turnout/worktree/{branch}"),
        ];
        if on_origin {
            from.push(theirs);
        }
        let mut args = vec!["rev-list".to_owned(), "--count".into()];
        for name in from {
            args.extend(self.rev_parse(project_id, &name).await?);
        }
        if args.len() == 2 {
            return Ok(0);
        }
        args.push("--not".into());
        args.push(format!("--exclude={branch}"));
        args.push("--branches".into());
        if on_origin {
            args.push(format!("--exclude=origin/{branch}"));
        }
        args.push("--remotes".into());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(self.git(project_id, &args).await?.parse()?)
    }

    /// How many commits of `commit` are in no branch. Fails if the Hub doesn't have it.
    pub async fn unsaved_commits(
        &self,
        project_id: ProjectId,
        commit: &str,
    ) -> anyhow::Result<u32> {
        anyhow::ensure!(
            !commit.is_empty()
                && !commit.starts_with('-')
                && commit.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid commit reference"
        );
        let args = [
            "rev-list",
            "--count",
            commit,
            "--not",
            "--branches",
            "--remotes",
        ];
        Ok(self.git(project_id, &args).await?.parse()?)
    }

    /// Delete the Hub's copy of `branch` and all that nodes have set aside for it.
    pub async fn forget_branch(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        check_branch(branch)?;
        let mut names: Vec<String> = [
            "refs/heads",
            "refs/turnout/worktree",
            "refs/turnout/offline",
        ]
        .map(|at| format!("{at}/{branch}"))
        .into();
        let incoming = self
            .list_refs(project_id, crate::branches::INCOMING)
            .await?;
        names.extend(
            incoming
                .into_keys()
                .filter(|n| n.split_once('/').is_some_and(|(_, b)| b == branch))
                .map(|n| format!("{}{n}", crate::branches::INCOMING)),
        );
        let mut script = String::new();
        for name in names {
            if self.rev_parse(project_id, &name).await?.is_some() {
                script.push_str(&format!("delete {name}\n"));
            }
        }
        self.update_refs(project_id, script).await
    }

    /// Delete `branch` on origin, if it is still as the Hub knows it. Returns whether origin has
    /// one of that name afterwards: a folder's own remote is not touched.
    pub async fn delete_on_origin(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<bool> {
        check_branch(branch)?;
        let folder = self.origin_folder(project_id).await?.is_some();
        let known = match folder {
            true => format!("{FOLDER_REFS}/heads/{branch}"),
            false => format!("{ORIGIN}{branch}"),
        };
        let theirs = format!("{ORIGIN}{branch}");
        if let Some(sha) = self.rev_parse(project_id, &known).await? {
            let lease = format!("--force-with-lease=refs/heads/{branch}:{sha}");
            let spec = format!(":refs/heads/{branch}");
            let args = ["push", "--quiet", "--no-verify", &lease, "origin", &spec];
            if let Err(e) = self.net(project_id, &[], Ssh::Hub, &args).await {
                let text = e.to_string();
                if text.contains("(stale info)") {
                    anyhow::bail!("it has changed there meanwhile. Sync and look again");
                }
                if text.contains("deletion of the current branch") {
                    anyhow::bail!("it is checked out in the project's folder");
                }
                // Deleted there already.
                if !text.contains("remote ref does not exist") {
                    return Err(e);
                }
            }
            if folder {
                self.update_refs(project_id, format!("delete {known}\n"))
                    .await?;
                let before = self.list_refs(project_id, ORIGIN).await?;
                self.compose_folder_origin(project_id, &before).await?;
            } else {
                self.update_refs(project_id, format!("delete {theirs}\n"))
                    .await?;
            }
        }
        Ok(self.rev_parse(project_id, &theirs).await?.is_some())
    }

    /// Pack what piled up, and drop old objects that nothing refers to. Does nothing while there
    /// is little.
    pub async fn tidy(&self, project_id: ProjectId) -> anyhow::Result<()> {
        // Mirrors never do this by themselves (`gc.auto` is 0), in the middle of a request.
        let args = [
            "-c",
            "gc.auto=2000",
            "-c",
            "gc.autoDetach=false",
            "gc",
            "--auto",
            "--quiet",
        ];
        self.git(project_id, &args).await.map(drop)
    }

    /// The branch that `branch` was most likely started from: the one it has the fewest
    /// commits on top of. Ties go to `prefer`.
    pub async fn closest_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        prefer: &str,
    ) -> anyhow::Result<Option<String>> {
        check_branch(branch)?;
        let out = self
            .git(
                project_id,
                &[
                    "for-each-ref",
                    &format!("--format=%(ahead-behind:refs/heads/{branch}) %(refname)"),
                    "refs/heads/",
                ],
            )
            .await?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut it = l.splitn(3, ' ');
                let ahead: u64 = it.next()?.parse().ok()?;
                let behind: u64 = it.next()?.parse().ok()?;
                let name = it.next()?.strip_prefix("refs/heads/")?;
                (name != branch).then_some((behind, name != prefer, ahead, name))
            })
            .min()
            .map(|(.., name)| name.to_owned()))
    }

    /// A branch, here or on origin (`origin/…`), whose latest commit is `commit`.
    pub async fn branch_at(
        &self,
        project_id: ProjectId,
        commit: &str,
    ) -> anyhow::Result<Option<String>> {
        let at = format!("--points-at={commit}");
        let args = ["for-each-ref", &at, "--format=%(refname)"];
        let args = [&args[..], &["refs/heads/", ORIGIN]].concat();
        let refs = self.git(project_id, &args).await?;
        Ok(refs.lines().find_map(|r| {
            let origin = || Some(format!("origin/{}", r.strip_prefix(ORIGIN)?));
            let local = r.strip_prefix("refs/heads/").map(str::to_owned);
            local.or_else(origin).filter(|b| b != "origin/HEAD")
        }))
    }

    /// Which of `paths` have conflict markers in `commit` that `before` didn't have.
    pub async fn conflict_markers(
        &self,
        project_id: ProjectId,
        commit: &str,
        before: &str,
        paths: &[String],
    ) -> anyhow::Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(vec![]);
        }
        let marked = async |rev: &str| {
            let mut cmd = self.base_cmd(project_id);
            cmd.env("GIT_LITERAL_PATHSPECS", "1")
                .args(["grep", "-I", "-l", "-z", "-E", "^(<{7}|>{7}) ", rev, "--"])
                .args(paths);
            let out = cmd.output().await?;
            anyhow::ensure!(
                matches!(out.status.code(), Some(0 | 1)),
                "git grep failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            let prefix = format!("{rev}:");
            anyhow::Ok(
                String::from_utf8_lossy(&out.stdout)
                    .split('\0')
                    .filter_map(|l| l.strip_prefix(&prefix).map(str::to_owned))
                    .collect::<BTreeSet<_>>(),
            )
        };
        let now = marked(commit).await?;
        if now.is_empty() {
            return Ok(vec![]);
        }
        let old = marked(before).await?;
        Ok(now.difference(&old).cloned().collect())
    }

    /// Run a git command that talks to another computer: never asks anything, gives up on
    /// its own. Returns stdout and stderr together on failure.
    pub(super) async fn net(
        &self,
        project_id: ProjectId,
        config: &[(&str, &str)],
        ssh: Ssh<'_>,
        args: &[&str],
    ) -> anyhow::Result<String> {
        let mut config = config.to_vec();
        // Stalled, not just slow.
        config.extend([("http.lowSpeedLimit", "500"), ("http.lowSpeedTime", "30")]);
        let mut cmd = self.cmd_with(project_id, &config);
        cmd.env("GIT_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GIT_ALLOW_PROTOCOL", "http:https:ssh:file");
        let (configured, hub_key) = match ssh {
            Ssh::Folder(c) => (c.map(str::to_owned), None),
            Ssh::Hub => {
                let c = match std::env::var("GIT_SSH_COMMAND") {
                    Ok(c) => Some(c),
                    Err(_) => {
                        self.git_opt(project_id, &["config", "core.sshCommand"])
                            .await?
                    }
                };
                (c, self.hub_ssh_options(project_id))
            }
        };
        let explicit = configured.is_some();
        let command = configured.unwrap_or_else(|| "ssh".into());
        let program = command.split_whitespace().next().unwrap_or_default();
        if Path::new(program).file_name().is_some_and(|n| n == "ssh") {
            // ssh would ask on the terminal the Hub was started from.
            let mut c = format!("{command} -o BatchMode=yes -o ConnectTimeout=15");
            if let Some(o) = hub_key {
                c = format!("{c} {o}");
            } else if !explicit && matches!(ssh, Ssh::Hub) {
                // Never fall back to the Hub OS service account's `~/.ssh/id_*` or `SSH_AUTH_SOCK`
                // when a user has not configured a personal Turnout SSH key.
                c = format!("{c} -F /dev/null -o IdentitiesOnly=yes -o IdentityAgent=none");
            }
            cmd.env("GIT_SSH_COMMAND", c);
        } else if explicit {
            cmd.env("GIT_SSH_COMMAND", command);
        }
        let what = args.first().copied().unwrap_or_default();
        let out = tokio::time::timeout(NET_TIMEOUT, cmd.args(args).output())
            .await
            .map_err(|_| anyhow::anyhow!("git {what} took too long"))??;
        if !out.status.success() {
            let text = [&out.stderr[..], &out.stdout[..]]
                .map(|b| String::from_utf8_lossy(b).trim().to_owned())
                .join("\n");
            anyhow::bail!("git {what} failed ({}): {}", out.status, text.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    async fn fetch(
        &self,
        project_id: ProjectId,
        remote: &str,
        config: &[(&str, &str)],
        ssh: Ssh<'_>,
        specs: &[&str],
    ) -> anyhow::Result<()> {
        let mut args = vec![
            "fetch",
            "--prune",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            // Only the refs asked for, not the remote's configured ones as well.
            "--refmap=",
            remote,
        ];
        args.extend(specs);
        self.net(project_id, config, ssh, &args).await.map(drop)
    }

    /// Can the Hub's `git` reach `url` with its logins? A folder must be a repository's root.
    pub async fn check_remote(&self, project_id: ProjectId, url: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!url.starts_with('-'), "that is not a Git address");
        if let Some(folder) = local_repo_path(url) {
            super::inspect_local_repo(&folder).await?;
            return Ok(());
        }
        self.net(
            project_id,
            &[],
            Ssh::Hub,
            &["ls-remote", "--symref", "--", url, "HEAD"],
        )
        .await
        .map(drop)
    }

    /// Point `origin` at `url`, or remove it, and forget all the old one had: its branches,
    /// what the Hub last agreed with it on, a folder's branches. The project's own branches stay.
    pub async fn set_origin(&self, project_id: ProjectId, url: Option<&str>) -> anyhow::Result<()> {
        if let Some(u) = url {
            anyhow::ensure!(!u.starts_with('-'), "that is not a Git address");
        }
        let had = self
            .git_opt(project_id, &["remote", "get-url", "origin"])
            .await?
            .is_some();
        match (had, url) {
            (true, Some(u)) => drop(
                self.git(project_id, &["remote", "set-url", "--", "origin", u])
                    .await?,
            ),
            (false, Some(u)) => drop(
                self.git(project_id, &["remote", "add", "--", "origin", u])
                    .await?,
            ),
            (true, None) => drop(
                self.git(project_id, &["remote", "remove", "origin"])
                    .await?,
            ),
            (false, None) => {}
        }
        let folder = format!("{FOLDER_REFS}/");
        let mut script = String::new();
        for prefix in [ORIGIN, super::history::SEEN_REFS, folder.as_str()] {
            for name in self.list_refs(project_id, prefix).await?.keys() {
                script.push_str(&format!("delete {prefix}{name}\n"));
            }
        }
        self.update_refs(project_id, script).await?;
        // Unset already: exit code 5.
        let _ = self
            .git_opt(project_id, &["config", "--unset", "turnout.folderRemote"])
            .await;
        Ok(())
    }

    /// Update `refs/remotes/origin/*` from `origin`; branches deleted there disappear. For a
    /// folder on this computer this doesn't use the network, see [`Self::fetch_folder_remote`].
    pub async fn fetch_origin(&self, project_id: ProjectId) -> anyhow::Result<Fetched> {
        let before = self.list_refs(project_id, ORIGIN).await?;
        let Some(folder) = self.origin_folder(project_id).await? else {
            self.fetch(
                project_id,
                "origin",
                &[],
                Ssh::Hub,
                &["+refs/heads/*:refs/remotes/origin/*"],
            )
            .await?;
            let after = self.list_refs(project_id, ORIGIN).await?;
            return Ok(Fetched::between(&before, &after));
        };
        let heads = format!("+refs/heads/*:{FOLDER_REFS}/heads/*");
        let mut specs = vec![heads.as_str()];
        let tracking;
        if let Some(r) = folder_remote(&folder).await? {
            tracking = format!("+refs/remotes/{}/*:{FOLDER_REFS}/tracking/*", r.name);
            specs.push(&tracking);
        }
        self.fetch(project_id, "origin", &[], Ssh::Folder(None), &specs)
            .await?;
        self.compose_folder_origin(project_id, &before).await
    }

    /// Ask the remote of the folder a project was imported from for its branches. `None`:
    /// the project's origin isn't a folder, or the folder has no remote.
    pub async fn fetch_folder_remote(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<Option<Fetched>> {
        let Some(folder) = self.origin_folder(project_id).await? else {
            return Ok(None);
        };
        let remote_refs = format!("{FOLDER_REFS}/remote/");
        let Some(r) = folder_remote(&folder).await? else {
            return Ok(None);
        };
        // The folder got another remote: forget what the old one had.
        let id = blake3::hash(r.url.as_bytes()).to_hex()[..16].to_owned();
        let key = "turnout.folderRemote";
        if self.git_opt(project_id, &["config", key]).await?.as_ref() != Some(&id) {
            let old = self.list_refs(project_id, &remote_refs).await?;
            let script: String = old
                .keys()
                .map(|b| format!("delete {remote_refs}{b}\n"))
                .collect();
            self.update_refs(project_id, script).await?;
            self.git(project_id, &["config", key, &id]).await?;
        }
        // The URL goes through the environment, it may contain a password.
        self.fetch(
            project_id,
            "turnout-folder",
            &[("remote.turnout-folder.url", &r.url)],
            Ssh::Folder(r.ssh_command.as_deref()),
            &[&format!("+refs/heads/*:{remote_refs}*")],
        )
        .await?;
        let before = self.list_refs(project_id, ORIGIN).await?;
        Ok(Some(self.compose_folder_origin(project_id, &before).await?))
    }

    async fn origin_folder(&self, project_id: ProjectId) -> anyhow::Result<Option<PathBuf>> {
        Ok(self
            .git_opt(project_id, &["remote", "get-url", "origin"])
            .await?
            .and_then(|u| local_repo_path(&u)))
    }

    async fn compose_folder_origin(
        &self,
        project_id: ProjectId,
        before: &BTreeMap<String, String>,
    ) -> anyhow::Result<Fetched> {
        let part = async |p: &str| {
            self.list_refs(project_id, &format!("{FOLDER_REFS}/{p}/"))
                .await
        };
        let mut want = part("heads").await?;
        let mut theirs = part("remote").await?;
        if theirs.is_empty() {
            theirs = part("tracking").await?;
        }
        let names: BTreeSet<String> = want.keys().cloned().collect();
        for (b, sha) in theirs {
            if name_clash(&names, &b).is_none() {
                want.entry(b).or_insert(sha);
            }
        }
        let diff = Fetched::between(before, &want);
        // Deletions first: `a` may have become `a/b`.
        let script = |list: &[(String, String)], del: bool| -> String {
            list.iter()
                .map(|(b, sha)| match del {
                    true => format!("delete {ORIGIN}{b}\n"),
                    false => format!("update {ORIGIN}{b} {sha}\n"),
                })
                .collect()
        };
        self.update_refs(project_id, script(&diff.removed, true))
            .await?;
        self.update_refs(project_id, script(&diff.updated, false))
            .await?;
        Ok(diff)
    }

    /// `git update-ref --stdin`: all or nothing.
    async fn update_refs(&self, project_id: ProjectId, script: String) -> anyhow::Result<()> {
        if script.is_empty() {
            return Ok(());
        }
        let mut child = self
            .base_cmd(project_id)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        // A failed write means git exited early: its stderr says why.
        let _ = stdin.write_all(script.as_bytes()).await;
        drop(stdin);
        let out = child.wait_with_output().await?;
        anyhow::ensure!(
            out.status.success(),
            "git update-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(())
    }
}

/// The remote a folder's branches come from: `origin`, else the one its current branch
/// follows, else its only one.
async fn folder_remote(folder: &Path) -> anyhow::Result<Option<FolderRemote>> {
    let remotes = git_in(folder, &["remote"]).await?.unwrap_or_default();
    let remotes: Vec<&str> = remotes.lines().collect();
    let name = if remotes.contains(&"origin") {
        "origin".to_owned()
    } else {
        let head = git_in(folder, &["symbolic-ref", "-q", "--short", "HEAD"])
            .await?
            .unwrap_or_default();
        let followed = git_in(folder, &["config", &format!("branch.{head}.remote")])
            .await?
            .filter(|r| remotes.contains(&r.as_str()));
        match (followed, &remotes[..]) {
            (Some(r), _) => r,
            (None, [only]) => (*only).to_owned(),
            _ => return Ok(None),
        }
    };
    let Some(url) = git_in(folder, &["remote", "get-url", &name]).await? else {
        return Ok(None);
    };
    let before_slash = url.split('/').next().unwrap_or_default();
    let url = if url.contains("://") || before_slash.contains(':') || url.starts_with('/') {
        url
    } else {
        folder.join(url).display().to_string()
    };
    Ok(Some(FolderRemote {
        name,
        url,
        ssh_command: git_in(folder, &["config", "core.sshCommand"]).await?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_clash() {
        let names: BTreeSet<String> = ["a", "b/c/d", "e-f"].map(str::to_owned).into();
        for (n, clash) in [
            ("a/x", Some("a")),
            ("a/x/y", Some("a")),
            ("b", Some("b/c/d")),
            ("b/c", Some("b/c/d")),
            ("b/c/x", None),
            ("e", None),
            ("a", None),
        ] {
            assert_eq!(name_clash(&names, n).map(String::as_str), clash, "{n}");
        }
    }

    /// A lane's commits stop where it left its parent's line, also once it was merged back.
    #[tokio::test]
    async fn lane_commits_stop_at_the_parents_line() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
                .args(args)
                .current_dir(&work)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        let c = |m: &str| {
            git(&["commit", "-q", "--allow-empty", "-m", m]);
            git(&["rev-parse", "HEAD"])
        };
        c("one");
        c("two");
        git(&["switch", "-q", "-c", "feat"]);
        let f1 = c("f1");
        let f2 = c("f2");
        git(&["switch", "-q", "main"]);
        c("three");
        let store = RepoStore::new(tmp.path().join("repos"));
        let p = ProjectId::new();
        store
            .init_bare(p, Some(work.to_str().unwrap()))
            .await
            .unwrap();
        store.fetch_origin(p).await.unwrap();
        let tip = |b: &str| format!("refs/remotes/origin/{b}");

        let main = store.first_parents(p, &tip("main"), 100).await.unwrap();
        let (feat, more) = store
            .lane_commits(p, &tip("feat"), &main, 10)
            .await
            .unwrap();
        let shas: Vec<_> = feat.iter().map(|c| c.sha.clone()).collect();
        assert_eq!(shas, [f2.clone(), f1.clone()]);
        assert!(!more);
        assert_eq!(feat[0].subject, "f2");
        assert_eq!(feat[0].author, "T");

        // Merged: main's line now goes through the merge, feat keeps its own two.
        git(&["merge", "-q", "--no-ff", "-m", "Merge feat", "feat"]);
        store.fetch_origin(p).await.unwrap();
        let main = store.first_parents(p, &tip("main"), 100).await.unwrap();
        let (feat, _) = store
            .lane_commits(p, &tip("feat"), &main, 10)
            .await
            .unwrap();
        assert_eq!(feat.len(), 2);
        let (spine, more) = store
            .lane_commits(p, &tip("main"), &HashSet::new(), 3)
            .await
            .unwrap();
        assert_eq!(spine[0].subject, "Merge feat");
        assert_eq!(spine[0].parents[1], f2);
        assert_eq!(spine.len(), 3);
        assert!(more);
    }
}
