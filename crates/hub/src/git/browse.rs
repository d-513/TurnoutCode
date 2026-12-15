//! Read-only plumbing for the code browser ([`crate::code`]): trees, blobs, history and
//! diffs of a bare mirror. Callers pass full SHAs (resolve and authorize first), except
//! where noted. Nothing here changes a ref of the mirror, and trees of uncommitted work are built
//! in a temporary object directory ([`Scratch`]) unless they are about to be committed.

use super::{RepoStore, check_branch};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};
use turnout_protocol::{
    api::{CommitInfo, FileDiff, FileStatus},
    ids::ProjectId,
};

/// Longest patch returned for one file.
pub const MAX_PATCH: usize = 256 * 1024;
/// Most files in one diff.
pub const MAX_DIFF_FILES: usize = 300;
/// All patches of one diff together; later files only get their line counts.
const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;
/// Blobs above this are never diffed (git treats them as binary).
pub const MAX_DIFF_BLOB: u64 = 10 * 1024 * 1024;

pub const MODE_SUBMODULE: &str = "160000";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: String,
    pub oid: String,
    /// `None` for submodules.
    pub size: Option<i64>,
}

pub type Tree = BTreeMap<String, TreeEntry>;

/// An index of its own, and unless it is for a commit also a place for blobs and trees that exist
/// only for the duration of one diff.
pub struct Scratch {
    dir: tempfile::TempDir,
    /// `None`: new objects go into the project's repository.
    alternates: Option<PathBuf>,
}

impl Scratch {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    fn apply(&self, cmd: &mut Command) {
        cmd.env("GIT_INDEX_FILE", self.dir.path().join("index"));
        if let Some(alt) = &self.alternates {
            // `:` separates alternates; a double-quoted entry is taken literally.
            let alt = alt.display().to_string();
            let alt = alt.replace('\\', "\\\\").replace('"', "\\\"");
            cmd.env("GIT_OBJECT_DIRECTORY", self.dir.path().join("objects"))
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", format!("\"{alt}\""));
        }
    }
}

/// One path to put into (or, without `blob`, remove from) a [`Scratch`] tree.
pub struct TreeEdit {
    pub path: String,
    /// `(mode, oid)`
    pub blob: Option<(String, String)>,
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `[sha, parents, author, unix seconds, message]`.
pub(super) fn parse_log(f: &[&[u8]]) -> CommitInfo {
    let message = lossy(f[4]);
    let (subject, body) = message
        .trim()
        .split_once('\n')
        .unwrap_or((message.trim(), ""));
    CommitInfo {
        sha: lossy(f[0]),
        subject: subject.trim().to_owned(),
        body: body.trim().to_owned(),
        author: lossy(f[2]),
        committed_at: lossy(f[3]).parse::<i64>().unwrap_or_default() * 1000,
        parents: lossy(f[1]).split_whitespace().map(str::to_owned).collect(),
        on_origin: false,
    }
}

impl RepoStore {
    /// Like `git`, but raw bytes in and out.
    pub(super) async fn git_raw(
        &self,
        project_id: ProjectId,
        scratch: Option<&Scratch>,
        args: &[&str],
        stdin: Option<Vec<u8>>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut cmd = self.base_cmd(project_id);
        cmd.env("GIT_LITERAL_PATHSPECS", "1").args(args);
        if let Some(s) = scratch {
            s.apply(&mut cmd);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn()?;
        let pipe = child.stdin.take();
        let feed = async move {
            if let (Some(mut pipe), Some(data)) = (pipe, stdin) {
                // A failed write means git exited early: its stderr says why.
                let _ = pipe.write_all(&data).await;
            }
        };
        let (_, out) = tokio::join!(feed, child.wait_with_output());
        let out = out?;
        if !out.status.success() {
            anyhow::bail!(
                "git {} failed ({}): {}",
                args.iter()
                    .find(|a| !a.starts_with('-') && !a.contains('='))
                    .copied()
                    .unwrap_or_default(),
                out.status,
                lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    /// Full SHA of the commit `sha` (hex, possibly abbreviated) if it is reachable from any
    /// ref. Never interprets `sha` as a ref name. Ambiguous abbreviations are `None` too.
    pub async fn reachable_commit(
        &self,
        project_id: ProjectId,
        sha: &str,
    ) -> anyhow::Result<Option<String>> {
        if !(4..=64).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let Some(candidates) = self
            .git_opt(project_id, &["rev-parse", &format!("--disambiguate={sha}")])
            .await?
        else {
            return Ok(None);
        };
        let mut found = None;
        for oid in candidates.lines() {
            // Equal only for commits: annotated tags peel to something else.
            if self.rev_parse(project_id, oid).await?.as_deref() != Some(oid) {
                continue;
            }
            let on = self
                .git(
                    project_id,
                    &["for-each-ref", "--count=1", "--contains", oid],
                )
                .await?;
            if on.is_empty() {
                continue;
            }
            if found.replace(oid.to_owned()).is_some() {
                return Ok(None);
            }
        }
        Ok(found)
    }

    /// Every file of a commit, or only `path` (and what is below it).
    pub async fn ls_tree(
        &self,
        project_id: ProjectId,
        commit: &str,
        path: Option<&str>,
    ) -> anyhow::Result<Tree> {
        let mut args = vec!["ls-tree", "-r", "-l", "-z", "--full-tree", commit];
        if let Some(p) = path {
            args.extend(["--", p]);
        }
        let out = self.git_raw(project_id, None, &args, None).await?;
        Ok(out
            .split(|b| *b == 0)
            .filter_map(|rec| {
                let tab = rec.iter().position(|b| *b == b'\t')?;
                let meta = std::str::from_utf8(&rec[..tab]).ok()?;
                let mut it = meta.split_whitespace();
                let (mode, _, oid, size) = (it.next()?, it.next()?, it.next()?, it.next()?);
                Some((
                    lossy(&rec[tab + 1..]),
                    TreeEntry {
                        mode: mode.to_owned(),
                        oid: oid.to_owned(),
                        size: size.parse().ok(),
                    },
                ))
            })
            .collect())
    }

    pub async fn read_blob(&self, project_id: ProjectId, oid: &str) -> anyhow::Result<Vec<u8>> {
        self.git_raw(project_id, None, &["cat-file", "blob", oid], None)
            .await
    }

    /// Contents of several blobs, in order.
    pub async fn read_blobs(
        &self,
        project_id: ProjectId,
        oids: &[String],
    ) -> anyhow::Result<Vec<Vec<u8>>> {
        if oids.is_empty() {
            return Ok(vec![]);
        }
        let list = oids.join("\n") + "\n";
        let out = self
            .git_raw(
                project_id,
                None,
                &["cat-file", "--batch"],
                Some(list.into_bytes()),
            )
            .await?;
        // For each `<oid> blob <size>\n<contents>\n`.
        let mut rest = out.as_slice();
        let mut blobs = Vec::with_capacity(oids.len());
        for oid in oids {
            let blob = rest.iter().position(|b| *b == b'\n').and_then(|nl| {
                let size: usize = lossy(&rest[..nl]).rsplit(' ').next()?.parse().ok()?;
                let blob = rest.get(nl + 1..nl + 1 + size)?.to_vec();
                rest = rest.get(nl + size + 2..)?;
                Some(blob)
            });
            blobs.push(blob.ok_or_else(|| anyhow::anyhow!("no blob {oid}"))?);
        }
        Ok(blobs)
    }

    /// Git object ids the `files` would have, in order. With `scratch` they are stored there.
    pub async fn hash_files(
        &self,
        project_id: ProjectId,
        scratch: Option<&Scratch>,
        files: &[PathBuf],
    ) -> anyhow::Result<Vec<String>> {
        if files.is_empty() {
            return Ok(vec![]);
        }
        let mut args = vec!["hash-object", "--no-filters", "--stdin-paths"];
        if scratch.is_some() {
            args.push("-w");
        }
        let mut list = String::new();
        for f in files {
            list.push_str(&f.to_string_lossy());
            list.push('\n');
        }
        let out = self
            .git_raw(project_id, scratch, &args, Some(list.into_bytes()))
            .await?;
        let oids: Vec<String> = lossy(&out).lines().map(str::to_owned).collect();
        anyhow::ensure!(oids.len() == files.len(), "git hash-object: missing output");
        Ok(oids)
    }

    /// History from `tip`, newest first.
    pub async fn log(
        &self,
        project_id: ProjectId,
        tip: &str,
        skip: u32,
        limit: u32,
    ) -> anyhow::Result<Vec<CommitInfo>> {
        let out = self
            .git_raw(
                project_id,
                None,
                &[
                    "log",
                    "-z",
                    "--no-patch",
                    "--no-color",
                    "--no-show-signature",
                    "--no-notes",
                    "--encoding=UTF-8",
                    "--format=tformat:%H%x00%P%x00%an%x00%ct%x00%B",
                    &format!("--skip={skip}"),
                    &format!("--max-count={limit}"),
                    "--end-of-options",
                    tip,
                    "--",
                ],
                None,
            )
            .await?;
        let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
        Ok(fields.chunks_exact(5).map(parse_log).collect())
    }

    /// Commits reachable from `tip` that origin lacks: compared with `origin/<branch>`, or
    /// with everything on origin if there is no such branch (like [`Self::behind_ahead`]).
    /// `max` = 1 answers "is `tip` on origin" cheaply (empty: yes).
    pub async fn not_on_origin(
        &self,
        project_id: ProjectId,
        tip: &str,
        branch: Option<&str>,
        max: Option<u32>,
    ) -> anyhow::Result<HashSet<String>> {
        let mut upstream = "--remotes=origin".to_owned();
        if let Some(b) = branch {
            check_branch(b)?;
            let r = format!("refs/remotes/origin/{b}");
            if self.rev_parse(project_id, &r).await?.is_some() {
                upstream = r;
            }
        }
        let max = max.map(|n| format!("--max-count={n}"));
        let mut args = vec!["rev-list"];
        args.extend(max.as_deref());
        args.extend([tip, "--not", &upstream]);
        let out = self.git(project_id, &args).await?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    /// Newest commit a node pushed to `branch` (as opposed to the Hub merging into it or
    /// fast-forwarding it from origin), from the mirror's reflog.
    pub async fn last_pushed(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<String>> {
        check_branch(branch)?;
        let out = self
            .git_opt(
                project_id,
                &[
                    "log",
                    "--walk-reflogs",
                    "--no-patch",
                    "--no-color",
                    "--no-show-signature",
                    "--max-count=500",
                    "--format=%H %gs",
                    &format!("refs/heads/{branch}"),
                    "--",
                ],
            )
            .await?;
        Ok(out.and_then(|o| {
            o.lines()
                .filter_map(|l| l.split_once(' '))
                .find(|(_, msg)| msg.starts_with("push"))
                .map(|(sha, _)| sha.to_owned())
        }))
    }

    /// Every `(path, blob)` some commit in `base..tip` introduced (`None`: deleted it).
    /// `base` = `None`: the whole history.
    pub async fn introduced(
        &self,
        project_id: ProjectId,
        base: Option<&str>,
        tip: &str,
    ) -> anyhow::Result<HashSet<(String, Option<String>)>> {
        let range = base.map_or_else(|| tip.to_owned(), |b| format!("{b}..{tip}"));
        let out = self
            .git_raw(
                project_id,
                None,
                &[
                    "log",
                    "-z",
                    "-m",
                    "--root",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "--no-color",
                    "--no-show-signature",
                    "--no-notes",
                    "--format=",
                    "--end-of-options",
                    &range,
                    "--",
                ],
                None,
            )
            .await?;
        Ok(parse_raw(&out)
            .into_iter()
            .map(|c| (c.path, (c.status != 'D').then_some(c.new_oid)))
            .collect())
    }

    /// Three-way merge of small text files. `None`: conflicts, or not text.
    pub async fn merge_text(
        &self,
        ours: &[u8],
        base: &[u8],
        theirs: &[u8],
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let dir = tempfile::tempdir()?;
        for (name, data) in [("ours", ours), ("base", base), ("theirs", theirs)] {
            tokio::fs::write(dir.path().join(name), data).await?;
        }
        let out = Command::new("git")
            .current_dir(dir.path())
            .args(["merge-file", "-p", "-q", "ours", "base", "theirs"])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await?;
        Ok(out.status.success().then_some(out.stdout))
    }

    pub async fn scratch(&self, project_id: ProjectId) -> anyhow::Result<Scratch> {
        let dir = tempfile::tempdir()?;
        tokio::fs::create_dir(dir.path().join("objects")).await?;
        let alternates =
            tokio::fs::canonicalize(self.bare_path(project_id).join("objects")).await?;
        Ok(Scratch {
            dir,
            alternates: Some(alternates),
        })
    }

    /// For [`Self::edit_tree`] of something that is going to be committed.
    pub fn index(&self) -> anyhow::Result<Scratch> {
        Ok(Scratch {
            dir: tempfile::tempdir()?,
            alternates: None,
        })
    }

    /// Which of `paths` Git would ignore, given these `.gitignore` files.
    pub async fn ignored(
        &self,
        ignore_files: &[(String, Vec<u8>)],
        paths: &[String],
    ) -> anyhow::Result<Vec<String>> {
        if ignore_files.is_empty() || paths.is_empty() {
            return Ok(vec![]);
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for (path, text) in ignore_files {
            let f = root.join(path);
            if let Some(parent) = f.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(f, text).await?;
        }
        let git = || {
            let mut cmd = Command::new("git");
            cmd.arg("-C")
                .arg(root)
                .env("LC_ALL", "C")
                .kill_on_drop(true);
            cmd
        };
        let init = git().args(["init", "--quiet"]).output().await?;
        anyhow::ensure!(init.status.success(), "git init failed");
        // Only what the project says, not this computer.
        let mut child = git()
            .args(["-c", "core.excludesFile=/dev/null", "check-ignore"])
            .args(["-z", "--stdin", "--no-index"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut list = paths.join("\0").into_bytes();
        list.push(0);
        let pipe = child.stdin.take();
        let feed = async move {
            if let Some(mut pipe) = pipe {
                let _ = pipe.write_all(&list).await;
            }
        };
        let (_, out) = tokio::join!(feed, child.wait_with_output());
        let out = out?;
        // 1: none of them.
        anyhow::ensure!(
            matches!(out.status.code(), Some(0 | 1)),
            "git check-ignore failed: {}",
            lossy(&out.stderr).trim()
        );
        Ok(out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(lossy)
            .collect())
    }

    /// Tree of `commit` (`None`: nothing) with `edits` applied. Lives in `scratch`.
    pub async fn edit_tree(
        &self,
        project_id: ProjectId,
        scratch: &Scratch,
        commit: Option<&str>,
        edits: &[TreeEdit],
    ) -> anyhow::Result<String> {
        let s = Some(scratch);
        self.git_raw(
            project_id,
            s,
            &["read-tree", commit.unwrap_or("--empty")],
            None,
        )
        .await?;
        let mut info = Vec::new();
        // Removals first, so that a file can be replaced by a directory.
        for e in edits.iter().filter(|e| e.blob.is_none()) {
            let zero = "0".repeat(commit.map_or(40, str::len));
            info.extend_from_slice(format!("0 {zero}\t{}\0", e.path).as_bytes());
        }
        for e in edits {
            if let Some((mode, oid)) = &e.blob {
                info.extend_from_slice(format!("{mode} {oid}\t{}\0", e.path).as_bytes());
            }
        }
        self.git_raw(
            project_id,
            s,
            &["update-index", "--add", "--replace", "-z", "--index-info"],
            Some(info),
        )
        .await?;
        let out = self.git_raw(project_id, s, &["write-tree"], None).await?;
        Ok(lossy(&out).trim().to_owned())
    }

    /// Changes from `old` (commit or tree; `None`: nothing) to `new`, sorted by path, and
    /// whether files were left out.
    pub async fn diff_trees(
        &self,
        project_id: ProjectId,
        scratch: Option<&Scratch>,
        old: Option<&str>,
        new: &str,
    ) -> anyhow::Result<(Vec<FileDiff>, bool)> {
        let empty;
        let old = match old {
            Some(o) => o,
            None => {
                empty = self
                    .git(project_id, &["hash-object", "-t", "tree", "--stdin"])
                    .await?;
                &empty
            }
        };
        const COMMON: &[&str] = &[
            "-c",
            "core.quotepath=off",
            "-c",
            "core.bigFileThreshold=10m",
            "diff-tree",
            "-r",
            "-M",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short",
        ];
        let raw = self
            .git_raw(
                project_id,
                scratch,
                &[COMMON, &["--raw", "-z", "--no-abbrev", old, new]].concat(),
                None,
            )
            .await?;
        let mut changes = parse_raw(&raw);
        let truncated = changes.len() > MAX_DIFF_FILES;
        changes.truncate(MAX_DIFF_FILES);

        let mut cmd = self.base_cmd(project_id);
        cmd.args(COMMON)
            .args(["--patch", "--unified=3", old, new])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(s) = scratch {
            s.apply(&mut cmd);
        }
        let mut child = cmd.spawn()?;
        let mut reader = BufReader::new(child.stdout.take().expect("piped"));
        let mut files = Vec::with_capacity(changes.len());
        let mut line = Vec::new();
        let mut budget = MAX_DIFF_BYTES;
        // `line` always holds the next unread line.
        reader.read_until(b'\n', &mut line).await?;
        for c in changes {
            let mut p = Patch::default();
            // A changed type (file <-> symlink) is printed as a deletion plus an addition.
            let sections = if c.status == 'T' { 2 } else { 1 };
            for _ in 0..sections {
                if !line.starts_with(b"diff --git ") {
                    break;
                }
                p.in_hunks = false;
                loop {
                    line.clear();
                    if reader.read_until(b'\n', &mut line).await? == 0
                        || line.starts_with(b"diff --git ")
                    {
                        break;
                    }
                    p.push(&line, budget);
                }
            }
            let f = p.finish(c);
            budget -= f.patch.as_ref().map_or(0, String::len).min(budget);
            files.push(f);
        }
        if line.is_empty() {
            let st = child.wait().await?;
            anyhow::ensure!(st.success(), "git diff-tree failed ({st})");
        }
        // Otherwise: enough read; dropping `child` kills it.
        Ok((files, truncated))
    }
}

#[derive(Default)]
struct Patch {
    in_hunks: bool,
    binary: bool,
    too_large: bool,
    added: u32,
    deleted: u32,
    text: Vec<u8>,
}

impl Patch {
    fn push(&mut self, line: &[u8], budget: usize) {
        if !self.in_hunks {
            self.binary |= line.starts_with(b"Binary files ");
            self.in_hunks = line.starts_with(b"@@");
            if !self.in_hunks {
                return;
            }
        }
        match line.first() {
            Some(b'+') => self.added += 1,
            Some(b'-') => self.deleted += 1,
            _ => {}
        }
        if self.too_large || self.text.len() + line.len() > MAX_PATCH.min(budget) {
            self.too_large = true;
            self.text.clear();
        } else {
            self.text.extend_from_slice(line);
        }
    }

    fn finish(self, c: RawChange) -> FileDiff {
        let text = String::from_utf8(self.text);
        let binary = self.binary || text.is_err();
        FileDiff {
            path: c.path,
            old_path: c.old_path,
            status: match c.status {
                'A' => FileStatus::Added,
                'D' => FileStatus::Deleted,
                'R' => FileStatus::Renamed,
                _ => FileStatus::Modified,
            },
            added: self.added,
            deleted: self.deleted,
            binary,
            patch: text.ok().filter(|_| !binary && !self.too_large),
        }
    }
}

#[derive(Debug, PartialEq)]
struct RawChange {
    status: char,
    new_oid: String,
    path: String,
    old_path: Option<String>,
}

/// `:<mode> <mode> <oid> <oid> <status>\0<path>\0[<new path>\0]`…
fn parse_raw(out: &[u8]) -> Vec<RawChange> {
    let mut it = out.split(|b| *b == 0);
    let mut changes = Vec::new();
    while let Some(meta) = it.next() {
        // `git log` separates commits with extra NULs / newlines.
        let meta = lossy(meta);
        let Some(meta) = meta.trim_start().strip_prefix(':') else {
            continue;
        };
        let f: Vec<&str> = meta.split(' ').collect();
        let (Some(oid), Some(status)) = (f.get(3), f.get(4).and_then(|s| s.chars().next())) else {
            continue;
        };
        let Some(first) = it.next() else { break };
        let (path, old_path) = if matches!(status, 'R' | 'C') {
            (it.next().unwrap_or_default(), Some(lossy(first)))
        } else {
            (first, None)
        };
        changes.push(RawChange {
            status,
            new_oid: (*oid).to_owned(),
            path: lossy(path),
            old_path,
        });
    }
    changes
}
