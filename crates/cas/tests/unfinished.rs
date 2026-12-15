//! Git stops half-way on one computer, and goes on on another: every kind of conflict, each way
//! to end it. The other clone starts without the commits that are being merged.

use std::path::{Path, PathBuf};
use std::process::Command;
use turnout_cas::{
    BlobStore, hydrate,
    snapshot::snapshot_worktree,
    unfinished::{self, Op},
};
use turnout_protocol::{
    api::UnfinishedKind,
    cas::{CasManifest, UNFINISHED_REFS},
};

fn run(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs([
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@example.com"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@example.com"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_EDITOR", "true"),
        ])
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).trim_end().to_owned(),
    )
}
fn git(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = run(dir, args);
    assert!(ok, "git {args:?}: {out}");
    out
}
/// It stops.
fn stops(dir: &Path, args: &[&str]) {
    let (ok, out) = run(dir, args);
    assert!(!ok, "git {args:?}: {out}");
}
fn write(dir: &Path, files: &[(&str, &str)]) {
    for (f, s) in files {
        std::fs::write(dir.join(f), s).unwrap();
    }
}
fn commit(dir: &Path, message: &str) -> String {
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "--quiet", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

const LONG: &str = "x\n1\n2\n3\n4\n5\n6\n";

struct World {
    tmp: tempfile::TempDir,
    store: BlobStore,
}

impl World {
    /// `feat` is checked out in a linked worktree of a repository; the Hub knows `feat` and not
    /// what `main` has got since.
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let w = World { tmp, store };
        let (hub, repo, a) = (w.at("hub"), w.at("repo"), w.at("a"));
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        write(
            &repo,
            &[
                ("content", "a\nb\nc\n"),
                ("we delete", LONG),
                ("they-delete", LONG),
                ("renamed", "r\n1\n2\n3\n4\n5\n6\n7\n"),
                ("bin", "\0base"),
                ("clean", "same\n"),
            ],
        );
        commit(&repo, "base");
        git(
            &repo,
            &["worktree", "add", "-q", "-b", "feat", a.to_str().unwrap()],
        );
        write(
            &a,
            &[
                ("content", "a\nours\nc\n"),
                ("both-add", "ours\n"),
                ("bin", "\0ours"),
                ("they-delete", &format!("{LONG}more\n")),
            ],
        );
        git(&a, &["rm", "-q", "we delete"]);
        git(&a, &["mv", "renamed", "our-name"]);
        commit(&a, "ours");
        git(&repo, &["init", "-q", "--bare", hub.to_str().unwrap()]);
        git(&a, &["remote", "add", "turnout", hub.to_str().unwrap()]);
        git(&a, &["push", "-q", "turnout", "feat"]);

        write(
            &repo,
            &[
                ("content", "a\ntheirs\nc\n"),
                ("both-add", "theirs\n"),
                ("bin", "\0theirs"),
                ("we delete", &format!("{LONG}more\n")),
                ("clean", "changed\n"),
                ("new", "new\n"),
                ("run.sh", "#!/bin/sh\n"),
            ],
        );
        use std::os::unix::fs::PermissionsExt;
        let exec = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(repo.join("run.sh"), exec).unwrap();
        std::os::unix::fs::symlink("new", repo.join("link")).unwrap();
        git(&repo, &["rm", "-q", "they-delete"]);
        git(&repo, &["mv", "renamed", "their-name"]);
        commit(&repo, "theirs");
        w
    }

    fn at(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn snapshot(&self, dir: &Path) -> CasManifest {
        snapshot_worktree(dir, &self.store, "feat", 1, &Default::default())
            .await
            .unwrap()
            .manifest
    }

    /// Continue what is in `from` in a fresh clone.
    async fn travel(&self, from: &str, to: &str) -> PathBuf {
        let (a, b, hub) = (self.at(from), self.at(to), self.at("hub"));
        let m = self.snapshot(&a).await;
        let kept = m.unfinished.clone().unwrap().kept.unwrap().commit;
        let name = format!("{UNFINISHED_REFS}{kept}");
        git(&a, &["push", "-q", "turnout", &format!("{kept}:{name}")]);
        let (hub, to) = (hub.to_str().unwrap(), b.to_str().unwrap());
        git(
            self.tmp.path(),
            &["clone", "-q", "-o", "turnout", "-b", "feat", hub, to],
        );
        git(&b, &["checkout", "-q", "-B", "feat", &m.base_commit]);
        git(&b, &["fetch", "-q", "turnout", &name]);
        hydrate::apply_manifest(&b, &self.store, &m).await.unwrap();

        for (a, b) in state(&a).iter().zip(state(&b)) {
            assert_eq!(*a, b);
        }
        // Nothing got lost on the way that a next snapshot would miss.
        assert_eq!(self.snapshot(&b).await, m);
        b
    }
}

/// All that Git knows: versions, modes, what is staged, what was resolved, the messages.
fn state(dir: &Path) -> Vec<String> {
    let mut s = vec![
        git(dir, &["status", "--porcelain=v2", "-uall"]),
        // Without the hint about the remote, which only one of them follows.
        git(dir, &["-c", "advice.statusHints=false", "status"])
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with("Your branch"))
            .collect::<Vec<_>>()
            .join("\n"),
        git(dir, &["ls-files", "--stage"]),
        git(dir, &["ls-files", "--resolve-undo"]),
        git(dir, &["diff"]),
        git(dir, &["diff", "--cached"]),
    ];
    for f in ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "CHERRY_PICK_HEAD"] {
        let f = unfinished::git_dir(dir).join(f);
        s.push(std::fs::read_to_string(f).unwrap_or_default());
    }
    s
}

fn parents(dir: &Path) -> Vec<String> {
    git(dir, &["log", "-1", "--format=%P"])
        .split(' ')
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_merge_with_every_kind_of_conflict_goes_on_elsewhere() {
    let w = World::new().await;
    let a = w.at("a");
    let (ours, theirs) = (
        git(&a, &["rev-parse", "feat"]),
        git(&a, &["rev-parse", "main"]),
    );
    stops(&a, &["merge", "main"]);
    let m = w.snapshot(&a).await;
    let u = m.unfinished.clone().unwrap();
    assert_eq!(u.kind, UnfinishedKind::Merge);
    assert_eq!(u.theirs, std::slice::from_ref(&theirs));
    let all = [
        "bin",
        "both-add",
        "content",
        "our-name",
        "renamed",
        "their-name",
        "they-delete",
        "we delete",
    ];
    assert_eq!(unfinished::unresolved(&a).await.unwrap(), all);
    // The version that is on disk is uncommitted work, whoever deleted the other one.
    assert!(m.files.contains_key("we delete") && m.files.contains_key("they-delete"));
    assert_eq!(m.deleted, ["renamed"]);

    let b = w.travel("a", "b").await;
    assert_eq!(unfinished::current(&b).await.unwrap(), Some(Op::Merge));
    // Same state, same commit: an unchanged worktree stays unchanged.
    assert_eq!(w.snapshot(&a).await, m);

    // Half of it is resolved there, one file only supposedly, and on it goes to a third place.
    write(
        &b,
        &[
            ("content", "a\nboth\nc\n"),
            ("extra", "not from the merge\n"),
        ],
    );
    git(&b, &["add", "content", "both-add", "we delete"]);
    git(&b, &["rm", "-q", "--cached", "renamed"]);
    let c = w.travel("b", "c").await;
    assert_eq!(
        unfinished::unresolved(&c).await.unwrap(),
        ["bin", "both-add", "our-name", "their-name", "they-delete"]
    );
    // Git can still bring the conflict back.
    git(&c, &["checkout", "-q", "--merge", "both-add"]);

    write(&c, &[("both-add", "both\n"), ("bin", "\0both")]);
    commit(&c, "merged");
    assert_eq!(parents(&c), [ours, theirs.clone()]);
    assert_eq!(unfinished::current(&c).await.unwrap(), None);
    assert!(w.snapshot(&c).await.is_empty());
    let modes = git(&c, &["ls-files", "--stage", "run.sh", "link"]);
    assert!(
        modes.contains("120000") && modes.contains("100755"),
        "{modes}"
    );
    // So the same merge is clean from now on.
    git(&c, &["merge", "-q", &theirs]);

    // Or somebody gives up.
    git(&b, &["merge", "--abort"]);
    assert_eq!(git(&b, &["status", "--porcelain"]), "?? extra");
    assert_eq!(unfinished::read(&b).await.unwrap(), None);
}

#[tokio::test]
async fn cherry_picks_and_reverts_go_on_elsewhere() {
    let w = World::new().await;
    let (a, repo) = (w.at("a"), w.at("repo"));
    write(&repo, &[("later", "later\n")]);
    let last = commit(&repo, "later");
    write(&repo, &[("later", "even later\n")]);
    commit(&repo, "even later");
    let start = git(&a, &["rev-parse", "HEAD"]);
    stops(&a, &["cherry-pick", "-x", "feat..main"]);
    let b = w.travel("a", "b").await;
    let c = w.travel("a", "c").await;
    let u = unfinished::read(&b).await.unwrap().unwrap();
    assert_eq!(u.kind, UnfinishedKind::CherryPick);
    assert_eq!(u.theirs, [git(&repo, &["rev-parse", "main~2"])]);

    // The ones that are still to come, come.
    for dir in [&a, &b] {
        git(dir, &["add", "--all"]);
        git(dir, &["cherry-pick", "--continue"]);
        assert_eq!(unfinished::current(dir).await.unwrap(), None);
        assert_eq!(
            git(dir, &["log", "--format=%s", "-3"]),
            "even later\nlater\ntheirs"
        );
        let body = git(dir, &["log", "-1", "--skip=1", "--format=%b"]);
        assert!(
            body.contains(&format!("cherry picked from commit {last}")),
            "{body}"
        );
    }
    let tree = ["rev-parse", "HEAD^{tree}"];
    assert_eq!(git(&a, &tree), git(&b, &tree));
    git(&c, &["cherry-pick", "--abort"]);
    assert_eq!(git(&c, &["rev-parse", "HEAD"]), start);
    assert_eq!(git(&c, &["status", "--porcelain"]), "");

    // Between two of them, the last one committed by hand.
    git(&a, &["reset", "-q", "--hard", &start]);
    stops(&a, &["cherry-pick", "feat..main"]);
    commit(&a, "by hand");
    git(&a, &["push", "-q", "turnout", "feat"]);
    assert_eq!(unfinished::current(&a).await.unwrap(), Some(Op::CherryPick));
    let d = w.travel("a", "d").await;
    git(&d, &["cherry-pick", "--continue"]);
    assert_eq!(git(&d, &["log", "-1", "--format=%s"]), "even later");

    git(&a, &["cherry-pick", "--quit"]);
    write(&a, &[("content", "a\nchanged again\nc\n")]);
    commit(&a, "again");
    git(&a, &["push", "-q", "turnout", "feat"]);
    stops(&a, &["revert", "--no-edit", "HEAD~1"]);
    let e = w.travel("a", "e").await;
    let u = unfinished::read(&e).await.unwrap().unwrap();
    assert_eq!(u.kind, UnfinishedKind::Revert);
    // Not the ones of the operation before it.
    let paths: Vec<_> = u.conflicts.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["content"]);
    git(&e, &["add", "--all"]);
    git(&e, &["revert", "--continue"]);
    assert_eq!(git(&e, &["log", "-1", "--format=%s"]), "Revert \"by hand\"");
}

#[tokio::test]
async fn conflicts_without_a_second_parent_travel_too() {
    let w = World::new().await;
    let a = w.at("a");
    stops(&a, &["merge", "--squash", "main"]);
    let b = w.travel("a", "b").await;
    let u = unfinished::read(&b).await.unwrap().unwrap();
    assert_eq!((u.kind, u.theirs), (UnfinishedKind::Merge, vec![]));

    git(&a, &["reset", "-q", "--hard"]);
    git(&a, &["clean", "-fdq"]);
    write(&a, &[("content", "a\nstashed\nc\n")]);
    git(&a, &["stash", "-q"]);
    write(&a, &[("content", "a\nmeanwhile\nc\n")]);
    commit(&a, "meanwhile");
    git(&a, &["push", "-q", "turnout", "feat"]);
    stops(&a, &["stash", "pop"]);
    let c = w.travel("a", "c").await;
    assert_eq!(unfinished::unresolved(&c).await.unwrap(), ["content"]);
    git(&c, &["add", "content"]);
    // Nothing is left that Git would call unfinished, but it is not resolved either.
    assert_eq!(unfinished::read(&c).await.unwrap(), None);
    assert_eq!(unfinished::unresolved(&c).await.unwrap(), ["content"]);
}

#[tokio::test]
async fn a_rebase_is_seen_but_stays_where_it_is() {
    let w = World::new().await;
    let a = w.at("a");
    stops(&a, &["rebase", "main"]);
    let m = w.snapshot(&a).await;
    let u = m.unfinished.clone().unwrap();
    assert_eq!(u.kind, UnfinishedKind::Rebase);
    assert_eq!(u.theirs, [git(&a, &["rev-parse", "main"])]);
    assert!(u.kept.is_none() && !u.conflicts.is_empty());
    assert!(hydrate::apply_manifest(&a, &w.store, &m).await.is_err());
    git(&a, &["rebase", "--abort"]);

    let patch = git(&a, &["format-patch", "-1", "main", "-o", "../p"]);
    stops(&a, &["am", "-3", &patch]);
    assert_eq!(unfinished::current(&a).await.unwrap(), Some(Op::Am));
    git(&a, &["am", "--abort"]);
    git(&a, &["bisect", "start", "HEAD", "HEAD~1"]);
    assert_eq!(unfinished::current(&a).await.unwrap(), Some(Op::Bisect));
    assert_eq!(w.snapshot(&a).await.unfinished, None);
}

#[tokio::test]
async fn a_folder_is_emptied_and_filled_again() {
    let w = World::new().await;
    let a = w.at("a");
    stops(&a, &["merge", "main"]);
    git(&a, &["add", "content"]);
    write(&a, &[("untracked", "u\n")]);
    let before = state(&a);
    let u = unfinished::read(&a).await.unwrap().unwrap();
    let parked = unfinished::park(&a, &u).await.unwrap();
    assert_eq!(state(&a), before);
    unfinished::leave(&a).await.unwrap();
    assert_eq!(git(&a, &["status", "--porcelain"]), "");
    assert_eq!(unfinished::current(&a).await.unwrap(), None);

    let b = w.at("b");
    git(
        &a,
        &["worktree", "add", "-q", "-b", "new", b.to_str().unwrap()],
    );
    unfinished::unpark(&b, &parked, &u).await.unwrap();
    let on_new = |s: Vec<String>| -> Vec<String> {
        s.iter()
            .map(|s| s.replace("On branch new", "On branch feat"))
            .collect()
    };
    for (a, b) in on_new(state(&b)).iter().zip(&before) {
        assert_eq!(a, b);
    }
    unfinished::leave(&b).await.unwrap();
    git(&b, &["commit", "-q", "--allow-empty", "-m", "x"]);
    assert!(unfinished::unpark(&b, &parked, &u).await.is_err());
}

/// What a sandbox sends is not written into a Git directory unseen.
#[tokio::test]
async fn made_up_state_is_refused() {
    let w = World::new().await;
    let a = w.at("a");
    stops(&a, &["cherry-pick", "feat..main"]);
    let good = unfinished::read(&a).await.unwrap().unwrap();
    for (name, text) in [
        ("hooks/pre-commit", "#!/bin/sh\n"),
        ("config", "[core]\n"),
        ("../x", ""),
        ("MERGE_HEAD", "--exec=x\n"),
        ("MERGE_MODE", "what"),
        ("sequencer/todo", "exec rm -rf /\n"),
        ("sequencer/opts", "[options]\n\tstrategy = evil\n"),
        ("sequencer/opts", "[options]\n\tgpg-sign = k\n"),
    ] {
        let mut u = good.clone();
        let k = u.kept.as_mut().unwrap();
        k.files.insert(name.into(), text.into());
        assert!(unfinished::restore(&a, &u).await.is_err(), "{name}");
    }
    let mut u = good.clone();
    u.conflicts[0].path = ".git/config".into();
    assert!(unfinished::restore(&a, &u).await.is_err());
    u = good.clone();
    u.kept.as_mut().unwrap().commit = "HEAD".into();
    assert!(unfinished::restore(&a, &u).await.is_err());
    unfinished::restore(&a, &good).await.unwrap();
    assert_eq!(unfinished::read(&a).await.unwrap().unwrap(), good);
}
