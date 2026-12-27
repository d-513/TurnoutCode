//! Editing a branch by hand, as far as the Hub itself is concerned. Who may, and for how long, is
//! decided in `scheduler/edit.rs`.
//!
//! If a node has the branch checked out, files are saved and committed there
//! (`HubRequest::{EditBranch, CommitBranch}`). Otherwise there is no folder, only the branch tip
//! and the newest snapshot, and this module does what a node would: [`apply`] makes the next
//! snapshot, [`commit`] a commit. Both start from what the Code page shows ([`crate::code`]), so a
//! snapshot made here always belongs to the current tip. It names no node, hence whichever node
//! gets the branch next puts it into its folder.

use crate::{
    branches,
    code::{self, Content},
    db::{self, edits::EditRow},
    error::{ApiErr, ApiResult},
    git::browse::{MODE_SUBMODULE, Tree, TreeEdit},
    scheduler::refusal,
    state::AppState,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use turnout_protocol::{
    api::{EditSession, FileEdit, SavedFile, UnfinishedKind},
    cas::{BlobHash, CasManifest, FileMode},
    ids::ProjectId,
    model::{BlockStatus, Node, NodeStatus},
    now_ms,
};

const MODE_LINK: &str = "120000";
const MODE_FILE: &str = "100644";
const MODE_EXECUTABLE: &str = "100755";
/// All texts of one save together. It goes to the node as one message.
pub const MAX_SAVE: usize = 8 * 1024 * 1024;
/// Committed files that are renamed here are copied to the vault.
const MAX_MOVE: i64 = 512 * 1024 * 1024;
const COPY_AT_ONCE: i64 = 32 * 1024 * 1024;

fn conflict<T>(m: String) -> ApiResult<T> {
    Err(ApiErr::Conflict(m))
}

pub fn is_up(n: &Node) -> bool {
    matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
}

/// The node that has `branch`, if one does.
pub async fn holder(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<Option<Node>> {
    let lease = db::leases::get(&state.db, p, branch).await?;
    Ok(match lease.and_then(|l| l.holder_node_id) {
        Some(n) => db::nodes::get(&state.db, n).await?,
        None => None,
    })
}

/// The open edit session of a branch.
pub async fn session(
    state: &AppState,
    p: ProjectId,
    branch: &str,
) -> ApiResult<Option<EditSession>> {
    let Some(s) = db::edits::on(&state.db, p, branch).await? else {
        return Ok(None);
    };
    let node = holder(state, p, branch).await?;
    Ok(Some(EditSession {
        id: s.id,
        project_id: p,
        branch: s.branch,
        node_id: node.as_ref().map(|n| n.id),
        node_name: node.map(|n| n.name),
        opened_at: s.opened_at,
    }))
}

/// The chat that is using `branch` right now, in words.
pub async fn in_use(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<Option<String>> {
    let db = &state.db;
    let Some(u) = db::leases::users_of_branch(db, p, branch)
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let Some(b) = db::blocks::get(db, u.block_id).await? else {
        return Ok(None);
    };
    Ok(Some(match b.status {
        _ if b.branch != branch => {
            format!(
                "\"{}\", which is on {}, is using {branch} right now.",
                b.title, b.branch
            )
        }
        BlockStatus::NeedsApproval => format!(
            "\"{}\" is working on {branch} and waits for your answer.",
            b.title
        ),
        _ => format!("\"{}\" is working on {branch}.", b.title),
    }))
}

/// An agent is at work on `branch`, in words. Its turn may be over while the Hub finishes the merge
/// it was made for.
pub async fn working(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<Option<String>> {
    if let Some(why) = in_use(state, p, branch).await? {
        return Ok(Some(why));
    }
    let blocks = db::blocks::list_for_branch(&state.db, p, branch).await?;
    Ok(blocks
        .iter()
        .find(|b| b.status == BlockStatus::Running)
        .map(|b| format!("\"{}\" is working on {branch}.", b.title)))
}

/// Why `branch` can't be edited by hand now, for people.
pub async fn locked(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<Option<String>> {
    if let Some(l) = db::leases::lock_on(&state.db, p, branch).await?
        && let Some(b) = db::blocks::get(&state.db, l.block_id).await?
        && b.branch != branch
    {
        return Ok(Some(format!(
            "\"{}\", which is on {}, is using {branch} right now.",
            b.title, b.branch
        )));
    }
    match holder(state, p, branch).await? {
        Some(n) if !is_up(&n) => Ok(Some(offline(branch, &n))),
        Some(_) => Ok(None),
        None => working(state, p, branch).await,
    }
}

pub fn offline(branch: &str, n: &Node) -> String {
    format!("{branch} is on {}, which is offline.", n.name)
}

/// What can be said about the edits without looking at any file.
pub fn check(edits: &[FileEdit]) -> ApiResult<()> {
    let bad = |m: String| Err(ApiErr::BadRequest(m));
    let mut size = 0;
    for e in edits {
        let (paths, new) = match e {
            FileEdit::Write { path, text, .. } => {
                if text.len() as u64 > code::MAX_TEXT {
                    return bad(format!("{path} is too large to be edited here"));
                }
                if text.contains('\0') {
                    return bad(format!("{path} is not text"));
                }
                size += text.len();
                (vec![path], path)
            }
            FileEdit::Delete { path } => (vec![path], path),
            FileEdit::Rename { from, to } => {
                if from == to || inside(to, from) {
                    return bad(format!("{from} can't be moved to {to}"));
                }
                (vec![from, to], to)
            }
        };
        for p in paths {
            if turnout_cas::hydrate::validate_rel_path(p).is_err() {
                return bad(format!("invalid path {p:?}"));
            }
        }
        if !matches!(e, FileEdit::Delete { .. })
            && (new.len() > 1024 || new.chars().any(char::is_control))
        {
            return bad(format!("{new:?} can't be used as a name"));
        }
    }
    if size > MAX_SAVE {
        return bad("that is too much to save at once".into());
    }
    Ok(())
}

/// `path` is somewhere in the folder `dir`.
fn inside(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// `path` itself and whatever is in it.
fn under<T>(files: &BTreeMap<String, T>, path: &str) -> Vec<String> {
    let dir = format!("{path}/");
    let first = files.contains_key(path).then(|| path.to_owned());
    let rest = files
        .range(dir.clone()..)
        .map(|(f, _)| f)
        .take_while(|f| f.starts_with(&dir))
        .cloned();
    first.into_iter().chain(rest).collect()
}

/// What was written, under the names it has now.
pub fn saved(edits: &[FileEdit]) -> Vec<SavedFile> {
    let mut out: BTreeMap<String, BlobHash> = BTreeMap::new();
    for e in edits {
        match e {
            FileEdit::Write { path, text, .. } => {
                out.insert(path.clone(), turnout_cas::hash_bytes(text.as_bytes()));
            }
            FileEdit::Delete { path } => {
                for f in under(&out, path) {
                    out.remove(&f);
                }
            }
            FileEdit::Rename { from, to } => {
                for f in under(&out, from) {
                    if let Some(h) = out.remove(&f) {
                        out.insert(format!("{to}{}", &f[from.len()..]), h);
                    }
                }
            }
        }
    }
    let file = |(path, hash)| SavedFile { path, hash };
    out.into_iter().map(file).collect()
}

/// One of `edits` was about `path`.
fn touched(edits: &[FileEdit], path: &str) -> bool {
    edits.iter().any(|e| match e {
        FileEdit::Write { path: p, .. } | FileEdit::Delete { path: p } => p == path,
        FileEdit::Rename { from, to } => [from, to].iter().any(|p| *p == path || inside(path, p)),
    })
}

enum Source {
    /// A committed blob: id and size.
    Git(String, i64),
    Vault(BlobHash),
    Text(String),
}

struct File {
    /// Git's.
    mode: String,
    source: Source,
}

impl File {
    fn special(&self) -> bool {
        matches!(self.mode.as_str(), MODE_LINK | MODE_SUBMODULE)
    }
}

/// A branch nobody has checked out, while its files are changed.
struct Draft<'a> {
    state: &'a AppState,
    p: ProjectId,
    files: BTreeMap<String, File>,
    env: BTreeMap<String, BlobHash>,
}

impl Draft<'_> {
    async fn hash(&self, f: &File) -> ApiResult<Option<BlobHash>> {
        Ok(match &f.source {
            Source::Vault(h) => Some(h.clone()),
            Source::Text(t) => Some(turnout_cas::hash_bytes(t.as_bytes())),
            Source::Git(_, size) if *size as u64 > code::MAX_TEXT => None,
            Source::Git(oid, _) => {
                let bytes = self.state.repos.read_blob(self.p, oid).await?;
                Some(turnout_cas::hash_bytes(&bytes))
            }
        })
    }

    /// Nothing but folders above `path`, and it isn't one of the files that are kept secret.
    fn reachable(&self, path: &str) -> ApiResult<()> {
        if self.env.contains_key(path) {
            return conflict(format!(
                "{path} is ignored by Git, so it can't be edited here."
            ));
        }
        for (i, _) in path.match_indices('/') {
            let dir = &path[..i];
            if self.files.contains_key(dir) || self.env.contains_key(dir) {
                return conflict(format!("{dir} is not a folder."));
            }
        }
        Ok(())
    }

    fn plain(&self, files: &[String]) -> ApiResult<()> {
        match files.iter().find(|f| self.files[*f].special()) {
            Some(f) => conflict(format!(
                "{f} is a link or a submodule, which can't be changed here."
            )),
            None => Ok(()),
        }
    }

    /// `false`: the file is not what the edit started from.
    async fn edit(&mut self, e: &FileEdit) -> ApiResult<bool> {
        match e {
            FileEdit::Write { path, text, base } => {
                self.reachable(path)?;
                let there = under(&self.files, path);
                if there.iter().any(|f| f != path) || !under(&self.env, path).is_empty() {
                    return conflict(format!("{path} is a folder."));
                }
                self.plain(&there)?;
                let mut mode = MODE_FILE.to_owned();
                if let Some(f) = self.files.get(path) {
                    let now = self.hash(f).await?;
                    if now == Some(turnout_cas::hash_bytes(text.as_bytes())) {
                        return Ok(true);
                    }
                    if now.is_none() || now != *base {
                        return Ok(false);
                    }
                    mode = f.mode.clone();
                } else if base.is_some() {
                    return Ok(false);
                }
                let source = Source::Text(text.clone());
                self.files.insert(path.clone(), File { mode, source });
            }
            FileEdit::Delete { path } => {
                self.reachable(path)?;
                let gone = under(&self.files, path);
                if gone.is_empty() {
                    return Ok(false);
                }
                self.plain(&gone)?;
                self.files.retain(|f, _| !gone.contains(f));
                self.env.retain(|f, _| !inside(f, path));
            }
            FileEdit::Rename { from, to } => {
                self.reachable(from)?;
                self.reachable(to)?;
                let moved = under(&self.files, from);
                if moved.is_empty() {
                    return Ok(false);
                }
                self.plain(&moved)?;
                if !under(&self.files, to).is_empty() || !under(&self.env, to).is_empty() {
                    return conflict(format!("{to} exists already."));
                }
                let name = |f: &str| format!("{to}{}", &f[from.len()..]);
                for f in moved {
                    if let Some(file) = self.files.remove(&f) {
                        self.files.insert(name(&f), file);
                    }
                }
                for f in under(&self.env, from) {
                    if let Some(h) = self.env.remove(&f) {
                        self.env.insert(name(&f), h);
                    }
                }
            }
        }
        Ok(true)
    }

    /// A node would not carry ignored files along, so they must not get in here either.
    async fn refuse_ignored(&self, new: &[String]) -> ApiResult<()> {
        let mut names = BTreeSet::from([".gitignore".to_owned()]);
        for path in new {
            for (i, _) in path.match_indices('/') {
                names.insert(format!("{}/.gitignore", &path[..i]));
            }
        }
        let mut rules = Vec::new();
        for name in names {
            let Some(f) = self.files.get(&name).filter(|f| !f.special()) else {
                continue;
            };
            let bytes = match &f.source {
                Source::Text(t) => t.clone().into_bytes(),
                Source::Vault(h) => self
                    .state
                    .vault
                    .read_bytes(h)
                    .await
                    .map_err(code::internal)?,
                Source::Git(oid, _) => self.state.repos.read_blob(self.p, oid).await?,
            };
            rules.push((name, bytes));
        }
        match self.state.repos.ignored(&rules, new).await?.first() {
            Some(f) => conflict(format!("{f} is ignored by Git, so it can't be kept here.")),
            None => Ok(()),
        }
    }

    /// Put what isn't there yet into the vault.
    async fn store(&mut self, tree: &Tree) -> ApiResult<()> {
        let mut copy: Vec<(String, String, i64)> = Vec::new();
        for (path, f) in &mut self.files {
            match &f.source {
                Source::Text(t) => {
                    let put = self.state.vault.put_bytes(t.as_bytes()).await;
                    f.source = Source::Vault(put.map_err(code::internal)?);
                }
                Source::Git(oid, size) if tree.get(path).is_none_or(|e| e.oid != *oid) => {
                    copy.push((path.clone(), oid.clone(), *size));
                }
                Source::Git(..) | Source::Vault(_) => {}
            }
        }
        if copy.iter().map(|c| c.2).sum::<i64>() > MAX_MOVE {
            return conflict("That is too much to move while no node has the branch.".into());
        }
        while !copy.is_empty() {
            let mut size = 0;
            let n = copy
                .iter()
                .take_while(|c| {
                    let fits = size < COPY_AT_ONCE;
                    size += c.2;
                    fits
                })
                .count();
            let some: Vec<_> = copy.drain(..n).collect();
            let oids: Vec<String> = some.iter().map(|c| c.1.clone()).collect();
            let blobs = self.state.repos.read_blobs(self.p, &oids).await?;
            for ((path, ..), bytes) in some.into_iter().zip(blobs) {
                let h = self.state.vault.put_bytes(&bytes).await;
                if let Some(f) = self.files.get_mut(&path) {
                    f.source = Source::Vault(h.map_err(code::internal)?);
                }
            }
        }
        Ok(())
    }

    async fn marked(&self, f: &File) -> ApiResult<bool> {
        let bytes = match &f.source {
            Source::Vault(h) => {
                let bytes = self.state.vault.read_bytes(h).await;
                bytes.map_err(code::internal)?
            }
            Source::Text(t) => t.clone().into_bytes(),
            Source::Git(oid, _) => self.state.repos.read_blob(self.p, oid).await?,
        };
        Ok(turnout_cas::unfinished::has_markers(&bytes))
    }

    fn modes(&self, files: &BTreeMap<String, BlobHash>) -> BTreeMap<String, FileMode> {
        let mode = |f: &String| match self.files.get(f)?.mode.as_str() {
            MODE_EXECUTABLE => Some(FileMode::Executable),
            MODE_LINK => Some(FileMode::Symlink),
            _ => None,
        };
        let known = files.keys().filter_map(|f| Some((f.clone(), mode(f)?)));
        known.collect()
    }

    /// Files that differ from `tree`, all in the vault.
    async fn changed(&self, tree: &Tree) -> ApiResult<BTreeMap<String, BlobHash>> {
        let mut out = BTreeMap::new();
        let mut look = Vec::new();
        for (path, f) in &self.files {
            let Source::Vault(h) = &f.source else {
                continue;
            };
            out.insert(path.clone(), h.clone());
            let file = self.state.vault.blob_path(h);
            if let Some(e) = tree.get(path)
                && let Ok(m) = tokio::fs::metadata(&file).await
                && e.size == i64::try_from(m.len()).ok()
                && f.mode == e.mode
            {
                look.push((path, &e.oid, file));
            }
        }
        let blobs: Vec<PathBuf> = look.iter().map(|l| l.2.clone()).collect();
        let oids = self.state.repos.hash_files(self.p, None, &blobs).await?;
        for ((path, at_tip, _), oid) in look.iter().zip(&oids) {
            if *at_tip == oid {
                out.remove(*path); // changed back
            }
        }
        Ok(out)
    }
}

/// Save `edits` on a branch that no node has, as its next snapshot. Returns the files that are not
/// what the edits started from; then nothing is saved.
pub(crate) async fn apply(
    state: &AppState,
    s: &EditRow,
    edits: &[FileEdit],
) -> ApiResult<Vec<String>> {
    let p = s.project_id;
    let (t, tree, changes) = code::working_tree(state, p, &s.branch).await?;
    let going_on = code::going_on(&t).cloned();
    let Some(tip) = t.commit else {
        return Err(ApiErr::NotFound(format!("branch {}", s.branch)));
    };
    let mut m = t.snapshot.map(|(_, m)| m).unwrap_or_else(|| CasManifest {
        branch: s.branch.clone(),
        ..Default::default()
    });
    let before = m.clone();

    let mut draft = Draft {
        state,
        p,
        files: BTreeMap::new(),
        env: std::mem::take(&mut m.env_files),
    };
    for (path, e) in &tree {
        let file = File {
            mode: e.mode.clone(),
            source: Source::Git(e.oid.clone(), e.size.unwrap_or_default()),
        };
        draft.files.insert(path.clone(), file);
    }
    for (path, c) in changes {
        let hash = match c.content {
            Content::Gone => {
                draft.files.remove(&path);
                continue;
            }
            Content::Vault(h) => h,
            Content::Merged(text) => state.vault.put_bytes(&text).await.map_err(code::internal)?,
        };
        let mode = code::mode_in(&m, &path).to_owned();
        let source = Source::Vault(hash);
        draft.files.insert(path, File { mode, source });
    }

    let known: BTreeSet<String> = draft.files.keys().cloned().collect();
    let mut stale: Vec<String> = Vec::new();
    for e in edits {
        match draft.edit(e).await {
            Ok(true) => {}
            Ok(false) => {
                let (FileEdit::Write { path, .. }
                | FileEdit::Delete { path }
                | FileEdit::Rename { from: path, .. }) = e;
                stale.push(path.clone());
            }
            // May only be so because an earlier edit could not be made.
            Err(_) if !stale.is_empty() => break,
            Err(e) => return Err(e),
        }
    }
    if !stale.is_empty() {
        return Ok(stale);
    }
    let new: Vec<String> = draft
        .files
        .keys()
        .filter(|f| !known.contains(*f) && !tree.contains_key(*f))
        .cloned()
        .collect();
    draft.refuse_ignored(&new).await?;
    draft.store(&tree).await?;

    m.base_commit = tip;
    m.unfinished = going_on;
    if let Some(u) = &mut m.unfinished {
        for c in &mut u.conflicts {
            c.added |= match draft.files.get(&c.path) {
                // There is no `git add` here: without the markers it is resolved.
                Some(f) => touched(edits, &c.path) && !draft.marked(f).await?,
                None => known.contains(&c.path),
            };
        }
    }
    m.files = draft.changed(&tree).await?;
    m.modes = draft.modes(&m.files);
    m.deleted = tree
        .keys()
        .filter(|f| !draft.files.contains_key(*f))
        .cloned()
        .collect();
    m.env_files = draft.env;
    if m != before {
        put_snapshot(state, s, m).await?;
    }
    Ok(vec![])
}

/// Make `m` the newest snapshot of the branch, unless it has been taken away from `s`.
pub(crate) async fn put_snapshot(
    state: &AppState,
    s: &EditRow,
    mut m: CasManifest,
) -> ApiResult<()> {
    let now = now_ms();
    let mut tx = db::begin_write(&state.db).await?;
    let lease = db::leases::get(&mut *tx, s.project_id, &s.branch).await?;
    let mut lease = match lease {
        Some(l)
            if l.holder_node_id.is_none() && db::edits::get(&mut *tx, &s.id).await?.is_some() =>
        {
            l
        }
        _ => return Err(ended()),
    };
    m.seq = lease.latest_seq + 1;
    db::leases::insert_snapshot(&mut *tx, s.project_id, lease.lease_epoch, &m, None, now).await?;
    lease.latest_seq = m.seq;
    lease.base_commit = Some(m.base_commit);
    lease.updated_at = now;
    db::leases::save(&mut *tx, &lease).await?;
    tx.commit().await?;
    Ok(())
}

pub fn ended() -> ApiErr {
    ApiErr::NotFound("editing session".into())
}

/// Commit the uncommitted work of a branch that no node has.
pub(crate) async fn commit(state: &AppState, s: &EditRow, message: &str) -> ApiResult<()> {
    let (p, repos) = (s.project_id, &state.repos);
    let (t, _, changes) = code::working_tree(state, p, &s.branch).await?;
    let op = code::unfinished_in(state, p, &t).await?;
    let (Some(tip), Some((_, mut m))) = (t.commit, t.snapshot) else {
        return Ok(());
    };
    let mut merged = vec![];
    let mut message = message.to_owned();
    if let (Some(op), Some(u)) = (&op, &m.unfinished) {
        if op.kind != UnfinishedKind::Merge || !op.conflicts.is_empty() {
            return conflict(refusal(op, &s.branch));
        }
        merged = u.theirs.clone();
        let prepared = u.kept.as_ref().and_then(|k| k.files.get("MERGE_MSG"));
        if let Some(prepared) = prepared.filter(|_| !merged.is_empty()) {
            message = turnout_cas::unfinished::merge_message(prepared, &message);
        }
    }
    if changes.is_empty() && merged.is_empty() {
        return Ok(());
    }
    let scratch = repos.index()?;
    let (mut edits, mut files) = (Vec::new(), Vec::new());
    for (i, (path, c)) in changes.into_iter().enumerate() {
        let file = match c.content {
            Content::Gone => {
                edits.push(TreeEdit { path, blob: None });
                continue;
            }
            Content::Vault(_) if c.size.is_none() => {
                return conflict(format!("The contents of {path} are not on the Hub."));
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
        files.push((path, file));
    }
    let (paths, files): (Vec<String>, Vec<PathBuf>) = files.into_iter().unzip();
    let oids = repos.hash_files(p, Some(&scratch), &files).await?;
    for (path, oid) in paths.into_iter().zip(oids) {
        let mode = code::mode_in(&m, &path).to_owned();
        edits.push(TreeEdit {
            path,
            blob: Some((mode, oid)),
        });
    }
    let new = repos.edit_tree(p, &scratch, Some(&tip), &edits).await?;
    m.base_commit = repos
        .commit(p, &s.branch, &tip, &merged, &new, &message)
        .await
        .map_err(|e| ApiErr::Conflict(format!("committing {} failed: {e:#}", s.branch)))?;
    m.files.clear();
    m.deleted.clear();
    m.modes.clear();
    m.unfinished = None;
    if let Err(e) = put_snapshot(state, s, m).await {
        // The Code page recognizes what has been committed all the same.
        tracing::warn!(branch = %s.branch, error = %e, "snapshot after commit failed");
    }
    if let Err(e) = branches::drop_finished(state, p).await {
        tracing::warn!(project = %p, error = %e, "cleaning up finished merges failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &str, text: &str) -> FileEdit {
        FileEdit::Write {
            path: path.into(),
            text: text.into(),
            base: None,
        }
    }
    fn rename(from: &str, to: &str) -> FileEdit {
        FileEdit::Rename {
            from: from.into(),
            to: to.into(),
        }
    }

    #[test]
    fn edits_are_checked_before_anything_is_touched() {
        check(&[write("a/b.rs", "x"), rename("a", "b"), rename("a.rs", "a")]).unwrap();
        for bad in [
            write("../x", ""),
            write("/etc/passwd", ""),
            write(".git/config", ""),
            write("a//b", ""),
            write("new\nline", ""),
            write("nul", "\0"),
            write("big", &"x".repeat(code::MAX_TEXT as usize + 1)),
            rename("a", "a"),
            rename("a", "a/b"),
            rename("a", "../b"),
            FileEdit::Delete { path: "".into() },
            FileEdit::Delete {
                path: "a/../../b".into(),
            },
        ] {
            assert!(check(std::slice::from_ref(&bad)).is_err(), "{bad:?}");
        }
        let much: Vec<_> = (0..9)
            .map(|i| write(&i.to_string(), &"x".repeat(code::MAX_TEXT as usize)))
            .collect();
        assert!(check(&much).is_err());
    }

    #[test]
    fn saved_files_have_their_final_names() {
        let edits = [
            write("src/a", "1"),
            write("src/b", "2"),
            write("srcs", "3"),
            rename("src", "lib"),
            FileEdit::Delete {
                path: "lib/b".into(),
            },
        ];
        let names: Vec<_> = saved(&edits).into_iter().map(|f| f.path).collect();
        assert_eq!(names, ["lib/a", "srcs"]);
    }
}
