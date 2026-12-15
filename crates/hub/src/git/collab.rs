//! Git for working with others (`docs/Git.md`, "Working with others", "Small repairs"), on the
//! bare mirror:
//!
//! * [`RepoStore::incoming`]: what came in on `origin/<b>`, by whom, and whether the branch's own
//!   commits may be rebased (never published, no merges).
//! * [`RepoStore::replay`]: a rebase without a checkout, one `merge-tree` per commit (Git 2.40+;
//!   `git replay` would need 2.44). Touches no ref.
//! * [`RepoStore::already_in`]: a branch squashed or rebased into another counts as merged.
//! * [`RepoStore::stacked`]: where a branch forked from a parent that went elsewhere.
//!
//! Answers depend on commits only, so they are remembered by commit.

use super::RepoStore;
use std::collections::HashMap;
use turnout_protocol::ids::ProjectId;

/// What [`RepoStore::incoming`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingCommits {
    pub commits: u32,
    /// Most commits first.
    pub authors: Vec<String>,
    /// Commits only the branch has.
    pub own: u32,
    pub can_rebase: bool,
}

/// Result of [`RepoStore::replay`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Replayed {
    /// The new tip (`onto` itself if every commit was there already).
    Done(String),
    Conflicts(Vec<String>),
    /// A merge commit (or a root commit) among them: that is no plain rebase.
    NotLinear,
}

#[derive(Default)]
pub(super) struct Memo {
    incoming: HashMap<(String, String), IncomingCommits>,
    already_in: HashMap<(String, String), Option<(String, i64)>>,
    stacked: HashMap<(String, String), Option<(String, u32)>>,
}

impl Memo {
    fn trim(&mut self) {
        if self.incoming.len() + self.already_in.len() + self.stacked.len() > 20_000 {
            *self = Self::default();
        }
    }
}

impl RepoStore {
    fn memo(&self) -> std::sync::MutexGuard<'_, Memo> {
        self.collab.lock().expect("collab memo")
    }

    /// Commits of `theirs` that `ours` doesn't have, and what bringing them in may do. `None`:
    /// there are none.
    pub async fn incoming(
        &self,
        p: ProjectId,
        ours: &str,
        theirs: &str,
    ) -> anyhow::Result<Option<IncomingCommits>> {
        let key = (ours.to_owned(), theirs.to_owned());
        let known = self.memo().incoming.get(&key).cloned();
        let mut found = match known {
            Some(f) => f,
            None => {
                let f = self.read_incoming(p, ours, theirs).await?;
                let mut memo = self.memo();
                memo.trim();
                memo.incoming.insert(key, f.clone());
                f
            }
        };
        if found.commits == 0 {
            return Ok(None);
        }
        // Depends on every branch of origin, so it is not remembered. Rewriting what somebody may
        // have fetched would leave them with copies.
        if found.can_rebase {
            let unpublished = [ours, "--not", theirs, "--remotes"];
            found.can_rebase = self.count(p, &unpublished).await? == found.own;
        }
        Ok(Some(found))
    }

    /// [`Self::incoming`] without the part that depends on other branches.
    async fn read_incoming(
        &self,
        p: ProjectId,
        ours: &str,
        theirs: &str,
    ) -> anyhow::Result<IncomingCommits> {
        let range = format!("{ours}..{theirs}");
        let names = self
            .git(p, &["log", "--format=%an", "--end-of-options", &range])
            .await?;
        let mut by: HashMap<&str, u32> = HashMap::new();
        for n in names.lines() {
            *by.entry(n.trim()).or_default() += 1;
        }
        let mut authors: Vec<(&str, u32)> = by.into_iter().collect();
        authors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mine = format!("{theirs}..{ours}");
        let own = self.count(p, &[&mine]).await?;
        let can_rebase = own > 0 && self.count(p, &["--min-parents=2", &mine]).await? == 0;
        Ok(IncomingCommits {
            commits: names.lines().count() as u32,
            authors: authors.into_iter().map(|(n, _)| n.to_owned()).collect(),
            own,
            can_rebase,
        })
    }

    /// Put the commits of `tip` that `upstream` doesn't have on top of `onto`, like `git rebase
    /// --onto <onto> <upstream> <tip>`. Commits whose changes are there already are left out.
    /// Authors stay, the committer is the user ([`RepoStore::user`]).
    pub async fn replay(
        &self,
        p: ProjectId,
        upstream: &str,
        tip: &str,
        onto: &str,
    ) -> anyhow::Result<Replayed> {
        let range = format!("{upstream}..{tip}");
        let list = self
            .git(
                p,
                &[
                    "rev-list",
                    "--reverse",
                    "--topo-order",
                    "--parents",
                    "--end-of-options",
                    &range,
                ],
            )
            .await?;
        let mut commits = Vec::new();
        for line in list.lines() {
            match line.split_whitespace().collect::<Vec<_>>()[..] {
                [c, parent] => commits.push((c.to_owned(), parent.to_owned())),
                _ => return Ok(Replayed::NotLinear),
            }
        }
        let committer = self.user(p).await?;
        let mut at = self
            .rev_parse(p, onto)
            .await?
            .ok_or_else(|| anyhow::anyhow!("{onto} does not exist"))?;
        for (c, parent) in commits {
            let base = format!("--merge-base={parent}");
            let out = self
                .base_cmd(p)
                .args(["-c", "core.quotepath=false", "merge-tree", "--write-tree"])
                .args(["--name-only", "--no-messages", &base, &at, &c])
                .output()
                .await?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let mut lines = text.lines();
            let tree = lines.next().unwrap_or_default().to_owned();
            match out.status.code() {
                Some(0) => {}
                Some(1) => {
                    let paths = lines.filter(|l| !l.is_empty()).map(str::to_owned);
                    return Ok(Replayed::Conflicts(paths.collect()));
                }
                _ => anyhow::bail!(
                    "git merge-tree failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            }
            if self
                .git(p, &["rev-parse", &format!("{at}^{{tree}}")])
                .await?
                == tree
            {
                continue; // already there
            }
            let meta = self
                .git_raw(
                    p,
                    None,
                    &[
                        "log",
                        "-1",
                        "--format=%an%x00%ae%x00%ad%x00%B",
                        "--date=raw",
                        &c,
                    ],
                    None,
                )
                .await?;
            let meta = String::from_utf8_lossy(&meta).into_owned();
            let f: Vec<&str> = meta.splitn(4, '\0').collect();
            let [name, email, date, message] = f[..] else {
                anyhow::bail!("can't read commit {c}");
            };
            let out = self
                .base_cmd(p)
                .args(["-c", "commit.gpgsign=false", "commit-tree", "--no-gpg-sign"])
                .args(["-p", &at, "-m", message.trim_end(), &tree])
                .env("GIT_AUTHOR_NAME", name)
                .env("GIT_AUTHOR_EMAIL", email)
                .env("GIT_AUTHOR_DATE", date)
                .env("GIT_COMMITTER_NAME", &committer.0)
                .env("GIT_COMMITTER_EMAIL", &committer.1)
                .output()
                .await?;
            anyhow::ensure!(
                out.status.success(),
                "git commit-tree failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            at = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        }
        Ok(Replayed::Done(at))
    }

    /// Whether everything `tip` changed since it forked from `base` is in `base` already, as other
    /// commits (squashed, rebased, cherry-picked). Returns the commit of `base` that has it, or
    /// failing that the first one after `tip`, with its time (ms). A branch with nothing of its
    /// own, or one merged as it is, is not "already in": that is plain Git.
    pub async fn already_in(
        &self,
        p: ProjectId,
        tip: &str,
        base: &str,
    ) -> anyhow::Result<Option<(String, i64)>> {
        let key = (tip.to_owned(), base.to_owned());
        if let Some(found) = self.memo().already_in.get(&key) {
            return Ok(found.clone());
        }
        let found = self.find_already_in(p, tip, base).await?;
        let mut memo = self.memo();
        memo.trim();
        memo.already_in.insert(key, found.clone());
        Ok(found)
    }

    async fn find_already_in(
        &self,
        p: ProjectId,
        tip: &str,
        base: &str,
    ) -> anyhow::Result<Option<(String, i64)>> {
        let Some(fork) = self.git_opt(p, &["merge-base", tip, base]).await? else {
            return Ok(None);
        };
        if fork == tip || fork == base {
            return Ok(None);
        }
        let since = self
            .git(p, &["log", "-1", "--format=%ct", tip])
            .await?
            .parse::<i64>()?;
        // Base's commits since the branch's last one, oldest first: one of them took it in.
        let after = self
            .git(
                p,
                &[
                    "log",
                    "--format=%H %ct",
                    "--reverse",
                    "--first-parent",
                    &format!("--since={since}"),
                    "--end-of-options",
                    &format!("{fork}..{base}"),
                ],
            )
            .await?;
        let after: Vec<(String, i64)> = after
            .lines()
            .filter_map(|l| {
                let (c, t) = l.split_once(' ')?;
                Some((c.to_owned(), t.parse::<i64>().ok()? * 1000))
            })
            .collect();
        let Some(first) = after.first().cloned() else {
            return Ok(None);
        };
        // The same changes as one commit (squash merge): same patch id.
        let theirs = self.patch_id(p, &["diff-tree", "-p", &fork, tip]).await?;
        if !theirs.is_empty() {
            for (c, t) in after.iter().take(200) {
                if self.patch_id(p, &["diff-tree", "-p", c]).await? == theirs {
                    return Ok(Some((c.clone(), *t)));
                }
            }
        }
        // Spread over several (rebase merge), or mixed with others: merging changes nothing.
        let merged = match self.merge_tree(p, base, tip).await? {
            Ok(tree) => {
                tree == self
                    .git(p, &["rev-parse", &format!("{base}^{{tree}}")])
                    .await?
            }
            Err(_) => false,
        };
        Ok(merged.then_some(first))
    }

    /// `git patch-id --stable` of what `args` prints; empty if there is no change.
    async fn patch_id(&self, p: ProjectId, args: &[&str]) -> anyhow::Result<String> {
        let diff = self.git_raw(p, None, args, None).await?;
        if diff.is_empty() {
            return Ok(String::new());
        }
        let out = self
            .git_raw(p, None, &["patch-id", "--stable"], Some(diff))
            .await?;
        let out = String::from_utf8_lossy(&out);
        Ok(out.split_whitespace().next().unwrap_or_default().to_owned())
    }

    /// `branch` forked from `parent_tip`, which went into `onto` as other commits: where it forked
    /// (the old parent) and how many commits are its own. `None` when it doesn't need moving.
    pub async fn stacked(
        &self,
        p: ProjectId,
        branch: &str,
        parent_tip: &str,
        onto: &str,
    ) -> anyhow::Result<Option<(String, u32)>> {
        let key = (format!("{branch} {parent_tip}"), onto.to_owned());
        if let Some(found) = self.memo().stacked.get(&key) {
            return Ok(found.clone());
        }
        let mut found = None;
        if let Some(old) = self.git_opt(p, &["merge-base", branch, parent_tip]).await?
            // Merged as it is: the branch only needs `onto` merged in, which Git does by itself.
            && !self.is_ancestor(p, &old, onto).await?
        {
            let own = self.count(p, &[&format!("{old}..{branch}")]).await?;
            found = (own > 0).then_some((old, own));
        }
        let mut memo = self.memo();
        memo.trim();
        memo.stacked.insert(key, found.clone());
        Ok(found)
    }

    /// Tags (`refs/tags/*`), newest first, at most `max`: `(name, commit, time in ms)`.
    pub async fn tags(
        &self,
        p: ProjectId,
        max: usize,
    ) -> anyhow::Result<Vec<(String, String, i64)>> {
        let count = format!("--count={max}");
        let out = self
            .git(
                p,
                &[
                    "for-each-ref",
                    "--sort=-creatordate",
                    &count,
                    "--format=%(refname:strip=2) %(*objectname) %(objectname) %(creatordate:unix)",
                    "refs/tags/",
                ],
            )
            .await?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(' ').collect();
                let [name, peeled, sha, at] = f[..] else {
                    return None;
                };
                // Annotated tags point at a tag object; what counts is its commit.
                let commit = if peeled.is_empty() { sha } else { peeled };
                Some((
                    name.to_owned(),
                    commit.to_owned(),
                    at.parse::<i64>().ok()? * 1000,
                ))
            })
            .collect())
    }

    /// Move `branch` from `from` to `to`, which need not be a fast-forward; `None`: create it.
    /// Whoever moves a branch other than forward keeps an undo point first (`history::keep`).
    pub async fn move_branch(
        &self,
        p: ProjectId,
        branch: &str,
        from: Option<&str>,
        to: &str,
    ) -> anyhow::Result<()> {
        super::check_branch(branch)?;
        let r = format!("refs/heads/{branch}");
        let from = from.unwrap_or("0000000000000000000000000000000000000000");
        self.git(p, &["update-ref", "-m", "turnout: move", &r, to, from])
            .await
            .map(drop)
    }

    /// Call `from` `to`: the branch and what nodes set aside for it. Where `to` exists already
    /// (the node offered it meanwhile), it stays as it is.
    pub async fn rename_branch(&self, p: ProjectId, from: &str, to: &str) -> anyhow::Result<()> {
        super::check_branch(from)?;
        super::check_branch(to)?;
        let mut script = String::new();
        for at in [
            "refs/heads",
            "refs/turnout/worktree",
            "refs/turnout/offline",
        ] {
            let sha = async |name: &str| {
                self.git_opt(p, &["rev-parse", "--verify", "--quiet", name])
                    .await
            };
            let old = format!("{at}/{from}");
            let Some(was) = sha(&old).await? else {
                continue;
            };
            if sha(&format!("{at}/{to}")).await?.is_none() {
                script.push_str(&format!("create {at}/{to} {was}\n"));
            }
            script.push_str(&format!("delete {old} {was}\n"));
        }
        if script.is_empty() {
            return Ok(());
        }
        self.git_raw(
            p,
            None,
            &["update-ref", "--stdin"],
            Some(script.into_bytes()),
        )
        .await
        .map(drop)
    }

    /// Branches (`refs/heads/*`) that have `commit`.
    pub async fn branches_with(&self, p: ProjectId, commit: &str) -> anyhow::Result<Vec<String>> {
        let contains = format!("--contains={commit}");
        let out = self
            .git(
                p,
                &[
                    "for-each-ref",
                    &contains,
                    "--format=%(refname:strip=2)",
                    "refs/heads/",
                ],
            )
            .await?;
        Ok(out.lines().map(str::to_owned).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use tokio::process::Command;

    async fn sh(dir: &Path, who: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", &format!("user.name={who}"), "-c", "user.email=x@x"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(["-c", "tag.gpgsign=false"])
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

    async fn commit(work: &Path, who: &str, file: &str, content: &str) -> String {
        tokio::fs::write(work.join(file), content).await.unwrap();
        sh(work, who, &["add", "."]).await;
        sh(
            work,
            who,
            &["commit", "-q", "-m", &format!("{file}={content}")],
        )
        .await;
        sh(work, who, &["rev-parse", "HEAD"]).await
    }

    /// Origin (bare), a colleague's clone of it, and the Hub's mirror (`hub` remote of the clone,
    /// so tests can put branches there as a node would).
    struct World {
        _tmp: tempfile::TempDir,
        work: PathBuf,
        store: RepoStore,
        p: ProjectId,
    }

    impl World {
        async fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let origin = tmp.path().join("origin.git");
            let work = tmp.path().join("work");
            tokio::fs::create_dir_all(&work).await.unwrap();
            let o = origin.to_str().unwrap();
            sh(tmp.path(), "T", &["init", "--bare", "-q", "-b", "main", o]).await;
            sh(&work, "T", &["init", "-q", "-b", "main"]).await;
            sh(&work, "T", &["remote", "add", "origin", o]).await;
            commit(&work, "T", "a.txt", "one\n").await;
            sh(&work, "T", &["push", "-q", "origin", "main"]).await;
            let store = RepoStore::new(tmp.path().join("repos"));
            let p = ProjectId::new();
            store.init_bare(p, Some(o)).await.unwrap();
            let hub = store.bare_path(p);
            sh(&work, "T", &["remote", "add", "hub", hub.to_str().unwrap()]).await;
            Self {
                _tmp: tmp,
                work,
                store,
                p,
            }
        }

        async fn git(&self, who: &str, args: &[&str]) -> String {
            sh(&self.work, who, args).await
        }

        async fn commit(&self, who: &str, file: &str, content: &str) -> String {
            commit(&self.work, who, file, content).await
        }

        async fn fetch(&self) {
            self.store.fetch_origin(self.p).await.unwrap();
        }

        async fn tip(&self, r: &str) -> String {
            self.store.rev_parse(self.p, r).await.unwrap().unwrap()
        }
    }

    #[tokio::test]
    async fn rebases_only_what_nobody_else_has() {
        let w = World::new().await;
        // feat on origin; the Hub has it plus one commit of its own.
        w.git("T", &["switch", "-q", "-c", "feat"]).await;
        w.commit("T", "f.txt", "1\n").await;
        w.git("T", &["push", "-q", "origin", "feat"]).await;
        w.commit("Me", "mine.txt", "mine\n").await;
        w.git("T", &["push", "-q", "hub", "feat"]).await;
        w.git("T", &["reset", "-q", "--hard", "HEAD~1"]).await;
        w.commit("Anna", "f.txt", "2\n").await;
        w.commit("Anna", "g.txt", "3\n").await;
        w.commit("Ben", "h.txt", "4\n").await;
        w.git("T", &["push", "-q", "origin", "feat"]).await;
        w.fetch().await;
        let (ours, theirs) = (
            w.tip("refs/heads/feat").await,
            w.tip("refs/remotes/origin/feat").await,
        );
        let found = w
            .store
            .incoming(w.p, &ours, &theirs)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.commits, 3);
        assert_eq!(found.authors, ["Anna", "Ben"]);
        assert_eq!((found.own, found.can_rebase), (1, true));
        assert!(
            w.store
                .incoming(w.p, &theirs, &theirs)
                .await
                .unwrap()
                .is_none()
        );

        let Replayed::Done(new) = w.store.replay(w.p, &theirs, &ours, &theirs).await.unwrap()
        else {
            panic!("conflicts");
        };
        let range = format!("{theirs}..{new}");
        assert_eq!(
            w.store
                .git(w.p, &["log", "--format=%an %s", &range])
                .await
                .unwrap(),
            "Me mine.txt=mine",
            "only the Hub's own commit moves, by its author"
        );
        assert!(w.store.is_ancestor(w.p, &theirs, &new).await.unwrap());
        // Nothing moved yet: the caller does that.
        assert_eq!(w.tip("refs/heads/feat").await, ours);
        w.store
            .move_branch(w.p, "feat", Some(&ours), &new)
            .await
            .unwrap();
        assert_eq!(w.tip("refs/heads/feat").await, new);

        // Once one of its commits is on origin (another branch), it is merged instead.
        w.git(
            "T",
            &["push", "-q", "origin", &format!("{ours}:refs/heads/shared")],
        )
        .await;
        w.fetch().await;
        let found = w
            .store
            .incoming(w.p, &ours, &theirs)
            .await
            .unwrap()
            .unwrap();
        assert!(!found.can_rebase);
    }

    #[tokio::test]
    async fn merges_among_own_commits_are_no_rebase() {
        let w = World::new().await;
        let base = w.tip("refs/remotes/origin/main").await;
        w.git("T", &["switch", "-q", "-c", "side"]).await;
        w.commit("T", "s.txt", "s\n").await;
        w.git("T", &["switch", "-q", "main"]).await;
        w.commit("T", "m.txt", "m\n").await;
        w.git("T", &["merge", "-q", "--no-edit", "side"]).await;
        w.git("T", &["push", "-q", "hub", "main"]).await;
        w.git("T", &["reset", "-q", "--hard", &base]).await;
        w.commit("Anna", "o.txt", "o\n").await;
        w.git("T", &["push", "-q", "origin", "main"]).await;
        w.fetch().await;
        let (ours, theirs) = (
            w.tip("refs/heads/main").await,
            w.tip("refs/remotes/origin/main").await,
        );
        let found = w
            .store
            .incoming(w.p, &ours, &theirs)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((found.own, found.can_rebase), (3, false));
        assert_eq!(
            w.store.replay(w.p, &theirs, &ours, &theirs).await.unwrap(),
            Replayed::NotLinear
        );
    }

    #[tokio::test]
    async fn a_conflicting_rebase_changes_nothing() {
        let w = World::new().await;
        let base = w.tip("refs/remotes/origin/main").await;
        let ours = w.commit("Me", "a.txt", "mine\n").await;
        w.git("T", &["reset", "-q", "--hard", &base]).await;
        let theirs = w.commit("Anna", "a.txt", "theirs\n").await;
        w.git(
            "T",
            &[
                "push",
                "-q",
                "hub",
                &format!("{ours}:refs/heads/x"),
                &format!("{theirs}:refs/heads/y"),
            ],
        )
        .await;
        assert_eq!(
            w.store.replay(w.p, &theirs, &ours, &theirs).await.unwrap(),
            Replayed::Conflicts(vec!["a.txt".into()])
        );
        assert_eq!(w.tip("refs/heads/x").await, ours);
    }

    #[tokio::test]
    async fn squashed_and_rebased_branches_are_merged() {
        let w = World::new().await;
        let base = w.tip("refs/remotes/origin/main").await;
        w.git("T", &["switch", "-q", "-c", "a"]).await;
        w.commit("T", "b.txt", "1\n").await;
        let a = w.commit("T", "b.txt", "2\n").await;
        w.git("T", &["switch", "-q", "-c", "b"]).await;
        let b = w.commit("T", "c.txt", "c\n").await;
        w.git("T", &["switch", "-q", "-c", "lone", &base]).await;
        let lone = w.commit("T", "l.txt", "l\n").await;
        w.git("T", &["switch", "-q", "main"]).await;
        w.commit("T", "m.txt", "m\n").await;
        w.git("T", &["merge", "-q", "--squash", "a"]).await;
        w.git("T", &["commit", "-q", "-m", "Squashed a"]).await;
        let squash = w.git("T", &["rev-parse", "HEAD"]).await;
        // Later edits of the same lines: the patch still matches the squash commit.
        let main = w.commit("T", "b.txt", "3\n").await;
        w.git("T", &["push", "-q", "hub", "a", "b", "lone", "main"])
            .await;

        let found = w.store.already_in(w.p, &a, &main).await.unwrap();
        assert_eq!(found.map(|f| f.0), Some(squash));
        assert_eq!(w.store.already_in(w.p, &lone, &main).await.unwrap(), None);
        assert_eq!(w.store.already_in(w.p, &base, &main).await.unwrap(), None);
        // b carries a's commits and one of its own.
        assert_eq!(w.store.already_in(w.p, &b, &main).await.unwrap(), None);

        // Stacked: b moves onto main without a's old commits.
        let (old, own) = w.store.stacked(w.p, &b, &a, &main).await.unwrap().unwrap();
        assert_eq!((old.as_str(), own), (a.as_str(), 1));
        let Replayed::Done(moved) = w.store.replay(w.p, &old, &b, &main).await.unwrap() else {
            panic!("conflicts");
        };
        let log = w
            .store
            .git(w.p, &["log", "--format=%s", &format!("{main}..{moved}")])
            .await
            .unwrap();
        assert_eq!(log, "c.txt=c");
        // Not stacked any more, nor when the parent was merged as it is.
        assert_eq!(w.store.stacked(w.p, &moved, &a, &main).await.unwrap(), None);
        assert_eq!(
            w.store.stacked(w.p, &lone, &base, &main).await.unwrap(),
            None
        );

        // A rebase merge: each commit as another one, on top of something else.
        w.git("T", &["switch", "-q", "-c", "r", &base]).await;
        w.commit("T", "r1.txt", "1\n").await;
        let r = w.commit("T", "r2.txt", "2\n").await;
        w.git("T", &["switch", "-q", "main"]).await;
        w.git("T", &["cherry-pick", &format!("{base}..{r}")]).await;
        let main = w.git("T", &["rev-parse", "HEAD"]).await;
        w.git("T", &["push", "-q", "hub", "r", "main"]).await;
        assert!(w.store.already_in(w.p, &r, &main).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn renames_branch_and_what_is_set_aside_for_it() {
        let w = World::new().await;
        let main = w.tip("refs/remotes/origin/main").await;
        w.git(
            "T",
            &["push", "-q", "hub", &format!("{main}:refs/heads/old")],
        )
        .await;
        w.git(
            "T",
            &[
                "push",
                "-q",
                "hub",
                &format!("{main}:refs/turnout/worktree/old"),
            ],
        )
        .await;
        w.store.rename_branch(w.p, "old", "new").await.unwrap();
        let heads = w.store.list_branches(w.p).await.unwrap();
        assert!(!heads.contains_key("old"));
        assert_eq!(heads["new"], main);
        assert_eq!(w.tip("refs/turnout/worktree/new").await, main);

        // The node offered the new name meanwhile, with more on it: that stays.
        let more = w.commit("T", "n.txt", "n\n").await;
        w.git(
            "T",
            &[
                "push",
                "-q",
                "hub",
                &format!("{main}:refs/heads/a"),
                &format!("{more}:refs/heads/b"),
            ],
        )
        .await;
        w.store.rename_branch(w.p, "a", "b").await.unwrap();
        let heads = w.store.list_branches(w.p).await.unwrap();
        assert!(!heads.contains_key("a"));
        assert_eq!(heads["b"], more);
    }

    #[tokio::test]
    async fn lists_tags_with_their_commits() {
        let w = World::new().await;
        let one = w.tip("refs/remotes/origin/main").await;
        w.git("T", &["tag", "v1"]).await;
        let two = w.commit("T", "x.txt", "x\n").await;
        w.git("T", &["tag", "-a", "-m", "second", "v2"]).await;
        w.git("T", &["push", "-q", "hub", "main", "v1", "v2"]).await;
        let tags = w.store.tags(w.p, 10).await.unwrap();
        let mut names: Vec<_> = tags.iter().map(|t| (t.0.as_str(), t.1.as_str())).collect();
        names.sort();
        assert_eq!(names, [("v1", one.as_str()), ("v2", two.as_str())]);
        assert_eq!(w.store.branches_with(w.p, &one).await.unwrap(), ["main"]);
    }
}
