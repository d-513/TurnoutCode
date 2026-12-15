//! A merge, cherry-pick or revert that stopped half-way, as something that can be taken along.
//!
//! The files in the worktree are the smaller part of it. The rest is in the Git directory: which
//! commit is being merged, the message, and the index with up to three versions of every path in
//! conflict. Without those another node sees ordinary modified files, and committing them makes
//! an ordinary commit: the conflicts are back at the next merge.
//!
//! [`keep`] reads all that and puts the objects it refers to into one commit ([`Kept::commit`]),
//! so that a single push takes everything along, commits and blobs that exist nowhere else
//! included. The same state always makes the same commit. [`restore`] is the way back.
//!
//! A rebase, `am` or bisect stays where it is ([`Op::can_travel`]): it works on a detached `HEAD`
//! with the branch still at its old commit, and its to-do list may contain commands to run.
//!
//! Manifests can come from a sandbox whose agent is root, so [`restore`] only writes files it
//! knows, with contents it understands.

use crate::{
    CasError, Result,
    hydrate::validate_rel_path,
    walker::{DirtyTree, dirty_tree, git, git_with},
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use turnout_protocol::{
    api::UnfinishedKind,
    cas::{Conflict, Kept, Unfinished, Version},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Merge,
    Rebase,
    Am,
    CherryPick,
    Revert,
    Bisect,
}

impl Op {
    pub fn can_travel(self) -> bool {
        matches!(self, Op::Merge | Op::CherryPick | Op::Revert)
    }

    /// The Git command that does it: `git <this> --continue`, `--abort`.
    pub fn command(self) -> &'static str {
        match self {
            Op::Merge => "merge",
            Op::Rebase => "rebase",
            Op::Am => "am",
            Op::CherryPick => "cherry-pick",
            Op::Revert => "revert",
            Op::Bisect => "bisect",
        }
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.command())
    }
}

/// What the state consists of, apart from the index. Nothing else is read or written.
const FILES: &[&str] = &[
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "MERGE_AUTOSTASH",
    "AUTO_MERGE",
    "SQUASH_MSG",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    SEQ_HEAD,
    SEQ_TODO,
    SEQ_OPTS,
    "sequencer/abort-safety",
];
const SEQ_HEAD: &str = "sequencer/head";
const SEQ_TODO: &str = "sequencer/todo";
const SEQ_OPTS: &str = "sequencer/opts";

/// Options of a cherry-pick or revert that mean the same on another node. Not `gpg-sign`: the key
/// is the user's.
const OPTS: &[&str] = &[
    "no-commit",
    "edit",
    "allow-empty",
    "allow-empty-message",
    "drop-redundant-commits",
    "keep-redundant-commits",
    "signoff",
    "record-origin",
    "allow-ff",
    "mainline",
    "strategy-option",
    "allow-rerere-auto",
    "default-msg-cleanup",
];

/// Larger files are not searched for conflict markers.
const MAX_MARKED: u64 = 8 * 1024 * 1024;

/// `.git` of a clone, or what the `.git` file of a linked worktree points at.
pub fn git_dir(worktree: &Path) -> PathBuf {
    let dot = worktree.join(".git");
    match std::fs::read_to_string(&dot) {
        Ok(s) => worktree.join(s.trim().trim_start_matches("gitdir:").trim()),
        Err(_) => dot,
    }
}

fn started(dir: &Path) -> Option<Op> {
    let has = |f: &str| dir.join(f).exists();
    // A rebase does its work with the others.
    if has("rebase-merge") {
        Some(Op::Rebase)
    } else if has("rebase-apply") {
        Some(match has("rebase-apply/applying") {
            true => Op::Am,
            false => Op::Rebase,
        })
    } else if has("MERGE_HEAD") {
        Some(Op::Merge)
    } else if has("CHERRY_PICK_HEAD") {
        Some(Op::CherryPick)
    } else if has("REVERT_HEAD") {
        Some(Op::Revert)
    } else if let Ok(todo) = std::fs::read_to_string(dir.join(SEQ_TODO)) {
        // One of several was committed by hand; the others are still to come.
        Some(match todo.starts_with("revert") {
            true => Op::Revert,
            false => Op::CherryPick,
        })
    } else if has("BISECT_LOG") {
        Some(Op::Bisect)
    } else {
        None
    }
}

/// What Git is in the middle of in `worktree`. Conflicts without an operation that would record
/// the other side (`merge --squash`, `stash pop`) are a merge too.
pub async fn current(worktree: &Path) -> Result<Option<Op>> {
    if let Some(op) = started(&git_dir(worktree)) {
        return Ok(Some(op));
    }
    let unmerged = git(worktree, &["ls-files", "--unmerged", "-z"]).await?;
    Ok((!unmerged.is_empty()).then_some(Op::Merge))
}

/// Everything about the operation that is unfinished in `worktree`. `None` for a bisect as well:
/// it only looks.
pub async fn read(worktree: &Path) -> Result<Option<Unfinished>> {
    let dirty = dirty_tree(worktree).await?;
    keep(worktree, &dirty).await
}

pub(crate) async fn keep(worktree: &Path, dirty: &DirtyTree) -> Result<Option<Unfinished>> {
    let dir = git_dir(worktree);
    let op = match started(&dir) {
        Some(op) => op,
        None if !dirty.unmerged.is_empty() => Op::Merge,
        None => return Ok(None),
    };
    let one_line = |f: &str| read_lines(&dir.join(f));
    let (kind, theirs) = match op {
        Op::Merge => (UnfinishedKind::Merge, one_line("MERGE_HEAD")),
        Op::CherryPick => (UnfinishedKind::CherryPick, one_line("CHERRY_PICK_HEAD")),
        Op::Revert => (UnfinishedKind::Revert, one_line("REVERT_HEAD")),
        Op::Rebase => {
            let mut onto = one_line("rebase-merge/onto");
            onto.extend(one_line("rebase-apply/onto"));
            (UnfinishedKind::Rebase, onto)
        }
        Op::Am => (UnfinishedKind::Rebase, vec![]),
        Op::Bisect => return Ok(None),
    };
    let mut u = Unfinished {
        kind,
        theirs,
        conflicts: conflicts(worktree).await?,
        kept: None,
    };
    if op.can_travel() {
        u.kept = match pack(worktree, &dir, dirty, &u).await {
            Ok(k) => Some(k),
            Err(e) => {
                tracing::warn!(worktree = %worktree.display(), error = %e, "can't take the unfinished {op} along");
                None
            }
        };
    }
    Ok(Some(u))
}

fn read_lines(f: &Path) -> Vec<String> {
    let s = std::fs::read_to_string(f).unwrap_or_default();
    s.lines().map(str::to_owned).collect()
}

/// Paths in conflict, and those that were and have been `git add`ed since.
async fn conflicts(worktree: &Path) -> Result<Vec<Conflict>> {
    let mut all = BTreeMap::new();
    for (args, added) in [("--resolve-undo", true), ("--unmerged", false)] {
        let out = git(worktree, &["ls-files", args, "-z"]).await?;
        let mut found: BTreeMap<String, Conflict> = BTreeMap::new();
        for (version, stage, path) in entries(&out) {
            let c = found.entry(path.clone()).or_insert_with(|| Conflict {
                path,
                base: None,
                ours: None,
                theirs: None,
                added,
            });
            match stage {
                1 => c.base = Some(version),
                2 => c.ours = Some(version),
                _ => c.theirs = Some(version),
            }
        }
        all.extend(found);
    }
    Ok(all.into_values().collect())
}

/// `<mode> <oid> <stage>\t<path>\0…`
fn entries(out: &[u8]) -> impl Iterator<Item = (Version, u8, String)> {
    out.split(|b| *b == 0).filter_map(|rec| {
        let tab = rec.iter().position(|b| *b == b'\t')?;
        let mut meta = std::str::from_utf8(&rec[..tab]).ok()?.split(' ');
        let (mode, oid) = (meta.next()?.to_owned(), meta.next()?.to_owned());
        let stage = meta.next()?.parse().ok()?;
        let path = String::from_utf8_lossy(&rec[tab + 1..]).into_owned();
        Some((Version { mode, oid }, stage, path))
    })
}

fn line(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

/// An index of our own for as long as this lives; Git's stays as it is.
struct ScratchIndex(PathBuf);
impl ScratchIndex {
    async fn copy(dir: &Path) -> Result<Self> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let to = dir.join(format!("turnout-index-{}-{n}", std::process::id()));
        tokio::fs::copy(dir.join("index"), &to).await?;
        Ok(Self(to))
    }
    fn env(&self) -> [(&str, &str); 1] {
        [("GIT_INDEX_FILE", self.0.to_str().unwrap_or_default())]
    }
}
impl Drop for ScratchIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Always the same commit for the same contents.
async fn commit_tree(
    worktree: &Path,
    tree: &str,
    parents: &[String],
    message: &str,
) -> Result<String> {
    let mut args = vec!["commit-tree", "--no-gpg-sign", "-m", message];
    for p in parents {
        args.extend(["-p", p]);
    }
    args.push(tree);
    let env = [
        ("GIT_AUTHOR_NAME", "Turnout"),
        ("GIT_AUTHOR_EMAIL", "turnout@localhost"),
        ("GIT_AUTHOR_DATE", "@1000000000 +0000"),
        ("GIT_COMMITTER_NAME", "Turnout"),
        ("GIT_COMMITTER_EMAIL", "turnout@localhost"),
        ("GIT_COMMITTER_DATE", "@1000000000 +0000"),
    ];
    Ok(line(&git_with(worktree, &args, &env, None).await?))
}

/// Put everything the operation needs into one commit.
async fn pack(worktree: &Path, dir: &Path, dirty: &DirtyTree, u: &Unfinished) -> Result<Kept> {
    let mut files = BTreeMap::new();
    for f in FILES {
        if let Ok(s) = tokio::fs::read(dir.join(f)).await {
            files.insert((*f).to_owned(), String::from_utf8_lossy(&s).into_owned());
        }
    }
    let mut commits: BTreeSet<String> = u.theirs.iter().cloned().collect();
    for f in ["MERGE_AUTOSTASH", SEQ_HEAD] {
        commits.extend(files.get(f).map(|s| s.trim().to_owned()));
    }
    if let Some(todo) = files.get_mut(SEQ_TODO) {
        // Git abbreviates them, and what is unambiguous here may not be elsewhere.
        let mut full = String::new();
        for l in todo.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = l.splitn(3, ' ');
            let (verb, oid) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let oid = format!("{oid}^{{commit}}");
            let oid = line(&git(worktree, &["rev-parse", "--verify", &oid]).await?);
            full.push_str(&format!("{verb} {oid} {}\n", parts.next().unwrap_or("")));
            commits.insert(oid);
        }
        *todo = full;
    }
    if let Some(opts) = files.get_mut(SEQ_OPTS) {
        *opts = known_opts(opts);
    }

    // The index as a tree; paths in conflict have no place in one.
    let scratch = ScratchIndex::copy(dir).await?;
    if !dirty.unmerged.is_empty() {
        let mut drop = Vec::new();
        for c in u.conflicts.iter().filter(|c| !c.added) {
            remove(&mut drop, c);
        }
        let args = ["update-index", "-z", "--index-info"];
        git_with(worktree, &args, &scratch.env(), Some(drop)).await?;
    }
    let index = line(&git_with(worktree, &["write-tree"], &scratch.env(), None).await?);

    let blobs: BTreeSet<&str> = u.conflicts.iter().flat_map(versions).map(oid).collect();
    let mut stages = String::new();
    for b in blobs {
        stages.push_str(&format!("100644 blob {b}\t{b}\n"));
    }
    let mktree = async |list: String| -> Result<String> {
        let out = git_with(worktree, &["mktree"], &[], Some(list.into_bytes())).await?;
        Ok(line(&out))
    };
    let stages = mktree(stages).await?;
    let mut top = format!("040000 tree {index}\tindex\n040000 tree {stages}\tstages\n");
    if let Some(t) = files.get("AUTO_MERGE") {
        top.push_str(&format!("040000 tree {}\tauto-merge\n", t.trim()));
    }
    let tree = mktree(top).await?;

    let mut parents: Vec<String> = Vec::new();
    if !dirty.head_commit.is_empty() {
        parents.push(dirty.head_commit.clone());
    }
    if !commits.is_empty() {
        let mut args = vec!["merge-base", "--independent"];
        args.extend(commits.iter().map(String::as_str));
        let tips = git(worktree, &args).await?;
        let tips = String::from_utf8_lossy(&tips).into_owned();
        parents.extend(
            tips.lines()
                .filter(|t| *t != dirty.head_commit)
                .map(str::to_owned),
        );
    }
    let commit = commit_tree(worktree, &tree, &parents, "Turnout: unfinished operation").await?;
    Ok(Kept { commit, files })
}

fn versions(c: &Conflict) -> impl Iterator<Item = &Version> {
    [&c.base, &c.ours, &c.theirs]
        .into_iter()
        .flatten()
        .filter(|v| v.mode != SUBMODULE)
}
fn oid(v: &Version) -> &str {
    &v.oid
}

const SUBMODULE: &str = "160000";

/// An `update-index --index-info` record that takes all versions of a path out.
fn remove(info: &mut Vec<u8>, c: &Conflict) {
    let len = [&c.base, &c.ours, &c.theirs]
        .into_iter()
        .flatten()
        .next()
        .map_or(40, |v| v.oid.len());
    info.extend(format!("0 {} 0\t{}\0", "0".repeat(len), c.path).into_bytes());
}

fn known_opts(opts: &str) -> String {
    let known = |l: &&str| {
        let (key, value) = l.trim().split_once('=').unwrap_or((l.trim(), ""));
        let key = key.trim();
        // It names a program to run.
        let built_in = ["ort", "recursive", "resolve", "octopus", "ours", "subtree"];
        key == "[options]"
            || OPTS.contains(&key)
            || (key == "strategy" && built_in.contains(&value.trim()))
    };
    opts.lines()
        .filter(known)
        .map(|l| format!("{l}\n"))
        .collect()
}

fn is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Nothing in here that Git wouldn't have written there itself.
fn check(u: &Unfinished, k: &Kept) -> std::result::Result<(), String> {
    let ok = |cond: bool, what: &str| cond.then_some(()).ok_or_else(|| format!("bad {what}"));
    ok(is_oid(&k.commit), "commit")?;
    for c in &u.conflicts {
        ok(validate_rel_path(&c.path).is_ok(), "path")?;
        for v in [&c.base, &c.ours, &c.theirs].into_iter().flatten() {
            let modes = ["100644", "100755", "120000", SUBMODULE];
            ok(is_oid(&v.oid) && modes.contains(&v.mode.as_str()), &c.path)?;
        }
    }
    for (name, s) in &k.files {
        let good = match name.as_str() {
            "MERGE_MSG" | "SQUASH_MSG" => true,
            "MERGE_MODE" => ["", "no-ff"].contains(&s.trim()),
            SEQ_TODO => s.lines().all(|l| {
                let mut parts = l.splitn(3, ' ');
                matches!(parts.next(), Some("pick" | "revert")) && parts.next().is_some_and(is_oid)
            }),
            SEQ_OPTS => *s == known_opts(s),
            f if FILES.contains(&f) => s.lines().all(is_oid),
            _ => false,
        };
        ok(good, name)?;
    }
    Ok(())
}

/// Put Git into the middle of the same operation in `worktree`, whose `HEAD` has to be the commit
/// it was started on and whose files are in place already. [`Kept::commit`] has to be there.
pub async fn restore(worktree: &Path, u: &Unfinished) -> Result<()> {
    let what = match u.kind {
        UnfinishedKind::Merge => "merge",
        UnfinishedKind::Rebase => "rebase",
        UnfinishedKind::CherryPick => "cherry-pick",
        UnfinishedKind::Revert => "revert",
    };
    let fail = |why: String| CasError::Unfinished(what, why);
    let Some(k) = &u.kept else {
        return Err(fail("it can only be finished where it was started".into()));
    };
    check(u, k).map_err(fail)?;
    let dir = git_dir(worktree);
    clear(worktree).await?;

    let tree = format!("{}:index", k.commit);
    git(worktree, &["read-tree", &tree]).await?;
    if !u.conflicts.is_empty() {
        let staged = git(worktree, &["ls-files", "--stage", "-z"]).await?;
        let staged: BTreeMap<String, Version> =
            entries(&staged).map(|(v, _, path)| (path, v)).collect();
        // Resolved ones go in unresolved first: that is how Git comes to know what they were.
        let mut info = Vec::new();
        for c in &u.conflicts {
            remove(&mut info, c);
            for (n, v) in [(1, &c.base), (2, &c.ours), (3, &c.theirs)] {
                if let Some(v) = v {
                    info.extend(format!("{} {} {n}\t{}\0", v.mode, v.oid, c.path).into_bytes());
                }
            }
            match staged.get(&c.path) {
                Some(v) if c.added => {
                    info.extend(format!("{} {} 0\t{}\0", v.mode, v.oid, c.path).into_bytes());
                }
                _ if c.added => remove(&mut info, c),
                _ => {}
            }
        }
        let args = ["update-index", "-z", "--index-info"];
        git_with(worktree, &args, &[], Some(info)).await?;
        // Resolved in the editor of the Hub, which has no index.
        for c in u.conflicts.iter().filter(|c| c.added) {
            if !staged.contains_key(&c.path) && worktree.join(&c.path).symlink_metadata().is_ok() {
                let path = format!(":(literal){}", c.path);
                git(worktree, &["add", "--force", "--", &path]).await?;
            }
        }
    }
    if k.files.keys().any(|f| f.starts_with("sequencer/")) {
        tokio::fs::create_dir_all(dir.join("sequencer")).await?;
    }
    for (name, s) in &k.files {
        tokio::fs::write(dir.join(name), s).await?;
    }
    // Compares the files with the index, and complains about those in conflict.
    let _ = git(worktree, &["update-index", "-q", "--refresh"]).await;
    Ok(())
}

/// Forget the operation. The index and the files stay.
async fn clear(worktree: &Path) -> Result<()> {
    let dir = git_dir(worktree);
    for f in FILES.iter().chain(&["MERGE_RR", "sequencer"]) {
        let f = dir.join(f);
        let gone = match f.is_dir() {
            true => tokio::fs::remove_dir_all(&f).await,
            false => tokio::fs::remove_file(&f).await,
        };
        match gone {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// The files of `worktree` as they are, new ones included, and the operation `u`, as one commit
/// that [`unpark`] can put into any folder.
pub async fn park(worktree: &Path, u: &Unfinished) -> Result<String> {
    let scratch = ScratchIndex::copy(&git_dir(worktree)).await?;
    git_with(worktree, &["add", "--all"], &scratch.env(), None).await?;
    let tree = line(&git_with(worktree, &["write-tree"], &scratch.env(), None).await?);
    let head = line(&git(worktree, &["rev-parse", "HEAD"]).await?);
    let mut parents = vec![head];
    parents.extend(u.kept.iter().map(|k| k.commit.clone()));
    commit_tree(
        worktree,
        &tree,
        &parents,
        "Turnout: work that was moved elsewhere",
    )
    .await
}

/// Empty a folder whose contents are [`park`]ed.
pub async fn leave(worktree: &Path) -> Result<()> {
    clear(worktree).await?;
    git(worktree, &["reset", "--quiet", "--hard"]).await?;
    git(worktree, &["clean", "--quiet", "--force", "-d"]).await?;
    Ok(())
}

pub async fn unpark(worktree: &Path, parked: &str, u: &Unfinished) -> Result<()> {
    let on = format!("{parked}^");
    let mut heads = Vec::new();
    for c in ["HEAD", &on] {
        heads.push(git(worktree, &["rev-parse", "--verify", c]).await?);
    }
    if heads[0] != heads[1] {
        return Err(CasError::Unfinished(
            "operation",
            "the folder is on another commit".into(),
        ));
    }
    git(worktree, &["read-tree", "--reset", "-u", parked]).await?;
    restore(worktree, u).await
}

/// Conflict markers as Git writes them.
pub fn has_markers(text: &[u8]) -> bool {
    !text.contains(&0)
        && text
            .split(|b| *b == b'\n')
            .any(|l| l.starts_with(b"<<<<<<< ") || l.starts_with(b">>>>>>> "))
}

/// The message of a commit that concludes a merge: what Git has prepared (`MERGE_MSG`), then
/// `message`.
pub fn merge_message(prepared: &str, message: &str) -> String {
    let lines = prepared.lines().filter(|l| !l.starts_with('#'));
    let prepared = lines.collect::<Vec<_>>().join("\n");
    match prepared.trim() {
        p if p.is_empty() || p == message => message.to_owned(),
        p => format!("{p}\n\n{message}"),
    }
}

/// Conflicts in `worktree` that are not resolved: not `git add`ed, or added with the markers still
/// in there.
pub async fn unresolved(worktree: &Path) -> Result<Vec<String>> {
    let dirty = dirty_tree(worktree).await?;
    let mut out = Vec::new();
    for c in conflicts(worktree).await? {
        // Git remembers resolved ones until well after the commit.
        let open = match c.added {
            true => dirty.changed.contains(&c.path) && marked(&worktree.join(&c.path)).await,
            false => true,
        };
        if open {
            out.push(c.path);
        }
    }
    Ok(out)
}

async fn marked(f: &Path) -> bool {
    match tokio::fs::symlink_metadata(f).await {
        Ok(m) if m.is_file() && m.len() <= MAX_MARKED => {}
        _ => return false,
    }
    tokio::fs::read(f).await.is_ok_and(|t| has_markers(&t))
}
