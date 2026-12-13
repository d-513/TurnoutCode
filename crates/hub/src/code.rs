//! Code browser: files, commits and diffs of a branch, including uncommitted work.
//! HTTP handlers are in [`crate::api::code`], Git plumbing in [`crate::git::browse`].
//!
//! # What "local" shows
//!
//! The Hub's branch tip (`refs/heads/<b>`) plus the newest CAS snapshot. A snapshot is the
//! node's `git status` relative to the `HEAD` it had (`base_commit`), and the tip may have
//! moved since:
//!
//! * **The node committed.** Nodes push *before* they upload the matching snapshot (and that
//!   upload can fail), so for a while the newest snapshot predates the newest commit.
//! * **The Hub moved the branch** (merged into it, fast-forwarded it from origin) while the
//!   worktree stayed behind. Everything in the snapshot is still uncommitted there.
//!
//! The mirror's reflog tells these apart (`push` entries are nodes). For each path in the
//! snapshot, with its content at the base, in the snapshot and at the tip:
//!
//! 1. Snapshot = tip: not a change (committed, or only its mode changed).
//! 2. A node pushed commits on top of the base, and they change this path: the commit is
//!    newer than the snapshot, so the tip wins.
//! 3. A commit between base and tip introduced exactly this content: it was committed and
//!    then changed again, so the tip wins.
//! 4. The tip has the path as it was at the base: uncommitted; the snapshot's version.
//! 5. Both changed it, which after rule 2 means the Hub brought in the other side:
//!    uncommitted; a three-way merge, so that the other side's changes don't look reverted.
//!    If they overlap, the snapshot's version.
//!
//! If the base isn't in the mirror, only rule 1 applies and everything else is uncommitted:
//! showing too much beats hiding work that exists nowhere else.
//!
//! `env_files` are listed (`change: env`) but their contents never leave the vault through
//! this module, and they don't count as uncommitted work.

use crate::{
    db,
    error::{ApiErr, ApiResult},
    git::browse::{MAX_DIFF_BLOB, MAX_DIFF_FILES, MODE_SUBMODULE, Tree, TreeEdit, TreeEntry},
    scheduler::ops::validate_branch,
    state::AppState,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};
use tokio::io::AsyncReadExt;
use turnout_protocol::{
    api::{
        CodeDiff, CodeEntry, CodeFile, CodeQuery, CodeTree, CodeVersion, CommitInfo, FileDiff,
        FileStatus, UncommittedInfo,
    },
    cas::{BlobHash, CasManifest},
    ids::ProjectId,
    model::{CasSnapshotMeta, NodeStatus},
};

pub const MAX_ENTRIES: usize = 50_000;
pub const MAX_TEXT: u64 = 1024 * 1024;
const DEFAULT_COMMITS: u32 = 50;
const MAX_COMMITS: u32 = 200;

/// What a [`CodeQuery`] points at.
struct Target {
    commit: Option<String>,
    branch: Option<String>,
    version: CodeVersion,
    /// Newest snapshot; only for the `local` version of a branch.
    snapshot: Option<(CasSnapshotMeta, CasManifest)>,
}

enum Content {
    Vault(BlobHash),
    /// Result of a three-way merge (rule 5).
    Merged(Vec<u8>),
    Gone,
}

struct Change {
    status: FileStatus,
    /// `None`: the vault lost the blob.
    size: Option<i64>,
    content: Content,
}

/// Uncommitted changes relative to the tip.
type Overlay = BTreeMap<String, Change>;

fn check_path(p: &str) -> ApiResult<()> {
    let bad = p.contains('\0')
        || p.split('/')
            .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"));
    if bad {
        return Err(ApiErr::BadRequest(format!("invalid path {p:?}")));
    }
    Ok(())
}

async fn resolve(state: &AppState, p: ProjectId, q: &CodeQuery) -> ApiResult<Target> {
    let branch = q.branch.clone().filter(|b| !b.is_empty());
    if let Some(b) = &branch {
        validate_branch(b)?;
    }
    if let Some(c) = q.commit.as_deref().filter(|c| !c.is_empty()) {
        if c.len() < 4 || c.len() > 64 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiErr::BadRequest(format!("invalid commit {c:?}")));
        }
        let sha = state
            .repos
            .reachable_commit(p, &c.to_ascii_lowercase())
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("commit {c}")))?;
        return Ok(Target {
            commit: Some(sha),
            branch,
            version: CodeVersion::Local,
            snapshot: None,
        });
    }
    let Some(b) = branch else {
        return Err(ApiErr::BadRequest("branch or commit is required".into()));
    };
    // Snapshot before tip: nodes push first, so the tip read here is never older than the
    // commit the snapshot is based on.
    let snapshot = match q.version {
        CodeVersion::Local => db::leases::latest_snapshot(&state.db, p, &b).await?,
        CodeVersion::Origin => None,
    };
    let commit = match q.version {
        // Nothing started on it yet: what it would start from.
        CodeVersion::Local => state.repos.tip(p, &b).await?,
        CodeVersion::Origin => {
            let r = format!("refs/remotes/origin/{b}");
            state.repos.rev_parse(p, &r).await?
        }
    };
    Ok(Target {
        commit,
        branch: Some(b),
        version: q.version,
        snapshot,
    })
}

async fn vault_size(state: &AppState, h: &BlobHash) -> Option<i64> {
    let m = tokio::fs::metadata(state.vault.blob_path(h)).await.ok()?;
    i64::try_from(m.len()).ok()
}

/// Apply the module's rules. `tree` is the tip's (it may be limited to `only`, like the
/// result).
async fn overlay(
    state: &AppState,
    p: ProjectId,
    t: &Target,
    tree: &Tree,
    only: Option<&str>,
) -> ApiResult<Overlay> {
    let Some((_, m)) = &t.snapshot else {
        return Ok(Overlay::new());
    };
    let repos = &state.repos;
    let wanted = |path: &str| only.is_none_or(|o| o == path);
    let files: Vec<(&String, &BlobHash)> = m.files.iter().filter(|(f, _)| wanted(f)).collect();
    let deleted: Vec<&String> = m
        .deleted
        .iter()
        .filter(|f| wanted(f) && !m.files.contains_key(*f))
        .collect();
    if files.is_empty() && deleted.is_empty() {
        return Ok(Overlay::new());
    }

    // Where the snapshot's base and the tip differ. `base` is `None` for an unborn `HEAD`.
    let moved = match &t.commit {
        Some(tip) if m.base_commit.is_empty() => Some((None, tip)),
        Some(tip) if m.base_commit != *tip => repos
            .rev_parse(p, &m.base_commit)
            .await?
            .filter(|b| b != tip)
            .map(|b| (Some(b), tip)),
        _ => None,
    };

    // Git ids of the snapshot's files, where they can matter.
    let mut sizes: HashMap<&BlobHash, i64> = HashMap::new();
    let mut to_hash: Vec<&BlobHash> = Vec::new();
    for (path, h) in &files {
        if let Some(size) = vault_size(state, h).await {
            sizes.insert(h, size);
            if moved.is_some() || tree.get(*path).is_some_and(|e| e.size == Some(size)) {
                to_hash.push(h);
            }
        }
    }
    to_hash.sort();
    to_hash.dedup();
    let paths: Vec<PathBuf> = to_hash.iter().map(|h| state.vault.blob_path(h)).collect();
    let oids: HashMap<&BlobHash, String> = to_hash
        .into_iter()
        .zip(repos.hash_files(p, None, &paths).await?)
        .collect();

    // (path, vault blob or deleted, git id if known)
    let all = files
        .into_iter()
        .map(|(f, h)| (f, Some(h), oids.get(h)))
        .chain(deleted.into_iter().map(|f| (f, None, None)));
    let mut left = Vec::new();
    for (path, blob, oid) in all {
        let at_tip = tree.get(path).map(|e| &e.oid);
        // Unknown ids are of files that are certainly different.
        let same = oid == at_tip && (oid.is_some() || blob.is_none());
        if !same {
            left.push((path, blob, oid)); // rule 1
        }
    }

    let mut out = Overlay::new();
    let mut base_tree = Tree::new();
    let mut merge = false;
    if let Some((base, tip)) = &moved
        && !left.is_empty()
    {
        let base = base.as_deref();
        if let Some(b) = base {
            base_tree = repos.ls_tree(p, b, only).await?;
        }
        merge = true;
        if let Some(pushed) = repos
            .last_pushed(p, t.branch.as_deref().unwrap_or_default())
            .await?
            && base != Some(pushed.as_str())
            && repos.is_ancestor(p, &pushed, tip).await?
            && (base.is_none()
                || repos
                    .is_ancestor(p, base.unwrap_or_default(), &pushed)
                    .await?)
        {
            let pushed = repos.ls_tree(p, &pushed, only).await?;
            let oid = |t: &Tree, f: &String| t.get(f).map(|e| e.oid.clone());
            left.retain(|(f, ..)| oid(&pushed, f) == oid(&base_tree, f)); // rule 2
        }
        if !left.is_empty() {
            let seen = repos.introduced(p, base, tip).await?;
            left.retain(|(f, blob, oid)| {
                let known = blob.is_none() || oid.is_some();
                !(known && seen.contains(&((*f).clone(), oid.cloned()))) // rule 3
            });
        }
    }
    for (path, blob, _) in left {
        let tip = tree.get(path);
        let Some(h) = blob else {
            out.insert(
                path.clone(),
                Change {
                    status: FileStatus::Deleted,
                    size: tip.and_then(|e| e.size),
                    content: Content::Gone,
                },
            );
            continue;
        };
        let mut change = Change {
            status: if tip.is_some() {
                FileStatus::Modified
            } else {
                FileStatus::Added
            },
            size: sizes.get(h).copied(),
            content: Content::Vault(h.clone()),
        };
        if merge
            && let (Some(base), Some(tip)) = (base_tree.get(path), tip)
            && base.oid != tip.oid
            && let Some(merged) = merge_file(state, p, tip, base, h).await?
        {
            // Rule 5. The other side may already contain the change.
            match merged {
                None => continue,
                Some(text) => {
                    change.size = i64::try_from(text.len()).ok();
                    change.content = Content::Merged(text);
                }
            }
        }
        out.insert(path.clone(), change);
    }
    Ok(out)
}

/// `None`: can't be merged cleanly. `Some(None)`: the result is what the tip has.
async fn merge_file(
    state: &AppState,
    p: ProjectId,
    tip: &TreeEntry,
    base: &TreeEntry,
    mine: &BlobHash,
) -> ApiResult<Option<Option<Vec<u8>>>> {
    let small = |s: Option<i64>| s.is_some_and(|s| s as u64 <= MAX_TEXT);
    if !small(tip.size) || !small(base.size) || !small(vault_size(state, mine).await) {
        return Ok(None);
    }
    let ours = state.repos.read_blob(p, &tip.oid).await?;
    let base = state.repos.read_blob(p, &base.oid).await?;
    let mine = state.vault.read_bytes(mine).await.map_err(internal)?;
    let merged = state.repos.merge_text(&ours, &base, &mine).await?;
    Ok(merged.map(|m| (m != ours).then_some(m)))
}

fn internal(e: turnout_cas::CasError) -> ApiErr {
    ApiErr::Internal(e.into())
}

/// One commit with `on_origin` filled in.
async fn commit_info(state: &AppState, p: ProjectId, t: &Target) -> ApiResult<Option<CommitInfo>> {
    let Some(sha) = &t.commit else {
        return Ok(None);
    };
    let Some(mut c) = state.repos.log(p, sha, 0, 1).await?.pop() else {
        return Ok(None);
    };
    c.on_origin = t.version == CodeVersion::Origin
        || state
            .repos
            .not_on_origin(p, sha, t.branch.as_deref(), Some(1))
            .await?
            .is_empty();
    Ok(Some(c))
}

async fn tip_tree(
    state: &AppState,
    p: ProjectId,
    t: &Target,
    only: Option<&str>,
) -> ApiResult<Tree> {
    Ok(match &t.commit {
        Some(c) => state.repos.ls_tree(p, c, only).await?,
        None => Tree::new(),
    })
}

/// How many files of `branch` are not committed (what the Code page counts).
pub async fn uncommitted_files(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<u32> {
    let q = CodeQuery {
        branch: Some(branch.to_owned()),
        ..Default::default()
    };
    let t = resolve(state, p, &q).await?;
    if t.snapshot
        .as_ref()
        .is_none_or(|(_, m)| m.files.is_empty() && m.deleted.is_empty())
    {
        return Ok(0);
    }
    let tree = tip_tree(state, p, &t, None).await?;
    Ok(overlay(state, p, &t, &tree, None).await?.len() as u32)
}

/// `GET code/files`.
pub async fn tree(state: &AppState, p: ProjectId, q: &CodeQuery) -> ApiResult<CodeTree> {
    let t = resolve(state, p, q).await?;
    let files = tip_tree(state, p, &t, None).await?;
    let changes = overlay(state, p, &t, &files, None).await?;

    let uncommitted = match &t.snapshot {
        Some((meta, _)) if !changes.is_empty() => {
            let node = match meta.created_by_node {
                Some(id) => db::nodes::get(&state.db, id).await?,
                None => None,
            };
            Some(UncommittedInfo {
                files: changes.len() as u32,
                node_online: node
                    .as_ref()
                    .is_some_and(|n| matches!(n.status, NodeStatus::Online | NodeStatus::Draining)),
                node_name: node.map(|n| n.name),
                synced_at: meta.created_at,
            })
        }
        _ => None,
    };

    let mut entries: BTreeMap<String, CodeEntry> = BTreeMap::new();
    let mut add = |path: String, size, change| {
        entries.insert(path.clone(), CodeEntry { path, size, change });
    };
    // Changes first, so that cutting off never hides them.
    let mut room = MAX_ENTRIES;
    let mut truncated = false;
    let mut take = || {
        truncated |= room == 0;
        let ok = room > 0;
        room = room.saturating_sub(1);
        ok
    };
    for (path, c) in &changes {
        if take() {
            add(path.clone(), c.size, Some(c.status));
        }
    }
    if let Some((_, m)) = &t.snapshot {
        for (path, h) in &m.env_files {
            if !changes.contains_key(path) && take() {
                add(
                    path.clone(),
                    vault_size(state, h).await,
                    Some(FileStatus::Env),
                );
            }
        }
    }
    let is_env = |path: &str| {
        t.snapshot
            .as_ref()
            .is_some_and(|(_, m)| m.env_files.contains_key(path))
    };
    for (path, e) in files {
        if changes.contains_key(&path) || is_env(&path) {
            continue;
        }
        if !take() {
            break;
        }
        add(path, e.size, None);
    }

    let (mut has_origin, mut ahead, mut behind) = (false, 0, 0);
    if let Some(b) = &t.branch {
        has_origin = state
            .repos
            .rev_parse(p, &format!("refs/remotes/origin/{b}"))
            .await?
            .is_some();
        let (be, ah) = state.repos.behind_ahead(p, b).await?;
        (ahead, behind) = (ah as u32, be as u32);
    }
    Ok(CodeTree {
        commit: commit_info(state, p, &t).await?,
        entries: entries.into_values().collect(),
        truncated,
        uncommitted,
        has_origin,
        ahead,
        behind,
    })
}

/// `GET code/file`.
pub async fn file(state: &AppState, p: ProjectId, q: &CodeQuery) -> ApiResult<CodeFile> {
    let path = q
        .path
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::BadRequest("path is required".into()))?;
    check_path(&path)?;
    let t = resolve(state, p, q).await?;
    let mut out = CodeFile {
        path: path.clone(),
        size: 0,
        text: None,
        binary: false,
        too_large: false,
        change: None,
    };
    if let Some((_, m)) = &t.snapshot
        && let Some(h) = m.env_files.get(&path)
    {
        out.size = vault_size(state, h).await.unwrap_or_default();
        out.change = Some(FileStatus::Env);
        return Ok(out);
    }
    let files = tip_tree(state, p, &t, Some(&path)).await?;
    let change = overlay(state, p, &t, &files, Some(&path))
        .await?
        .remove(&path);
    out.change = change.as_ref().map(|c| c.status);
    let bytes = match change.map(|c| c.content) {
        Some(Content::Merged(text)) => {
            out.size = text.len() as i64;
            text
        }
        Some(Content::Vault(h)) => {
            out.size = vault_size(state, &h).await.ok_or_else(|| {
                ApiErr::NotFound(format!("the contents of {path} are not on the Hub"))
            })?;
            if out.size as u64 > MAX_TEXT {
                out.too_large = true;
                return Ok(out);
            }
            state.vault.read_bytes(&h).await.map_err(internal)?
        }
        // Unchanged, or deleted: what the commit has.
        Some(Content::Gone) | None => {
            let e = files
                .get(&path)
                .ok_or_else(|| ApiErr::NotFound(format!("file {path}")))?;
            if e.mode == MODE_SUBMODULE {
                out.text = Some(format!("Subproject commit {}\n", e.oid));
                return Ok(out);
            }
            out.size = e.size.unwrap_or_default();
            if out.size as u64 > MAX_TEXT {
                out.too_large = true;
                return Ok(out);
            }
            state.repos.read_blob(p, &e.oid).await?
        }
    };
    if bytes.contains(&0) {
        out.binary = true;
    } else {
        out.text = String::from_utf8(bytes).ok();
        out.binary = out.text.is_none();
    }
    Ok(out)
}

/// `GET code/commits`.
pub async fn commits(state: &AppState, p: ProjectId, q: &CodeQuery) -> ApiResult<Vec<CommitInfo>> {
    let t = resolve(state, p, q).await?;
    let Some(tip) = &t.commit else {
        return Ok(vec![]);
    };
    let limit = q.limit.unwrap_or(DEFAULT_COMMITS).clamp(1, MAX_COMMITS);
    let mut list = state.repos.log(p, tip, q.skip.unwrap_or(0), limit).await?;
    let missing = if t.version == CodeVersion::Origin {
        Default::default()
    } else {
        state
            .repos
            .not_on_origin(p, tip, t.branch.as_deref(), None)
            .await?
    };
    for c in &mut list {
        c.on_origin = !missing.contains(&c.sha);
    }
    Ok(list)
}

/// `GET code/diff`: a commit against its first parent, or the uncommitted work of a branch.
pub async fn diff(state: &AppState, p: ProjectId, q: &CodeQuery) -> ApiResult<CodeDiff> {
    let t = resolve(state, p, q).await?;
    if q.commit.as_deref().is_some_and(|c| !c.is_empty()) {
        let commit = commit_info(state, p, &t)
            .await?
            .ok_or_else(|| ApiErr::NotFound("commit".into()))?;
        let (files, truncated) = state
            .repos
            .diff_trees(
                p,
                None,
                commit.parents.first().map(String::as_str),
                &commit.sha,
            )
            .await?;
        return Ok(CodeDiff {
            commit: Some(commit),
            files,
            truncated,
        });
    }
    let tree = tip_tree(state, p, &t, None).await?;
    let changes = overlay(state, p, &t, &tree, None).await?;
    let (files, truncated) = uncommitted_diff(state, p, &t, &tree, changes).await?;
    Ok(CodeDiff {
        commit: None,
        files,
        truncated,
    })
}

async fn uncommitted_diff(
    state: &AppState,
    p: ProjectId,
    t: &Target,
    tree: &Tree,
    changes: Overlay,
) -> ApiResult<(Vec<FileDiff>, bool)> {
    if changes.is_empty() {
        return Ok((vec![], false));
    }
    let truncated = changes.len() > MAX_DIFF_FILES;
    let repos = &state.repos;
    let scratch = repos.scratch(p).await?;
    let mut undiffable = Vec::new();
    let mut edits = Vec::new();
    let mut sources = Vec::new(); // (path, file to take it from)
    for (i, (path, c)) in changes.into_iter().take(MAX_DIFF_FILES).enumerate() {
        let source = match c.content {
            Content::Gone => {
                edits.push(TreeEdit { path, blob: None });
                continue;
            }
            Content::Vault(h) => state.vault.blob_path(&h),
            Content::Merged(text) => {
                let f = scratch.path().join(format!("merged-{i}"));
                tokio::fs::write(&f, text)
                    .await
                    .map_err(anyhow::Error::from)?;
                f
            }
        };
        if c.size.is_none_or(|s| s as u64 > MAX_DIFF_BLOB) {
            undiffable.push(FileDiff {
                binary: looks_binary(&source).await,
                path,
                old_path: None,
                status: c.status,
                added: 0,
                deleted: 0,
                patch: None,
            });
        } else {
            sources.push((path, source));
        }
    }
    let (paths, sources): (Vec<String>, Vec<PathBuf>) = sources.into_iter().unzip();
    let oids = repos.hash_files(p, Some(&scratch), &sources).await?;
    for (path, oid) in paths.into_iter().zip(oids) {
        // Snapshots have no modes: keep the committed one.
        let mode = tree
            .get(&path)
            .map(|e| e.mode.clone())
            .filter(|m| m != MODE_SUBMODULE)
            .unwrap_or_else(|| "100644".into());
        edits.push(TreeEdit {
            path,
            blob: Some((mode, oid)),
        });
    }
    let old = t.commit.as_deref();
    let new = repos.edit_tree(p, &scratch, old, &edits).await?;
    let (mut files, _) = repos.diff_trees(p, Some(&scratch), old, &new).await?;
    files.extend(undiffable);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((files, truncated))
}

/// Git's heuristic: a NUL in the first 8000 bytes.
async fn looks_binary(f: &std::path::Path) -> bool {
    let Ok(f) = tokio::fs::File::open(f).await else {
        return false;
    };
    let mut head = Vec::new();
    f.take(8000).read_to_end(&mut head).await.is_ok() && head.contains(&0)
}
