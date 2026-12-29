//! What this computer has, read straight from disk and the local cache, for the desktop app while
//! the Hub can't be reached (IPC op `local`, Tauri command `local_view`). Read-only: nothing here
//! writes to a folder, the index or the cache. OWNER: W4.
//!
//! Answers have the shapes of the Hub's routes (`CodeTree`, `CodeFile`, `CodeDiff`,
//! `LaneCommits`, `ArtifactList`, `SessionEvent`s), so the UI shows them with the same code.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use turnout_protocol::{
    api::{
        CodeDiff, CodeEntry, CodeFile, CodeTree, CommitInfo, FileDiff, FileStatus, GraphCommit,
        LaneCommits, UncommittedInfo,
    },
    artifacts::{Artifact, ArtifactKind, ArtifactList, normalize_path},
    cas::BlobHash,
    ids::{BlockId, NodeId, ProjectId},
    model::{Block, Project},
};

use crate::local_cache::LocalCache;

/// Most files listed, and the largest file shown as text (as the Hub).
const MAX_ENTRIES: usize = 50_000;
const MAX_TEXT: u64 = 1024 * 1024;
const MAX_DIFF_FILES: usize = 300;
const MAX_ARTIFACT: u64 = 64 * 1024 * 1024;
/// Key in `meta` of a project's artifacts folder (`runner/workspace.rs`).
const ARTIFACTS: &str = "artifacts_dir:";
const READ_ONLY: &str = "The Hub can't be reached, so files here can only be read.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum LocalQuery {
    /// → [`LocalOverview`]
    Overview,
    /// → `Vec<SessionEvent>` this node has of the chat.
    Events { block_id: BlockId },
    /// → `CodeTree` of the branch's folder (with what is uncommitted), or of `commit`.
    Tree {
        project_id: ProjectId,
        branch: String,
        #[serde(default)]
        commit: Option<String>,
    },
    /// → `CodeFile`
    File {
        project_id: ProjectId,
        branch: String,
        path: String,
        #[serde(default)]
        commit: Option<String>,
    },
    /// → `CodeDiff`: what is uncommitted in the folder, or what `commit` changed.
    Diff {
        project_id: ProjectId,
        branch: String,
        #[serde(default)]
        commit: Option<String>,
    },
    /// → `Vec<LaneCommits>` of the branches that have a folder here.
    Commits {
        project_id: ProjectId,
        branches: Vec<String>,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// → `ArtifactList` of the artifacts folder on disk.
    Artifacts { project_id: ProjectId },
    /// → [`LocalBytes`]
    ArtifactFile { project_id: ProjectId, path: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalOverview {
    pub node_id: Option<NodeId>,
    pub projects: Vec<LocalProject>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalProject {
    /// As the Hub last said, or made up from the folder when it never did.
    pub project: Project,
    pub branches: Vec<LocalBranch>,
    /// Chats that ran on this computer.
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalBranch {
    pub branch: String,
    pub path: String,
    /// Whether the folder is still there.
    pub exists: bool,
    pub tip: Option<CommitInfo>,
    /// Changed files in the folder.
    pub uncommitted: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalBytes {
    pub base64: String,
    pub mime: String,
}

pub async fn answer(cache: &LocalCache, q: LocalQuery) -> anyhow::Result<serde_json::Value> {
    Ok(match q {
        LocalQuery::Overview => serde_json::to_value(overview(cache).await?)?,
        LocalQuery::Events { block_id } => {
            serde_json::to_value(cache.cached_events(block_id).await?)?
        }
        LocalQuery::Tree {
            project_id,
            branch,
            commit,
        } => {
            let dir = folder(cache, project_id, &branch).await?;
            serde_json::to_value(tree(&dir, commit.as_deref()).await?)?
        }
        LocalQuery::File {
            project_id,
            branch,
            path,
            commit,
        } => {
            let dir = folder(cache, project_id, &branch).await?;
            serde_json::to_value(file(&dir, &path, commit.as_deref()).await?)?
        }
        LocalQuery::Diff {
            project_id,
            branch,
            commit,
        } => {
            let dir = folder(cache, project_id, &branch).await?;
            serde_json::to_value(diff(&dir, commit.as_deref()).await?)?
        }
        LocalQuery::Commits {
            project_id,
            branches,
            limit,
        } => {
            let limit = limit.unwrap_or(80).clamp(1, 1000);
            let mut out = Vec::new();
            for branch in branches {
                if let Ok(dir) = folder(cache, project_id, &branch).await
                    && let Ok(lane) = commits(&dir, &branch, limit).await
                {
                    out.push(lane);
                }
            }
            serde_json::to_value(out)?
        }
        LocalQuery::Artifacts { project_id } => {
            let list = match artifacts_dir(cache, project_id).await? {
                Some(dir) => artifacts(&dir).await?,
                None => ArtifactList {
                    version: 0,
                    files: vec![],
                    bytes: 0,
                },
            };
            serde_json::to_value(list)?
        }
        LocalQuery::ArtifactFile { project_id, path } => {
            let dir = artifacts_dir(cache, project_id)
                .await?
                .context("this computer has no artifacts of that project")?;
            let rel = normalize_path(&path).context("not a path in the artifacts")?;
            let full = inside(&dir, &rel).await?;
            let meta = tokio::fs::symlink_metadata(&full).await?;
            anyhow::ensure!(meta.is_file(), "{rel} is not a file");
            anyhow::ensure!(meta.len() <= MAX_ARTIFACT, "{rel} is too large to show");
            let bytes = tokio::fs::read(&full).await?;
            serde_json::to_value(LocalBytes {
                base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                mime: turnout_protocol::artifacts::mime_type(&rel).to_owned(),
            })?
        }
    })
}

async fn overview(cache: &LocalCache) -> anyhow::Result<LocalOverview> {
    let mut projects: Vec<LocalProject> = cache
        .cached_projects()
        .await?
        .into_iter()
        .map(|project| LocalProject {
            project,
            branches: vec![],
            blocks: vec![],
        })
        .collect();
    fn entry<'a>(
        projects: &'a mut Vec<LocalProject>,
        id: ProjectId,
        near: &str,
    ) -> &'a mut LocalProject {
        if let Some(i) = projects.iter().position(|p| p.project.id == id) {
            return &mut projects[i];
        }
        projects.push(LocalProject {
            project: made_up(id, near),
            branches: vec![],
            blocks: vec![],
        });
        projects.last_mut().expect("just pushed")
    }
    for w in cache.workspaces().await? {
        let dir = PathBuf::from(&w.path);
        let exists = tokio::fs::try_exists(dir.join(".git"))
            .await
            .unwrap_or(false);
        let (tip, uncommitted) = if exists {
            (
                tip(&dir).await.ok(),
                changed(&dir).await.map(|c| c.len() as u32).unwrap_or(0),
            )
        } else {
            (None, 0)
        };
        entry(&mut projects, w.project_id, &w.path)
            .branches
            .push(LocalBranch {
                branch: w.branch,
                path: w.path,
                exists,
                tip,
                uncommitted,
            });
    }
    for b in cache.cached_blocks().await? {
        entry(&mut projects, b.project_id, &b.branch).blocks.push(b);
    }
    for p in &mut projects {
        p.branches.sort_by(|a, b| a.branch.cmp(&b.branch));
        p.blocks.sort_by_key(|b| b.created_at);
    }
    projects.sort_by(|a, b| a.project.name.cmp(&b.project.name));
    Ok(LocalOverview {
        node_id: cache.node_id().await?,
        projects,
    })
}

/// A project the Hub never described to this node (only folders and chats are known): named
/// after its folder, `<repo>-turnout/<branch>`.
fn made_up(id: ProjectId, near: &str) -> Project {
    let parent = Path::new(near)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = parent
        .strip_suffix("-turnout")
        .unwrap_or(&parent)
        .to_owned();
    Project {
        id,
        name: if name.is_empty() {
            "Project".into()
        } else {
            name
        },
        bare_repo_path: String::new(),
        origin_url: None,
        forge: None,
        repo: None,
        default_branch: "main".into(),
        default_use_browser: true,
        default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
        created_at: 0,
    }
}

async fn folder(cache: &LocalCache, project: ProjectId, branch: &str) -> anyhow::Result<PathBuf> {
    let w = cache
        .workspace(project, branch)
        .await?
        .with_context(|| format!("this computer has no folder of {branch}"))?;
    let dir = PathBuf::from(w.path);
    anyhow::ensure!(
        tokio::fs::try_exists(dir.join(".git"))
            .await
            .unwrap_or(false),
        "the folder of {branch} is gone"
    );
    Ok(dir)
}

/// Where this computer keeps the project's artifacts; `None` when it has none (an unknown project).
pub async fn artifacts_dir(
    cache: &LocalCache,
    project: ProjectId,
) -> anyhow::Result<Option<PathBuf>> {
    Ok(cache
        .meta_get(&format!("{ARTIFACTS}{project}"))
        .await?
        .map(PathBuf::from))
}

/// `dir/rel`, refused when a link on the way leads out of `dir`. A path that doesn't exist (a
/// deleted file) is allowed: there is nothing to read there.
async fn inside(dir: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let full = dir.join(rel);
    let Ok(real) = tokio::fs::canonicalize(&full).await else {
        return Ok(full);
    };
    let root = tokio::fs::canonicalize(dir).await?;
    anyhow::ensure!(real.starts_with(&root), "{rel} leads out of the folder");
    Ok(full)
}

// ------------------------------------------------------------------------------------- git

async fn git_bytes(dir: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        // Reading never takes a lock another git in this folder may want.
        .args(["--no-optional-locks", "-c", "core.quotePath=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .with_context(|| format!("spawning git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

async fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(dir, args).await?).into_owned())
}

/// A SHA or ref the user gave; never an option.
fn revision(commit: &str) -> anyhow::Result<&str> {
    anyhow::ensure!(
        !commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit()),
        "\"{commit}\" is not a commit"
    );
    Ok(commit)
}

const COMMIT_FORMAT: &str = "--format=%H%x1f%s%x1f%an%x1f%ct%x1f%P%x1f%b%x1e";

fn parse_commits(raw: &str) -> Vec<CommitInfo> {
    raw.split('\x1e')
        .filter_map(|rec| {
            let rec = rec.trim_start_matches('\n');
            let mut f = rec.splitn(6, '\x1f');
            let sha = f.next()?.trim().to_owned();
            if sha.is_empty() {
                return None;
            }
            let subject = f.next()?.to_owned();
            let author = f.next()?.to_owned();
            let at = f.next()?.trim().parse::<i64>().unwrap_or(0) * 1000;
            let parents = f
                .next()
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let body = f.next().unwrap_or("").trim().to_owned();
            Some(CommitInfo {
                sha,
                subject,
                body,
                author,
                committed_at: at,
                parents,
                on_origin: false,
            })
        })
        .collect()
}

async fn tip(dir: &Path) -> anyhow::Result<CommitInfo> {
    parse_commits(&git(dir, &["log", "-1", COMMIT_FORMAT, "HEAD"]).await?)
        .into_iter()
        .next()
        .context("no commits")
}

async fn commit_info(dir: &Path, commit: &str) -> anyhow::Result<CommitInfo> {
    parse_commits(&git(dir, &["log", "-1", COMMIT_FORMAT, revision(commit)?, "--"]).await?)
        .into_iter()
        .next()
        .with_context(|| format!("no commit {commit}"))
}

/// `git status` of the folder: path → change (renames under their new name).
async fn changed(dir: &Path) -> anyhow::Result<Vec<(String, FileStatus)>> {
    let raw = git_bytes(
        dir,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )
    .await?;
    Ok(parse_status(&raw))
}

fn parse_status(raw: &[u8]) -> Vec<(String, FileStatus)> {
    let mut out = Vec::new();
    let mut parts = raw.split(|b| *b == 0).filter(|p| !p.is_empty());
    while let Some(rec) = parts.next() {
        if rec.len() < 4 {
            continue;
        }
        let (x, y) = (rec[0], rec[1]);
        let path = String::from_utf8_lossy(&rec[3..]).into_owned();
        let status = match (x, y) {
            (b'?', b'?') | (b'A', _) => FileStatus::Added,
            (b'R', _) | (b'C', _) => {
                parts.next(); // the old name
                FileStatus::Renamed
            }
            (b'D', _) | (_, b'D') => FileStatus::Deleted,
            (b'!', b'!') => continue,
            _ => FileStatus::Modified,
        };
        out.push((path, status));
    }
    out
}

async fn tree(dir: &Path, commit: Option<&str>) -> anyhow::Result<CodeTree> {
    let mut entries = Vec::new();
    let mut truncated = false;
    let (commit_info, uncommitted) = match commit {
        Some(c) => {
            let info = commit_info(dir, c).await?;
            let raw = git_bytes(dir, &["ls-tree", "-r", "-l", "-z", &info.sha]).await?;
            for rec in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let rec = String::from_utf8_lossy(rec);
                let Some((meta, path)) = rec.split_once('\t') else {
                    continue;
                };
                let size = meta.split_whitespace().nth(3).and_then(|s| s.parse().ok());
                if entries.len() >= MAX_ENTRIES {
                    truncated = true;
                    break;
                }
                entries.push(CodeEntry {
                    path: path.to_owned(),
                    size,
                    change: None,
                });
            }
            (Some(info), None)
        }
        None => {
            let changes = changed(dir).await?;
            let raw = git_bytes(
                dir,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
            )
            .await?;
            let mut paths: Vec<String> = raw
                .split(|b| *b == 0)
                .filter(|r| !r.is_empty())
                .map(|r| String::from_utf8_lossy(r).into_owned())
                .collect();
            paths.sort();
            paths.dedup();
            for path in paths {
                if entries.len() >= MAX_ENTRIES {
                    truncated = true;
                    break;
                }
                let change = changes.iter().find(|(p, _)| *p == path).map(|(_, s)| *s);
                let size = tokio::fs::symlink_metadata(dir.join(&path))
                    .await
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len() as i64);
                entries.push(CodeEntry { path, size, change });
            }
            let tip = tip(dir).await.ok();
            let uncommitted = (!changes.is_empty()).then(|| UncommittedInfo {
                files: changes.len() as u32,
                node_name: None,
                node_online: true,
                synced_at: turnout_protocol::now_ms(),
                unfinished: None,
            });
            (tip, uncommitted)
        }
    };
    Ok(CodeTree {
        commit: commit_info,
        entries,
        truncated,
        uncommitted,
        has_origin: false,
        ahead: 0,
        behind: 0,
        editing: None,
        locked: Some(READ_ONLY.into()),
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

async fn file(dir: &Path, path: &str, commit: Option<&str>) -> anyhow::Result<CodeFile> {
    let rel = normalize_path(path).context("not a path in the folder")?;
    let (bytes, size, change) = match commit {
        Some(c) => {
            let spec = format!("{}:{rel}", revision(c)?);
            let size: u64 = git(dir, &["cat-file", "-s", &spec]).await?.trim().parse()?;
            let bytes = if size <= MAX_TEXT {
                Some(git_bytes(dir, &["cat-file", "blob", &spec]).await?)
            } else {
                None
            };
            (bytes, size, None)
        }
        None => {
            // Ignored files (`.env`, build output) are never shown, as on the Hub.
            let ignored = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["check-ignore", "-q", "--", &rel])
                .stdin(std::process::Stdio::null())
                .status()
                .await?
                .success();
            anyhow::ensure!(!ignored, "{rel} is ignored by Git");
            let full = inside(dir, &rel).await?;
            let change = changed(dir)
                .await
                .ok()
                .and_then(|c| c.into_iter().find(|(p, _)| *p == rel).map(|(_, s)| s));
            match tokio::fs::symlink_metadata(&full).await {
                Ok(m) if m.is_file() => {
                    let bytes = if m.len() <= MAX_TEXT {
                        Some(tokio::fs::read(&full).await?)
                    } else {
                        None
                    };
                    (bytes, m.len(), change)
                }
                Ok(_) => bail!("{rel} is not a file"),
                Err(_) => (None, 0, change),
            }
        }
    };
    let binary = bytes.as_deref().is_some_and(is_binary);
    let text = bytes
        .as_deref()
        .filter(|_| !binary)
        .map(|b| String::from_utf8_lossy(b).into_owned());
    Ok(CodeFile {
        path: rel,
        size: size as i64,
        hash: bytes
            .as_deref()
            .filter(|_| !binary)
            .map(|b| BlobHash::from_bytes(*blake3::hash(b).as_bytes())),
        too_large: size > MAX_TEXT,
        text,
        binary,
        change,
    })
}

async fn diff(dir: &Path, commit: Option<&str>) -> anyhow::Result<CodeDiff> {
    let (info, patch) = match commit {
        Some(c) => {
            let info = commit_info(dir, c).await?;
            let patch = git(
                dir,
                &[
                    "show",
                    "--format=",
                    "--no-color",
                    "--no-ext-diff",
                    "-M",
                    "--first-parent",
                    &info.sha,
                ],
            )
            .await?;
            (Some(info), patch)
        }
        None => {
            let base = if tip(dir).await.is_ok() {
                "HEAD"
            } else {
                // No commit yet: everything is new.
                "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
            };
            let patch = git(dir, &["diff", "--no-color", "--no-ext-diff", "-M", base]).await?;
            (None, patch)
        }
    };
    let mut files = parse_patch(&patch);
    if commit.is_none() {
        // Untracked files are not in `git diff`.
        for (path, status) in changed(dir).await? {
            if status != FileStatus::Added || files.iter().any(|f| f.path == path) {
                continue;
            }
            let bytes = tokio::fs::read(dir.join(&path)).await.unwrap_or_default();
            let binary = is_binary(&bytes);
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let patch = (!binary && bytes.len() as u64 <= MAX_TEXT).then(|| {
                let mut p = format!("@@ -0,0 +1,{} @@\n", lines.len());
                for l in &lines {
                    p.push('+');
                    p.push_str(l);
                    p.push('\n');
                }
                p
            });
            files.push(FileDiff {
                path,
                old_path: None,
                status,
                added: if binary { 0 } else { lines.len() as u32 },
                deleted: 0,
                binary,
                patch,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    let truncated = files.len() > MAX_DIFF_FILES;
    files.truncate(MAX_DIFF_FILES);
    Ok(CodeDiff {
        commit: info,
        files,
        truncated,
    })
}

/// `git diff` output → one [`FileDiff`] per file.
fn parse_patch(patch: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = Vec::new();
    let mut hunks: Option<String> = None;
    let finish = |out: &mut Vec<FileDiff>, hunks: &mut Option<String>| {
        if let (Some(f), Some(h)) = (out.last_mut(), hunks.take()) {
            f.patch = Some(h);
        }
    };
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(&mut out, &mut hunks);
            // `a/x b/x`: the new name is the second half (names with spaces come out right
            // because both halves are the same length unless renamed, which says it below).
            let half = rest.len() / 2;
            let path = rest
                .get(half + 1..)
                .and_then(|p| p.strip_prefix("b/"))
                .unwrap_or(rest)
                .to_owned();
            out.push(FileDiff {
                path,
                old_path: None,
                status: FileStatus::Modified,
                added: 0,
                deleted: 0,
                binary: false,
                patch: None,
            });
            continue;
        }
        let Some(f) = out.last_mut() else { continue };
        if let Some(h) = hunks.as_mut() {
            h.push_str(line);
            h.push('\n');
            if line.starts_with('+') {
                f.added += 1;
            } else if line.starts_with('-') {
                f.deleted += 1;
            }
            continue;
        }
        if line.starts_with("@@") {
            hunks = Some(format!("{line}\n"));
        } else if line.starts_with("new file mode") {
            f.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            f.status = FileStatus::Deleted;
        } else if let Some(from) = line.strip_prefix("rename from ") {
            f.status = FileStatus::Renamed;
            f.old_path = Some(from.to_owned());
        } else if let Some(to) = line.strip_prefix("rename to ") {
            f.path = to.to_owned();
        } else if let Some(to) = line.strip_prefix("+++ b/") {
            f.path = to.to_owned();
        } else if line.starts_with("--- a/") && f.status == FileStatus::Deleted {
            f.path = line["--- a/".len()..].to_owned();
        } else if line.starts_with("Binary files ") {
            f.binary = true;
        }
    }
    finish(&mut out, &mut hunks);
    out
}

async fn commits(dir: &Path, branch: &str, limit: u32) -> anyhow::Result<LaneCommits> {
    let raw = git(
        dir,
        &[
            "log",
            "--first-parent",
            &format!("-n{}", limit + 1),
            "--format=%H%x1f%P%x1f%an%x1f%s%x1f%ct%x1e",
            "HEAD",
        ],
    )
    .await?;
    let mut commits: Vec<GraphCommit> = raw
        .split('\x1e')
        .filter_map(|rec| {
            let mut f = rec.trim_start_matches('\n').splitn(5, '\x1f');
            let sha = f.next()?.trim().to_owned();
            if sha.is_empty() {
                return None;
            }
            Some(GraphCommit {
                sha,
                parents: f.next()?.split_whitespace().map(str::to_owned).collect(),
                author: f.next()?.to_owned(),
                subject: f.next()?.to_owned(),
                at: f.next()?.trim().parse::<i64>().unwrap_or(0) * 1000,
                ci: None,
            })
        })
        .collect();
    let more = commits.len() > limit as usize;
    commits.truncate(limit as usize);
    Ok(LaneCommits {
        branch: branch.to_owned(),
        commits,
        more,
    })
}

// ------------------------------------------------------------------------------- artifacts

async fn artifacts(dir: &Path) -> anyhow::Result<ArtifactList> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        let mut bytes = 0;
        let mut stack = vec![dir.clone()];
        while let Some(at) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&at) else {
                continue;
            };
            for e in read.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                // Temporary files of atomic writes and the OS's own.
                if name.starts_with('.') {
                    continue;
                }
                // Links are not followed: they could lead out of the folder.
                let Ok(kind) = e.file_type() else { continue };
                let path = e.path();
                if kind.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Ok(meta) = e.metadata() else { continue };
                if !kind.is_file() {
                    continue;
                }
                let Some(rel) = path
                    .strip_prefix(&dir)
                    .ok()
                    .and_then(|r| r.to_str())
                    .and_then(normalize_path)
                else {
                    continue;
                };
                let content = std::fs::read(&path).unwrap_or_default();
                let at = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                bytes += meta.len() as i64;
                files.push(Artifact {
                    kind: ArtifactKind::of(&rel, Some(&content[..content.len().min(512)])),
                    hash: BlobHash::from_bytes(*blake3::hash(&content).as_bytes()),
                    path: rel,
                    size: meta.len() as i64,
                    title: None,
                    created_at: at,
                    updated_at: at,
                    block_id: None,
                    branch: None,
                    node_id: None,
                });
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        ArtifactList {
            version: 0,
            files,
            bytes,
        }
    })
    .await
    .context("listing artifacts")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_cache::LocalWorkspace;
    use turnout_protocol::model::WorkspaceKind;

    async fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@t",
            ])
            .args(args)
            .status()
            .await
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn status_and_patch_parsing() {
        let s = parse_status(b" M a.rs\0?? new.txt\0R  b.rs\0old.rs\0 D gone\0");
        assert_eq!(
            s,
            vec![
                ("a.rs".into(), FileStatus::Modified),
                ("new.txt".into(), FileStatus::Added),
                ("b.rs".into(), FileStatus::Renamed),
                ("gone".into(), FileStatus::Deleted),
            ]
        );
        let p = parse_patch(
            "diff --git a/x.rs b/x.rs\nindex 1..2 100644\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1,2 @@\n-a\n+b\n+c\n\
             diff --git a/old b/new\nsimilarity index 90%\nrename from old\nrename to new\n\
             diff --git a/img.png b/img.png\nnew file mode 100644\nBinary files /dev/null and b/img.png differ\n",
        );
        assert_eq!(p.len(), 3);
        assert_eq!((p[0].added, p[0].deleted), (2, 1));
        assert_eq!(p[0].patch.as_deref(), Some("@@ -1 +1,2 @@\n-a\n+b\n+c\n"));
        assert_eq!(p[1].status, FileStatus::Renamed);
        assert_eq!(
            (p[1].path.as_str(), p[1].old_path.as_deref()),
            ("new", Some("old"))
        );
        assert!(p[2].binary && p[2].status == FileStatus::Added);
    }

    #[tokio::test]
    async fn reads_a_branch_folder_and_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("app-turnout").join("main");
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]).await;
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        run(&dir, &["add", "."]).await;
        run(&dir, &["commit", "-q", "-m", "first"]).await;
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1\n").unwrap();

        let cache = LocalCache::in_memory().await.unwrap();
        let project = ProjectId::new();
        cache
            .upsert_workspace(&LocalWorkspace {
                project_id: project,
                branch: "main".into(),
                path: dir.display().to_string(),
                kind: WorkspaceKind::Worktree,
            })
            .await
            .unwrap();
        let arts = tmp.path().join("app-turnout").join(".artifacts");
        std::fs::create_dir_all(arts.join("plans")).unwrap();
        std::fs::write(arts.join("plans/p.md"), "# Plan\n").unwrap();
        cache
            .meta_set(
                &format!("{ARTIFACTS}{project}"),
                &arts.display().to_string(),
            )
            .await
            .unwrap();

        let ask = |q| answer(&cache, q);
        let o: LocalOverview =
            serde_json::from_value(ask(LocalQuery::Overview).await.unwrap()).unwrap();
        assert_eq!(o.projects.len(), 1);
        assert_eq!(o.projects[0].project.name, "app");
        let b = &o.projects[0].branches[0];
        assert_eq!((b.branch.as_str(), b.uncommitted), ("main", 2));
        assert_eq!(b.tip.as_ref().unwrap().subject, "first");

        let t: CodeTree = serde_json::from_value(
            ask(LocalQuery::Tree {
                project_id: project,
                branch: "main".into(),
                commit: None,
            })
            .await
            .unwrap(),
        )
        .unwrap();
        let paths: Vec<_> = t
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e.change))
            .collect();
        assert_eq!(
            paths,
            vec![
                (".gitignore", None),
                ("a.txt", Some(FileStatus::Modified)),
                ("b.txt", Some(FileStatus::Added)),
            ]
        );
        let f: CodeFile = serde_json::from_value(
            ask(LocalQuery::File {
                project_id: project,
                branch: "main".into(),
                path: "a.txt".into(),
                commit: None,
            })
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(f.text.as_deref(), Some("one\ntwo\n"));
        let sha = t.commit.unwrap().sha;
        let old: CodeFile = serde_json::from_value(
            ask(LocalQuery::File {
                project_id: project,
                branch: "main".into(),
                path: "a.txt".into(),
                commit: Some(sha.clone()),
            })
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(old.text.as_deref(), Some("one\n"));
        for path in [".env", "../x", "/etc/passwd"] {
            assert!(
                ask(LocalQuery::File {
                    project_id: project,
                    branch: "main".into(),
                    path: path.into(),
                    commit: None,
                })
                .await
                .is_err(),
                "{path}"
            );
        }
        assert!(
            ask(LocalQuery::File {
                project_id: project,
                branch: "main".into(),
                path: "a.txt".into(),
                commit: Some("--output=/tmp/x".into()),
            })
            .await
            .is_err()
        );

        let d: CodeDiff = serde_json::from_value(
            ask(LocalQuery::Diff {
                project_id: project,
                branch: "main".into(),
                commit: None,
            })
            .await
            .unwrap(),
        )
        .unwrap();
        let summary: Vec<_> = d
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.deleted))
            .collect();
        assert_eq!(summary, vec![("a.txt", 1, 0), ("b.txt", 1, 0)]);

        let lanes: Vec<LaneCommits> = serde_json::from_value(
            ask(LocalQuery::Commits {
                project_id: project,
                branches: vec!["main".into(), "elsewhere".into()],
                limit: None,
            })
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].commits[0].sha, sha);

        let a: ArtifactList = serde_json::from_value(
            ask(LocalQuery::Artifacts {
                project_id: project,
            })
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(a.files.len(), 1);
        assert_eq!(a.files[0].kind, ArtifactKind::Plan);
        let bytes: LocalBytes = serde_json::from_value(
            ask(LocalQuery::ArtifactFile {
                project_id: project,
                path: "plans/p.md".into(),
            })
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(bytes.base64)
                .unwrap(),
            b"# Plan\n"
        );
        assert!(
            ask(LocalQuery::ArtifactFile {
                project_id: project,
                path: "../main/a.txt".into()
            })
            .await
            .is_err()
        );
    }
}
