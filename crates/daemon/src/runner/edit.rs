//! The user edits files of a branch from the Code page. They are written into the branch's folder,
//! so that a dev server, a terminal or an editor there sees them at once.
//!
//! All edits of a request or none: whatever was done before one of them failed is undone. Nothing
//! is written through links or outside the folder, and deleted files are only gone for good once
//! everything else has worked.

use super::{
    Runner,
    cas_sync::SyncOutcome,
    git::{self, current_branch, git},
    map_sync_err, workspace,
};
use crate::hub_client::rpc_err;
use anyhow::{Context, bail, ensure};
use std::{
    fs::{self, Metadata, Permissions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::io::AsyncWriteExt;
use turnout_cas::{hash_bytes, hydrate::validate_rel_path};
use turnout_protocol::{
    api::FileEdit,
    cas::BlobHash,
    ids::ProjectId,
    rpc::{RpcResult, rpc_error_codes as codes},
};

/// Larger files can't have been opened in the editor.
const MAX_TEXT: u64 = 1024 * 1024;

impl Runner {
    /// `HubRequest::EditBranch`. Returns the files that are not what the edits started from.
    pub(super) async fn edit_branch(
        &self,
        project_id: ProjectId,
        branch: &str,
        lease_epoch: i64,
        edits: Vec<FileEdit>,
    ) -> RpcResult<Vec<String>> {
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, e);
        let refused = |e: anyhow::Error| rpc_err(codes::UNSUPPORTED, e);
        let none = || rpc_err(codes::NOT_FOUND, format!("{branch} is not on this node"));
        let lease = self.cache.lease(project_id, branch).await;
        let lease = lease.map_err(internal)?.ok_or_else(none)?;
        if lease.lease_epoch != lease_epoch {
            let what = format!("local epoch {} != {lease_epoch}", lease.lease_epoch);
            return Err(rpc_err(codes::STALE_EPOCH, what));
        }
        let wt = self
            .worktree_path(project_id, branch)
            .await
            .map_err(|_| none())?;
        if !wt.join(".git").exists() {
            self.cas
                .revoke(project_id, branch)
                .await
                .map_err(internal)?;
            return Err(none());
        }
        if self.is_open(project_id, branch) {
            return Err(rpc_err(
                codes::UNSUPPORTED,
                "a chat on another branch is using it",
            ));
        }
        // The proxy's port changes on every daemon start.
        workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
            .await
            .map_err(internal)?;
        // In the middle of a rebase there is no branch, and conflicts may well be solved by hand.
        // Don't force-checkout/switch branches underneath a running agent on this branch.
        if git::unfinished(&wt).await.is_none() {
            let on = match current_branch(&wt).await {
                Some(b) if b == branch => Some(b),
                other if self.is_branch_busy(project_id, branch) => other,
                _ => workspace::return_to_branch(&wt, branch).await,
            };
            if on.as_deref() != Some(branch) {
                return Err(rpc_err(
                    codes::UNSUPPORTED,
                    format!(
                        "The folder of {branch} is on {}. Switch it back first.",
                        on.as_deref().unwrap_or("a single commit")
                    ),
                ));
            }
        }

        let mut stale = vec![];
        if edits.is_empty() {
            self.cas.catch_up(project_id, &wt, branch).await;
            // The editor should notice what others do in the folder meanwhile.
            if let Err(e) = self.cas.watch(project_id, branch, &wt) {
                tracing::warn!(error = %e, "cas watcher failed to start");
            }
        } else {
            let lock = self.cas.lock_for(&(project_id, branch.to_owned()));
            let _no_sync = lock.lock().await;
            check_git(&wt, &edits).await.map_err(refused)?;
            let root = wt.clone();
            let touched: Vec<String> = edits.iter().flat_map(paths).collect();
            stale = tokio::task::spawn_blocking(move || apply(&root, &edits))
                .await
                .map_err(|e| rpc_err(codes::INTERNAL, e))?
                .map_err(refused)?;
            // The editor has no `git add`.
            if stale.is_empty() {
                git::mark_resolved(&wt, &touched).await.map_err(internal)?;
            }
        }
        // Also if files were stale: then the Hub doesn't know them as they are now.
        match self.cas.sync_now(project_id, branch, &wt).await {
            Ok(SyncOutcome::Offline(_)) => Err(rpc_err(
                codes::INTERNAL,
                "the connection to the Hub was lost",
            )),
            Ok(_) => Ok(stale),
            Err(e) => Err(map_sync_err(e)),
        }
    }
}

fn paths(e: &FileEdit) -> Vec<String> {
    match e {
        FileEdit::Write { path, .. } | FileEdit::Delete { path } => vec![path.clone()],
        FileEdit::Rename { from, to } => vec![from.clone(), to.clone()],
    }
}

/// What only Git knows: ignored files would never get to the Hub, and submodules have a history of
/// their own.
async fn check_git(root: &Path, edits: &[FileEdit]) -> anyhow::Result<()> {
    // (path, what to ask Git about)
    let mut names: Vec<(&str, String)> = Vec::new();
    for e in edits {
        match e {
            FileEdit::Write { path, .. } => names.push((path, path.clone())),
            FileEdit::Delete { path } => {
                names.push((path, path.clone()));
                no_submodule(root, path).await?;
            }
            FileEdit::Rename { from, to } => {
                names.push((from, from.clone()));
                no_submodule(root, from).await?;
                // Rules like `build/` are about folders, and this one doesn't exist yet.
                match root.join(from).is_dir() {
                    true => names.push((to, format!("{to}/file"))),
                    false => names.push((to, to.clone())),
                }
            }
        }
    }
    // Git has no answer for others, and `apply` refuses them.
    names.retain(|(path, _)| locate(root, path).is_ok());
    let ignored = ignored(root, names.iter().map(|n| n.1.as_str())).await?;
    if let Some((f, _)) = names.iter().find(|n| ignored.contains(&n.1)) {
        bail!("{f} is ignored by Git, so it can't be edited here.");
    }
    Ok(())
}

async fn no_submodule(root: &Path, path: &str) -> anyhow::Result<()> {
    validate_rel_path(path)?;
    let spec = format!(":(literal){path}");
    let list = git(root, &["ls-files", "--stage", "--", &spec]).await?;
    ensure!(
        !list.lines().any(|l| l.starts_with("160000 ")),
        "{path} is a submodule or contains one, which can't be changed here."
    );
    Ok(())
}

async fn ignored(root: &Path, names: impl Iterator<Item = &str>) -> anyhow::Result<Vec<String>> {
    let list: String = names.map(|n| format!("{n}\0")).collect();
    if list.is_empty() {
        return Ok(vec![]);
    }
    let mut child = tokio::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = child.stdin.take();
    let feed = async move {
        if let Some(mut pipe) = pipe {
            let _ = pipe.write_all(list.as_bytes()).await;
        }
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out?;
    // 1: none of them.
    ensure!(
        matches!(out.status.code(), Some(0 | 1)),
        "git check-ignore failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

fn stat(p: &Path) -> anyhow::Result<Option<Metadata>> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| p.display().to_string()),
    }
}

/// Where `rel` is, or would be: only real folders above it.
fn locate(root: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    validate_rel_path(rel)?;
    for (i, _) in rel.match_indices('/') {
        let dir = &rel[..i];
        match stat(&root.join(dir))? {
            None => break,
            Some(m) if m.is_dir() => {}
            Some(m) if m.is_symlink() => {
                bail!("{dir} is a link, and nothing is changed through links.")
            }
            Some(_) => bail!("{dir} is not a folder."),
        }
    }
    Ok(root.join(rel))
}

enum Step {
    /// Was not there before.
    Wrote(PathBuf),
    Replaced(PathBuf, Vec<u8>, Permissions),
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    MadeDir(PathBuf),
    RemovedDir(PathBuf),
}

/// What has been done so far. Undone when dropped, unless it was all.
struct Work<'a> {
    root: &'a Path,
    steps: Vec<Step>,
    /// Where deleted files wait.
    trash: Option<PathBuf>,
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let mut undone = true;
        for s in self.steps.drain(..).rev() {
            let res = match s {
                Step::Wrote(p) => fs::remove_file(p),
                Step::Replaced(p, old, mode) => put(&p, &old, Some(mode)),
                Step::Moved { from, to } => fs::rename(to, from),
                Step::MadeDir(p) => fs::remove_dir(p),
                Step::RemovedDir(p) => fs::create_dir(p),
            };
            if let Err(e) = res {
                tracing::error!(error = %e, "undoing an edit failed");
                undone = false;
            }
        }
        // Else it may have the only copy.
        if undone
            && let Some(t) = &self.trash
            && let Err(e) = fs::remove_dir_all(t)
        {
            tracing::warn!(error = %e, "removing deleted files failed");
        }
    }
}

/// Atomically, so that nobody reads half a file.
fn put(path: &Path, bytes: &[u8], mode: Option<Permissions>) -> std::io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Names can be as long as the file system allows.
    let short: String = name.chars().take(32).collect();
    let tmp = path.with_file_name(format!(".{short}.{}.tmp", uuid::Uuid::now_v7()));
    let res = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        if let Some(mode) = mode {
            f.set_permissions(mode)?;
        }
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

impl Work<'_> {
    fn make_parents(&mut self, rel: &str) -> anyhow::Result<()> {
        for (i, _) in rel.match_indices('/') {
            let dir = self.root.join(&rel[..i]);
            if stat(&dir)?.is_none() {
                fs::create_dir(&dir)?;
                self.steps.push(Step::MadeDir(dir));
            }
        }
        Ok(())
    }

    /// Git has no empty folders, so one that was left behind would only be in the way.
    fn drop_empty_parents(&mut self, rel: &str) {
        for (i, _) in rel.rmatch_indices('/') {
            let dir = self.root.join(&rel[..i]);
            if fs::remove_dir(&dir).is_err() {
                break;
            }
            self.steps.push(Step::RemovedDir(dir));
        }
    }

    /// Nothing there, as far as the user can see.
    fn is_free(&mut self, p: &Path) -> anyhow::Result<bool> {
        Ok(match stat(p)? {
            None => true,
            Some(m) if m.is_dir() && fs::remove_dir(p).is_ok() => {
                self.steps.push(Step::RemovedDir(p.to_owned()));
                true
            }
            Some(_) => false,
        })
    }

    /// `false`: the file is not what the edit started from.
    fn edit(&mut self, e: &FileEdit) -> anyhow::Result<bool> {
        match e {
            FileEdit::Write { path, text, base } => {
                let target = locate(self.root, path)?;
                match compare(&target, path, text, base.as_ref())? {
                    Now::Same => return Ok(true),
                    Now::Stale => return Ok(false),
                    Now::Base(old, mode) => {
                        put(&target, text.as_bytes(), Some(mode.clone()))
                            .with_context(|| format!("{path} can't be written"))?;
                        self.steps.push(Step::Replaced(target, old, mode));
                    }
                    Now::Free => {
                        ensure!(self.is_free(&target)?, "{path} is a folder.");
                        self.make_parents(path)?;
                        put(&target, text.as_bytes(), None)
                            .with_context(|| format!("{path} can't be written"))?;
                        self.steps.push(Step::Wrote(target));
                    }
                }
            }
            FileEdit::Delete { path } => {
                let from = locate(self.root, path)?;
                if stat(&from)?.is_none() {
                    return Ok(false);
                }
                let trash = match &self.trash {
                    Some(t) => t.clone(),
                    None => {
                        let t = self
                            .root
                            .join(format!(".turnout-trash-{}", uuid::Uuid::now_v7()));
                        fs::create_dir(&t)?;
                        self.trash.insert(t).clone()
                    }
                };
                let to = trash.join(self.steps.len().to_string());
                fs::rename(&from, &to).with_context(|| format!("{path} can't be deleted"))?;
                self.steps.push(Step::Moved { from, to });
                self.drop_empty_parents(path);
            }
            FileEdit::Rename { from, to } => {
                let (a, b) = (locate(self.root, from)?, locate(self.root, to)?);
                let Some(what) = stat(&a)? else {
                    return Ok(false);
                };
                ensure!(
                    !b.starts_with(&a) || a == b,
                    "{from} can't be moved into itself."
                );
                // `readme` -> `README` where the file system doesn't tell them apart.
                let same = from.to_lowercase() == to.to_lowercase()
                    && stat(&b)?.is_some_and(|m| is_same(&m, &what));
                ensure!(same || self.is_free(&b)?, "{to} exists already.");
                self.make_parents(to)?;
                fs::rename(&a, &b).with_context(|| format!("{from} can't be moved to {to}"))?;
                self.steps.push(Step::Moved { from: a, to: b });
                self.drop_empty_parents(from);
            }
        }
        Ok(true)
    }
}

#[cfg(unix)]
fn is_same(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}
#[cfg(not(unix))]
fn is_same(_: &Metadata, _: &Metadata) -> bool {
    false
}

enum Now {
    /// Nothing there, as expected.
    Free,
    /// It is what it should become.
    Same,
    /// It is what the edit started from.
    Base(Vec<u8>, Permissions),
    Stale,
}

fn compare(target: &Path, path: &str, text: &str, base: Option<&BlobHash>) -> anyhow::Result<Now> {
    let Some(m) = stat(target)? else {
        return Ok(if base.is_none() {
            Now::Free
        } else {
            Now::Stale
        });
    };
    ensure!(
        !m.is_symlink(),
        "{path} is a link, and nothing is changed through links."
    );
    if m.is_dir() {
        return Ok(if base.is_none() {
            Now::Free
        } else {
            Now::Stale
        });
    }
    ensure!(m.is_file(), "{path} is not a file.");
    if m.len() > MAX_TEXT {
        return Ok(Now::Stale);
    }
    let old = fs::read(target)?;
    Ok(if old == text.as_bytes() {
        Now::Same
    } else if base.is_some_and(|b| *b == hash_bytes(&old)) {
        Now::Base(old, m.permissions())
    } else {
        Now::Stale
    })
}

fn related(a: &str, b: &str) -> bool {
    let inside = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
    a == b || inside(a, b) || inside(b, a)
}

/// Do all of `edits`, or nothing. Returns the files that are not what the edits started from.
fn apply(root: &Path, edits: &[FileEdit]) -> anyhow::Result<Vec<String>> {
    // First look, so that usually nothing has to be undone. What an earlier edit of the same
    // request changes can only be judged afterwards.
    let mut stale = Vec::new();
    let mut changed: Vec<&str> = Vec::new();
    for e in edits {
        let (path, to) = match e {
            FileEdit::Write { path, .. } | FileEdit::Delete { path } => (path, None),
            FileEdit::Rename { from, to } => (from, Some(to)),
        };
        if !changed.iter().any(|c| related(c, path)) {
            let target = locate(root, path)?;
            let ok = match e {
                FileEdit::Write { text, base, .. } => {
                    !matches!(compare(&target, path, text, base.as_ref())?, Now::Stale)
                }
                _ => stat(&target)?.is_some(),
            };
            if !ok {
                stale.push(path.clone());
            }
        }
        changed.push(path);
        changed.extend(to.map(String::as_str));
    }
    if !stale.is_empty() {
        return Ok(stale);
    }
    let mut work = Work {
        root,
        steps: vec![],
        trash: None,
    };
    for e in edits {
        if !work.edit(e)? {
            let (FileEdit::Write { path, .. }
            | FileEdit::Delete { path }
            | FileEdit::Rename { from: path, .. }) = e;
            return Ok(vec![path.clone()]);
        }
    }
    work.steps.clear();
    Ok(vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &str, text: &str, base: Option<&str>) -> FileEdit {
        FileEdit::Write {
            path: path.into(),
            text: text.into(),
            base: base.map(|b| hash_bytes(b.as_bytes())),
        }
    }
    fn delete(path: &str) -> FileEdit {
        FileEdit::Delete { path: path.into() }
    }
    fn rename(from: &str, to: &str) -> FileEdit {
        FileEdit::Rename {
            from: from.into(),
            to: to.into(),
        }
    }

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for (f, text) in files {
            let f = tmp.path().join(f);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, text).unwrap();
        }
        tmp
    }

    /// Every file with its text, and empty folders.
    fn files(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let mut n = 0;
            for e in fs::read_dir(dir).unwrap() {
                n += 1;
                let p = e.unwrap().path();
                if p.is_dir() && !p.is_symlink() {
                    walk(root, &p, out);
                } else {
                    let name = p.strip_prefix(root).unwrap().display().to_string();
                    out.push(format!("{name}={}", fs::read_to_string(&p).unwrap()));
                }
            }
            if n == 0 && dir != root {
                out.push(format!("{}/", dir.strip_prefix(root).unwrap().display()));
            }
        }
        let mut out = vec![];
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn writes_what_started_from_the_current_text() {
        let t = folder(&[("a", "1\r\n"), ("b", "2")]);
        let none = Vec::<String>::new();
        let edits = [
            write("a", "one\r\n", Some("1\r\n")),
            write("x/y/c", "3", None),
        ];
        assert_eq!(apply(t.path(), &edits).unwrap(), none);
        assert_eq!(files(t.path()), ["a=one\r\n", "b=2", "x/y/c=3"]);

        // Asked again because the answer was lost: it is already so.
        assert_eq!(apply(t.path(), &edits).unwrap(), none);

        // One of several is stale: nothing is written, and all stale ones are named.
        let edits = [
            write("a", "uno", Some("one\r\n")),
            write("b", "zwei", Some("old")),
            write("x/y/c", "new", None),
            write("gone", "", Some("text")),
            delete("nothing"),
        ];
        let stale = ["b", "x/y/c", "gone", "nothing"];
        assert_eq!(apply(t.path(), &edits).unwrap(), stale);
        assert_eq!(files(t.path()), ["a=one\r\n", "b=2", "x/y/c=3"]);
    }

    #[test]
    fn deletes_and_moves_files_and_folders() {
        let t = folder(&[
            ("src/a", "1"),
            ("src/in/b", "2"),
            ("other/c", "3"),
            ("d", "4"),
        ]);
        let run = |e: &[FileEdit]| apply(t.path(), e);
        let none = Vec::<String>::new();
        assert_eq!(run(&[rename("src", "lib/deep")]).unwrap(), none);
        assert_eq!(run(&[rename("other/c", "e")]).unwrap(), none);
        assert_eq!(
            files(t.path()),
            ["d=4", "e=3", "lib/deep/a=1", "lib/deep/in/b=2"],
            "`other` was empty then"
        );
        for (from, to) in [("d", "e"), ("d", "lib"), ("lib", "d"), ("lib", "lib/x")] {
            assert!(run(&[rename(from, to)]).is_err(), "{from} -> {to}");
        }
        assert_eq!(run(&[rename("nothing", "x")]).unwrap(), ["nothing"]);
        assert_eq!(run(&[delete("lib/deep/in"), delete("d")]).unwrap(), none);
        assert_eq!(files(t.path()), ["e=3", "lib/deep/a=1"]);
        assert_eq!(run(&[delete("lib")]).unwrap(), none);
        assert_eq!(files(t.path()), ["e=3"]);
        assert!(run(&[write("e/f", "", None)]).is_err(), "e is a file");
        // One after the other.
        let edits = [
            rename("e", "f"),
            write("f", "new", Some("3")),
            write("e/in", "5", None),
        ];
        assert_eq!(run(&edits).unwrap(), none);
        assert_eq!(files(t.path()), ["e/in=5", "f=new"]);
    }

    #[test]
    fn all_or_nothing() {
        let t = folder(&[("a", "1"), ("dir/b", "2"), ("dir/in/c", "3"), ("d", "4")]);
        fs::create_dir(t.path().join("empty")).unwrap();
        let before = files(t.path());
        let first = [
            write("a", "changed", Some("1")),
            write("new/x", "x", None),
            write("empty", "now a file", None),
            rename("dir/b", "moved/b"),
            delete("dir/in"),
        ];
        for last in [
            rename("d", "moved/b"),             // exists by then
            write("moved/b", "", Some("else")), // stale by then
            write("a/below", "", None),         // not a folder
        ] {
            let edits = [first.as_slice(), std::slice::from_ref(&last)].concat();
            let res = apply(t.path(), &edits);
            assert!(res.as_ref().map_or(true, |s| s == &["moved/b"]), "{res:?}");
            assert_eq!(files(t.path()), before, "after {last:?}");
        }
        assert!(apply(t.path(), &first).unwrap().is_empty());
        assert_eq!(
            files(t.path()),
            [
                "a=changed",
                "d=4",
                "empty=now a file",
                "moved/b=2",
                "new/x=x"
            ]
        );
    }

    #[test]
    fn never_leaves_the_folder() {
        let t = folder(&[("out/secret", "s"), ("wt/a", "1"), ("wt/.git/config", "c")]);
        let root = t.path().join("wt");
        for bad in [
            "../out/secret",
            "/etc/passwd",
            ".git/config",
            ".GIT/x",
            "x/../a",
            "",
        ] {
            assert!(apply(&root, &[write(bad, "x", None)]).is_err(), "{bad}");
            assert!(apply(&root, &[delete(bad)]).is_err(), "{bad}");
            assert!(apply(&root, &[rename(bad, "y")]).is_err(), "{bad}");
            assert!(apply(&root, &[rename("a", bad)]).is_err(), "{bad}");
        }
        assert_eq!(files(&root), [".git/config=c", "a=1"]);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_and_modes() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = folder(&[("out/f", "o"), ("wt/run.sh", "old"), ("wt/real", "r")]);
        let root = t.path().join("wt");
        symlink("../out", root.join("dir")).unwrap();
        symlink("real", root.join("link")).unwrap();
        fs::set_permissions(root.join("run.sh"), Permissions::from_mode(0o750)).unwrap();

        for bad in [
            write("dir/f", "x", Some("o")),
            write("dir/new", "x", None),
            write("link", "x", Some("r")),
            delete("dir/f"),
            rename("real", "dir/real"),
            rename("dir/f", "f"),
        ] {
            assert!(apply(&root, std::slice::from_ref(&bad)).is_err(), "{bad:?}");
        }
        assert_eq!(fs::read_to_string(t.path().join("out/f")).unwrap(), "o");

        let mode = |f: &str| fs::metadata(root.join(f)).unwrap().permissions().mode() & 0o777;
        apply(
            &root,
            &[
                write("run.sh", "new", Some("old")),
                rename("run.sh", "bin/run"),
            ],
        )
        .unwrap();
        assert_eq!(mode("bin/run"), 0o750);
        // The links themselves can go, not what they point at.
        apply(&root, &[rename("link", "bin/link"), delete("dir")]).unwrap();
        assert!(root.join("bin/link").is_symlink());
        assert!(t.path().join("out/f").exists());

        // Undoing brings the mode back too.
        let edits = [
            write("bin/run", "x", Some("new")),
            rename("real", "bin/run"),
        ];
        assert!(apply(&root, &edits).is_err());
        assert_eq!(fs::read_to_string(root.join("bin/run")).unwrap(), "new");
        assert_eq!(mode("bin/run"), 0o750);
    }

    #[tokio::test]
    async fn ignored_files_and_submodules_are_refused() {
        let t = folder(&[
            (".gitignore", ".env\nbuild/\n*.log\n"),
            (".env", "SECRET=1"),
            ("kept.log", "tracked"),
            ("src/a", "1"),
        ]);
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]).await.unwrap();
        git(d, &["add", "-f", ".gitignore", "kept.log", "src"])
            .await
            .unwrap();
        let sub = format!("160000,{},vendor/sub", "1".repeat(40));
        git(d, &["update-index", "--add", "--cacheinfo", &sub])
            .await
            .unwrap();
        fs::create_dir_all(d.join("vendor/sub")).unwrap();

        for bad in [
            write(".env", "x", Some("SECRET=1")),
            write("src/.env", "x", None),
            delete(".env"),
            rename(".env", "env.txt"),
            rename("src/a", ".env"),
            rename("src", "build"),
            write("build/out", "x", None),
            write("new.log", "x", None),
            delete("vendor"),
            rename("vendor/sub", "x"),
        ] {
            let e = check_git(d, std::slice::from_ref(&bad)).await;
            let e = e.expect_err(&format!("{bad:?}")).to_string();
            assert!(!e.contains("/file"), "{e}");
        }
        for ok in [
            write("kept.log", "x", Some("tracked")),
            write("src/b", "x", None),
            delete("src"),
            rename("src", "lib"),
        ] {
            check_git(d, &[ok]).await.unwrap();
        }
    }
}
