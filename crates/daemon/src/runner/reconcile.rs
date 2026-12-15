//! A folder in which Git stopped half-way, and the agent that is to go on there. It doesn't matter
//! who started it and where: the state is in the folder, also on another node
//! ([`turnout_cas::unfinished`]), and the agent is told about it.

use super::{
    git::{self, git, git_ok, list_paths},
    workspace::TURNOUT_REMOTE,
};
use std::path::Path;
use turnout_cas::unfinished::{Op, git_dir, unresolved};
use turnout_protocol::rpc::StartMerge;

/// What is going on in `dir` and how to end it, for an agent. `None`: nothing.
pub(super) async fn describe(dir: &Path) -> Option<String> {
    let op = git::unfinished(dir).await?;
    let left = unresolved(dir).await.unwrap_or_default();
    let has = |f: &str| git_dir(dir).join(f);
    let title = std::fs::read_to_string(has("MERGE_MSG")).unwrap_or_default();
    let title = title.lines().next().unwrap_or_default().trim();
    let mut s = format!("Git is in the middle of a {op} in {}", dir.display());
    if !title.is_empty() {
        s.push_str(&format!(" (\"{title}\")"));
    }
    s.push_str(&match left.len() {
        0 => ". No conflicts are left.".to_owned(),
        _ => format!(". Conflicts still to be resolved: {}.", list_paths(&left)),
    });
    s.push_str(&match op {
        Op::Bisect => " `git bisect reset` ends it.".to_owned(),
        Op::Merge if !has("MERGE_HEAD").exists() => {
            " Resolve them and `git add` the files.".to_owned()
        }
        Op::Merge => " Finish this one instead of starting again: resolve what is left, `git add` \
                      it and `git commit`, which keeps both sides as parents. `git merge --abort` \
                      gives it up."
            .to_owned(),
        op => format!(
            " Finish this one instead of starting again: resolve what is left, `git add` it and \
             `git {op} --continue`. `git {op} --abort` gives it up."
        ),
    });
    Some(s)
}

/// What an agent's process knows of what is going on in its folder.
#[derive(Default)]
pub(super) struct Told(Option<String>);

impl Told {
    /// Add it to a prompt, unless the agent has left the folder like this itself.
    pub async fn tell(&self, prompt: &mut String, dir: &Path) {
        match describe(dir).await {
            Some(s) if self.0.as_ref() != Some(&s) => {
                prompt.push_str(&format!("\n\n---\nFrom Turnout, not from the user: {s}"));
            }
            _ => {}
        }
    }

    /// The agent's turn is over.
    pub async fn leaves(&mut self, dir: &Path) {
        self.0 = describe(dir).await;
    }
}

/// Begin a merge the way the agent would, so that all it has to do is finish it. Does nothing if
/// that is already done or going on.
pub(super) async fn start_merge(dir: &Path, branch: &str, m: &StartMerge) -> anyhow::Result<()> {
    if git::unfinished(dir).await.is_some() {
        return Ok(());
    }
    let on = git::current_branch(dir).await;
    anyhow::ensure!(
        on.as_deref() == Some(branch),
        "the folder is not on {branch}"
    );
    git(dir, &["fetch", "--quiet", TURNOUT_REMOTE, &m.git_ref]).await?;
    if git_ok(dir, &["merge-base", "--is-ancestor", &m.commit, "HEAD"]).await {
        return Ok(());
    }
    // Git puts the name it is given into the conflict markers.
    let name = format!("theirs/{}", m.name);
    let theirs = format!("refs/{name}");
    git(dir, &["update-ref", &theirs, &m.commit]).await?;
    let mut args = vec!["-c", "commit.gpgsign=false"];
    args.extend(git::identity(dir).await);
    args.extend(["merge", "--quiet", "--no-verify", "-m", &m.message, &name]);
    let merged = git(dir, &args).await;
    git(dir, &["update-ref", "-d", &theirs]).await?;
    match merged {
        Err(e) if git::unfinished(dir).await.is_none() => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        hub_client::HubLink,
        local_cache::LocalCache,
        runner::{
            cas_sync::{CasSync, push_unfinished},
            switch::{cant_leave, leave_clean},
            workspace::tests::init_repo,
        },
    };
    use std::time::Duration;
    use turnout_cas::{BlobStore, snapshot::snapshot_worktree};
    use turnout_protocol::{cas::CasManifest, ids::ProjectId};

    async fn sh(dir: &Path, args: &[&str]) -> String {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend(args);
        git(dir, &all).await.unwrap()
    }

    struct Node {
        dir: std::path::PathBuf,
        cas: CasSync,
        p: ProjectId,
    }

    /// A clone, as on a node of its own. The blobs are shared, because there is no Hub to ask.
    async fn node(tmp: &Path, name: &str, p: ProjectId) -> Node {
        let dir = tmp.join(name);
        let (hub, to) = (tmp.join("hub"), dir.to_str().unwrap().to_owned());
        let from = hub.to_str().unwrap();
        sh(
            tmp,
            &["clone", "-q", "-o", TURNOUT_REMOTE, "-b", "feat", from, &to],
        )
        .await;
        let cache = LocalCache::in_memory().await.unwrap();
        let store = BlobStore::open(tmp.join("blobs")).await.unwrap();
        let link = HubLink::new(cache.clone());
        let cas = CasSync::new(store, link, cache, Duration::from_millis(50));
        Node { dir, cas, p }
    }

    impl Node {
        async fn snapshot(&self, seq: i64) -> CasManifest {
            let cfg = Default::default();
            let s = snapshot_worktree(&self.dir, self.cas.store(), "feat", seq, &cfg).await;
            let m = s.unwrap().manifest;
            push_unfinished(&self.dir, &m).await.unwrap();
            self.cas
                .push_branch(self.p, "feat", &self.dir)
                .await
                .unwrap();
            m
        }
        /// What `FlushAndRelease` does.
        async fn release(&self, seq: i64) -> CasManifest {
            assert_eq!(cant_leave(&self.dir, "feat").await, None);
            let m = self.snapshot(seq).await;
            leave_clean(&self.dir, "feat").await.unwrap();
            self.cas.revoke(self.p, "feat").await.unwrap();
            assert_eq!(sh(&self.dir, &["status", "--porcelain"]).await, "");
            assert_eq!(describe(&self.dir).await, None);
            m
        }
        async fn take(&self, epoch: i64, m: &CasManifest) {
            let there = self.cas.restore(self.p, epoch, &self.dir, m, false);
            there.await.unwrap();
            let held = self.cas.hold_lease(self.p, "feat", epoch, m.seq);
            held.await.unwrap();
        }
        fn write(&self, f: &str, s: &str) {
            std::fs::write(self.dir.join(f), s).unwrap();
        }
        fn read(&self, f: &str) -> String {
            std::fs::read_to_string(self.dir.join(f)).unwrap()
        }
    }

    /// `main` and `feat` conflict in `one` and `two`.
    async fn world() -> (tempfile::TempDir, StartMerge, Node, Node) {
        let tmp = tempfile::tempdir().unwrap();
        let (hub, repo) = (tmp.path().join("hub"), tmp.path().join("repo"));
        init_repo(&repo).await;
        sh(&repo, &["init", "-q", "--bare", hub.to_str().unwrap()]).await;
        let commit = async |s: &str| {
            for f in ["one", "two", s] {
                std::fs::write(repo.join(f), format!("{s}\n")).unwrap();
            }
            sh(&repo, &["add", "."]).await;
            sh(&repo, &["commit", "-qm", s]).await;
        };
        commit("base").await;
        sh(&repo, &["checkout", "-qb", "feat"]).await;
        commit("ours").await;
        sh(&repo, &["checkout", "-q", "main"]).await;
        commit("theirs").await;
        sh(
            &repo,
            &["push", "-q", hub.to_str().unwrap(), "main", "feat"],
        )
        .await;
        let m = StartMerge {
            commit: sh(&repo, &["rev-parse", "main"]).await,
            git_ref: "refs/heads/main".into(),
            name: "main".into(),
            message: "Merge main into feat".into(),
        };
        let p = ProjectId::new();
        let (a, b) = (
            node(tmp.path(), "a", p).await,
            node(tmp.path(), "b", p).await,
        );
        (tmp, m, a, b)
    }

    #[tokio::test]
    async fn a_merge_is_started_here_and_finished_on_another_node() {
        let (tmp, m, a, b) = world().await;
        start_merge(&a.dir, "feat", &m).await.unwrap();
        assert!(a.read("one").contains(">>>>>>> theirs/main"));
        let refs = ["for-each-ref", "refs/theirs"];
        assert_eq!(sh(&a.dir, &refs).await, "");
        let mut told = "Reconcile this".to_owned();
        Told::default().tell(&mut told, &a.dir).await;
        assert!(told.starts_with("Reconcile this\n"), "{told}");
        assert!(
            told.contains("a merge in") && told.contains("\"Merge main into feat\""),
            "{told}"
        );
        assert!(told.contains("resolved: one, two."), "{told}");

        // Its agent crashes half-way. The next one goes on instead of starting again.
        a.write("one", "both\n");
        sh(&a.dir, &["add", "one"]).await;
        start_merge(&a.dir, "feat", &m).await.unwrap();
        assert_eq!(a.read("one"), "both\n");

        // Now it goes to another node.
        let half = a.release(1).await;
        b.take(2, &half).await;
        let told = describe(&b.dir).await.unwrap();
        assert!(told.contains("resolved: two."), "{told}");
        let e = git::commit_all(&b.dir, "feat", "x").await.unwrap_err();
        assert!(e.to_string().contains("conflicts in two"), "{e}");

        // The Hub sends the snapshot again as long as there is no newer one.
        b.write("two", "both\n");
        b.take(2, &half).await;
        assert_eq!(b.read("two"), "both\n");
        sh(&b.dir, &["add", "two"]).await;
        assert!(
            describe(&b.dir)
                .await
                .unwrap()
                .contains("No conflicts are left")
        );

        // And back, where the branch was before. Nobody has committed it: the Hub has it done.
        a.take(3, &b.release(2).await).await;
        assert_eq!(a.read("two"), "both\n");
        git::commit_all(&a.dir, "feat", "Merge main into feat")
            .await
            .unwrap();
        assert!(a.snapshot(3).await.is_empty());
        let hub = tmp.path().join("hub");
        assert_eq!(
            sh(&hub, &["log", "-1", "--format=%s|%p", "feat"]).await,
            format!(
                "Merge main into feat|{}",
                sh(&hub, &["log", "--format=%h", "-1", "feat^1"]).await
                    + " "
                    + &sh(&hub, &["log", "--format=%h", "-1", "main"]).await
            )
        );
        // `main` gets it without the conflicts coming back.
        sh(&hub, &["merge-base", "--is-ancestor", "main", "feat"]).await;
        // Asked again: there is nothing to start.
        start_merge(&a.dir, "feat", &m).await.unwrap();
        assert_eq!(describe(&a.dir).await, None);
    }

    /// The branch was taken away from a node that was offline. When it comes back, what is left
    /// there must not get mixed up with the newer state.
    #[tokio::test]
    async fn leftovers_make_room_for_newer_work() {
        let (_tmp, m, a, b) = world().await;
        start_merge(&a.dir, "feat", &m).await.unwrap();
        b.take(2, &a.snapshot(1).await).await;
        a.write("one", "never synced\n");
        a.write("stray", "never synced\n");
        b.write("one", "newer\n");
        sh(&b.dir, &["add", "one"]).await;
        a.take(3, &b.release(2).await).await;
        assert_eq!(a.read("one"), "newer\n");
        assert!(!a.dir.join("stray").exists());
        let show = ["show", "refs/turnout/carried/feat:stray"];
        assert_eq!(sh(&a.dir, &show).await, "never synced");
        assert!(describe(&a.dir).await.unwrap().contains("resolved: two."));

        // After giving up, a chat that is there to merge starts from scratch.
        sh(&a.dir, &["merge", "--abort"]).await;
        start_merge(&a.dir, "feat", &m).await.unwrap();
        assert!(
            describe(&a.dir)
                .await
                .unwrap()
                .contains("resolved: one, two.")
        );
    }

    #[tokio::test]
    async fn a_rebase_keeps_its_folder() {
        let (_tmp, m, a, b) = world().await;
        sh(&a.dir, &["fetch", "-q", TURNOUT_REMOTE]).await;
        assert!(git(&a.dir, &["rebase", "turnout/main"]).await.is_err());
        let status = sh(&a.dir, &["status"]).await;
        let why = cant_leave(&a.dir, "feat").await.unwrap();
        assert!(why.contains("a rebase is not finished on feat"), "{why}");
        assert!(start_merge(&a.dir, "feat", &m).await.is_ok());

        // Not even for newer work.
        b.write("one", "newer\n");
        let newer = b.release(5).await;
        let e = a
            .cas
            .restore(a.p, 3, &a.dir, &newer, false)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("where it was started"), "{e}");
        assert_eq!(sh(&a.dir, &["status"]).await, status);
        let told = describe(&a.dir).await.unwrap();
        assert!(told.contains("`git rebase --continue`"), "{told}");
    }
}
