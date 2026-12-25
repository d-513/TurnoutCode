//! Artifacts: one shared folder per project for work that isn't code ([`turnout_protocol::artifacts`]).
//!
//! The Hub keeps the folder as it is now (`db::artifacts`, blobs in the vault), decides per file what a
//! change does ([`decide`]), and sends each new state to the nodes that follow the project (in memory:
//! a node follows with `FollowArtifacts` and is forgotten when it disconnects). A chat that changed
//! something gets a `SessionPayload::Artifact` stop, once per turn and path.

use crate::{
    dashboards::rules::MAX_BACKEND,
    db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use std::collections::{HashMap, HashSet};
use tokio::io::AsyncReadExt;
use turnout_protocol::{
    artifacts::{
        Artifact, ArtifactChange, ArtifactFiles, ArtifactKind, ArtifactList, MAX_FILE_BYTES,
        MAX_PROJECT_BYTES, conflict_path, normalize_path,
    },
    cas::BlobHash,
    events::ServerEvent,
    ids::{BlockId, NodeId, ProjectId},
    model::{Block, IsolationTier, SessionPayload},
    now_ms,
    rpc::HubRequest,
};

/// What is read of a file to tell its kind and title.
const HEAD: u64 = 64 * 1024;
/// How long a view URL works at least; it works up to twice as long, and stays the same meanwhile
/// so that browsers can cache what it serves.
const VIEW_TTL_MS: i64 = 4 * 3600 * 1000;

#[derive(Default)]
pub struct Artifacts {
    /// One change at a time.
    lock: tokio::sync::Mutex<()>,
    followers: std::sync::Mutex<HashMap<ProjectId, HashSet<NodeId>>>,
}

impl Artifacts {
    fn follow(&self, node: NodeId, p: ProjectId) {
        self.followers
            .lock()
            .unwrap()
            .entry(p)
            .or_default()
            .insert(node);
    }

    /// The node disconnected.
    pub fn forget(&self, node: NodeId) {
        for nodes in self.followers.lock().unwrap().values_mut() {
            nodes.remove(&node);
        }
    }

    fn of(&self, p: ProjectId) -> Vec<NodeId> {
        self.followers
            .lock()
            .unwrap()
            .get(&p)
            .map(|n| n.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// What a node's change of one file does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The Hub has that already.
    Same,
    Write,
    Delete,
    /// Somebody changed it meanwhile and the change is a deletion: the newer version stays.
    Keep,
    /// Somebody changed it meanwhile: the Hub keeps its version, this one goes next to it.
    Copy,
}

/// `current`: the Hub's hash of the path.
pub fn decide(current: Option<&BlobHash>, c: &ArtifactChange) -> Decision {
    if c.hash.as_ref() == current {
        Decision::Same
    } else if c.base.as_ref() == current {
        match c.hash {
            Some(_) => Decision::Write,
            None => Decision::Delete,
        }
    } else if c.hash.is_none() {
        Decision::Keep
    } else if current.is_none() {
        // Deleted meanwhile: the edit is newer.
        Decision::Write
    } else {
        Decision::Copy
    }
}

/// Where a version that lost goes: the first free [`conflict_path`], `None` if one of them is that
/// very version already.
pub fn free_copy(
    path: &str,
    from: &str,
    hash: &BlobHash,
    taken: impl Fn(&str) -> Option<BlobHash>,
) -> Option<String> {
    for n in 1.. {
        let from = match n {
            1 => from.to_owned(),
            n => format!("{from} {n}"),
        };
        let copy = conflict_path(path, &from);
        match taken(&copy) {
            None => return Some(copy),
            Some(h) if &h == hash => return None,
            Some(_) => {}
        }
    }
    unreachable!()
}

/// A path that a file can't take, because a file is where its folder would be or it is a folder.
fn in_the_way<'a>(files: impl IntoIterator<Item = &'a String>, path: &str) -> Option<String> {
    let below = format!("{path}/");
    files
        .into_iter()
        .find(|f| f.starts_with(&below) || path.starts_with(&format!("{f}/")))
        .cloned()
}

/// Kind and title of a file from its first bytes.
pub fn describe(path: &str, head: &[u8]) -> (ArtifactKind, Option<String>) {
    let kind = ArtifactKind::of(path, Some(head));
    let text = String::from_utf8_lossy(head);
    let title = match kind {
        ArtifactKind::Plan | ArtifactKind::Markdown => front_matter_title(&text).or_else(|| {
            text.lines()
                .find(|l| l.starts_with('#'))
                .map(|l| l.trim_start_matches('#').trim().to_owned())
        }),
        ArtifactKind::Html => html_title(&text),
        ArtifactKind::Text => front_matter_title(&text),
        _ => None,
    };
    let title = title
        .map(|t| t.chars().take(200).collect::<String>())
        .filter(|t| !t.is_empty());
    (kind, title)
}

fn front_matter_title(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    rest.lines()
        .take_while(|l| l.trim_end() != "---")
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == "title").then(|| v.trim().trim_matches(['"', '\'']).to_owned())
        })
}

fn html_title(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let t = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(t)
}

/// `{project}.{expires}.{mac}`: lets whoever has it read the project's files until `expires`.
pub fn view_token(secret: &str, p: ProjectId, now: i64) -> (String, i64) {
    let expires = (now / VIEW_TTL_MS + 2) * VIEW_TTL_MS;
    (
        format!("{p}.{expires}.{}", view_mac(secret, p, expires)),
        expires,
    )
}

fn view_mac(secret: &str, p: ProjectId, expires: i64) -> String {
    let key = blake3::derive_key("turnout 2026 artifact view urls", secret.as_bytes());
    let mac = blake3::keyed_hash(&key, format!("{p}.{expires}").as_bytes());
    mac.to_hex()[..32].to_owned()
}

/// The project a view token is for, while it works.
pub fn check_view_token(secret: &str, token: &str, now: i64) -> Option<ProjectId> {
    let mut parts = token.splitn(3, '.');
    let p: ProjectId = parts.next()?.parse().ok()?;
    let expires: i64 = parts.next()?.parse().ok()?;
    let mac = parts.next()?;
    (expires > now && crate::crypto::ct_eq(mac, &view_mac(secret, p, expires))).then_some(p)
}

/// Files and version as of one moment: a node ignores states whose version it has seen.
pub async fn list(state: &AppState, p: ProjectId) -> ApiResult<ArtifactList> {
    let mut tx = state.db.begin().await?;
    let version = db::artifacts::version(&mut *tx, p).await?;
    let files = db::artifacts::list(&mut *tx, p).await?;
    tx.commit().await?;
    Ok(ArtifactList {
        version,
        bytes: files.iter().map(|f| f.size).sum(),
        files,
    })
}

async fn state_of(state: &AppState, p: ProjectId) -> ApiResult<(i64, ArtifactFiles)> {
    let l = list(state, p).await?;
    Ok((
        l.version,
        l.files.into_iter().map(|f| (f.path, f.hash)).collect(),
    ))
}

/// A file and what is in it.
pub async fn read(state: &AppState, p: ProjectId, path: &str) -> ApiResult<(Artifact, Vec<u8>)> {
    let path = normalize(path)?;
    let a = db::artifacts::get(&state.db, p, &path)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("{path} in the artifacts")))?;
    let bytes = state
        .vault
        .read_bytes(&a.hash)
        .await
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("reading {path}: {e}")))?;
    Ok((a, bytes))
}

/// Paths of `paths` that the project's folder doesn't have.
pub async fn missing(state: &AppState, p: ProjectId, paths: &[String]) -> ApiResult<Vec<String>> {
    let mut out = Vec::new();
    for path in paths {
        if db::artifacts::get(&state.db, p, path).await?.is_none() {
            out.push(path.clone());
        }
    }
    Ok(out)
}

fn normalize(path: &str) -> ApiResult<String> {
    normalize_path(path)
        .ok_or_else(|| ApiErr::BadRequest(format!("not a path in the artifacts: {path:?}")))
}

async fn head(state: &AppState, hash: &BlobHash) -> anyhow::Result<(i64, Vec<u8>)> {
    let (f, size) = state.vault.open_blob(hash).await?;
    let mut head = Vec::new();
    f.take(HEAD).read_to_end(&mut head).await?;
    Ok((size as i64, head))
}

/// Who changes something.
struct Author {
    block: Option<Block>,
    node: Option<NodeId>,
    /// `node` is one.
    sandbox: bool,
}

/// One accepted change.
enum Op {
    Put(Artifact),
    Delete(String),
}

impl Op {
    fn path(&self) -> &str {
        match self {
            Op::Put(a) => &a.path,
            Op::Delete(p) => p,
        }
    }
}

impl Scheduler {
    fn row(&self, path: String, hash: BlobHash, size: i64, head: &[u8], who: &Author) -> Artifact {
        let (kind, title) = describe(&path, head);
        let now = now_ms();
        Artifact {
            path,
            hash,
            size,
            kind,
            title,
            created_at: now,
            updated_at: now,
            block_id: who.block.as_ref().map(|b| b.id),
            branch: who.block.as_ref().map(|b| b.branch.clone()),
            node_id: who.node,
        }
    }

    /// Store `ops` (the caller holds the lock and checked them), then tell everybody.
    async fn commit_ops(&self, p: ProjectId, ops: Vec<Op>, who: &Author) -> ApiResult<Option<i64>> {
        if ops.is_empty() {
            return Ok(None);
        }
        let mut tx = db::begin_write(&self.state.db).await?;
        for op in &ops {
            match op {
                Op::Put(a) => {
                    let mut a = a.clone();
                    if let Some(old) = db::artifacts::get(&mut *tx, p, &a.path).await? {
                        a.created_at = old.created_at;
                    }
                    if who.sandbox && a.size <= MAX_BACKEND {
                        db::artifacts::add_from_sandbox(&mut *tx, p, &a.hash).await?;
                    }
                    db::artifacts::upsert(&mut *tx, p, &a).await?
                }
                Op::Delete(path) => db::artifacts::delete(&mut *tx, p, path).await?,
            }
        }
        let version = db::artifacts::bump(&mut *tx, p).await?;
        tx.commit().await?;
        let paths: Vec<String> = ops.iter().map(|o| o.path().to_owned()).collect();
        tracing::debug!(project = %p, version, ?paths, "artifacts changed");
        self.state
            .emit_for_project(
                p,
                ServerEvent::ArtifactsChanged {
                    project_id: p,
                    version,
                    paths: paths.clone(),
                },
            )
            .await;
        // Whatever the source: the app, a node, an agent.
        self.dashboards_files_changed(p, &paths).await;
        if let Some(b) = &who.block {
            for op in &ops {
                self.tell_chat(b.id, op.path(), matches!(op, Op::Delete(_)))
                    .await?;
            }
        }
        Ok(Some(version))
    }

    /// Once per turn and path.
    async fn tell_chat(&self, block: BlockId, path: &str, deleted: bool) -> ApiResult<()> {
        let turn = db::events::given(&self.state.db, block).await?;
        if !db::artifacts::told(&self.state.db, block, turn, path).await? {
            let path = path.to_owned();
            self.append_event(block, SessionPayload::Artifact { path, deleted })
                .await?;
        }
        Ok(())
    }

    /// Send the new state to every node that follows the project, but `except` (which has it).
    async fn spread(&self, p: ProjectId, except: Option<NodeId>) -> ApiResult<()> {
        let nodes: Vec<NodeId> = self
            .artifacts
            .of(p)
            .into_iter()
            .filter(|n| Some(*n) != except)
            .collect();
        if nodes.is_empty() {
            return Ok(());
        }
        let (version, files) = state_of(&self.state, p).await?;
        for node in nodes {
            let me = self.clone();
            let req = HubRequest::ArtifactsUpdated {
                project_id: p,
                version,
                files: files.clone(),
            };
            // Never wait for a node while changes wait: it may be sending one.
            tokio::spawn(async move {
                me.best_effort(node, req).await;
            });
        }
        Ok(())
    }

    async fn check_total(&self, p: ProjectId, ops: &[Op]) -> ApiResult<()> {
        let mut sizes: HashMap<String, i64> = db::artifacts::list(&self.state.db, p)
            .await?
            .into_iter()
            .map(|a| (a.path, a.size))
            .collect();
        for op in ops {
            match op {
                Op::Put(a) => sizes.insert(a.path.clone(), a.size),
                Op::Delete(path) => sizes.remove(path),
            };
        }
        let total: i64 = sizes.values().sum();
        if total as u64 > MAX_PROJECT_BYTES {
            return Err(ApiErr::BadRequest(format!(
                "the artifacts of a project may hold {} MB at most",
                MAX_PROJECT_BYTES / 1024 / 1024
            )));
        }
        Ok(())
    }

    /// `PUT …/artifacts/file`: by the user. `base`: the hash the edit started from.
    pub async fn put_artifact(
        &self,
        p: ProjectId,
        path: &str,
        base: Option<BlobHash>,
        bytes: &[u8],
    ) -> ApiResult<Artifact> {
        let path = normalize(path)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(ApiErr::BadRequest(format!(
                "files in the artifacts may have {} MB at most",
                MAX_FILE_BYTES / 1024 / 1024
            )));
        }
        let hash = self
            .state
            .vault
            .put_bytes(bytes)
            .await
            .map_err(|e| ApiErr::Internal(e.into()))?;
        let _one = self.artifacts.lock.lock().await;
        let db = &self.state.db;
        let current = db::artifacts::get(db, p, &path).await?;
        if let Some(base) = &base
            && current.as_ref().map(|c| &c.hash) != Some(base)
        {
            return Err(ApiErr::Stale(format!(
                "{path} was changed meanwhile; load it again"
            )));
        }
        if let Some(c) = current.filter(|c| c.hash == hash) {
            return Ok(c);
        }
        let all: Vec<String> = db::artifacts::list(db, p)
            .await?
            .into_iter()
            .map(|a| a.path)
            .collect();
        if let Some(f) = in_the_way(&all, &path) {
            return Err(ApiErr::Conflict(format!(
                "{path} can't be written next to {f}"
            )));
        }
        let who = Author {
            block: None,
            node: None,
            sandbox: false,
        };
        let head = &bytes[..bytes.len().min(HEAD as usize)];
        let row = self.row(path.clone(), hash, bytes.len() as i64, head, &who);
        let ops = vec![Op::Put(row)];
        self.check_total(p, &ops).await?;
        self.commit_ops(p, ops, &who).await?;
        drop(_one);
        self.spread(p, None).await?;
        db::artifacts::get(db, p, &path)
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("{path} is gone")))
    }

    /// `DELETE …/artifacts/file`: a file, or a folder with everything in it.
    pub async fn delete_artifact(&self, p: ProjectId, path: &str) -> ApiResult<()> {
        let path = normalize(path)?;
        let below = format!("{path}/");
        let _one = self.artifacts.lock.lock().await;
        let ops: Vec<Op> = db::artifacts::list(&self.state.db, p)
            .await?
            .into_iter()
            .filter(|a| a.path == path || a.path.starts_with(&below))
            .map(|a| Op::Delete(a.path))
            .collect();
        if ops.is_empty() {
            return Err(ApiErr::NotFound(format!("{path} in the artifacts")));
        }
        let who = Author {
            block: None,
            node: None,
            sandbox: false,
        };
        self.commit_ops(p, ops, &who).await?;
        drop(_one);
        self.spread(p, None).await
    }

    /// `POST …/artifacts/move`: a file, or a folder with everything in it.
    pub async fn move_artifact(
        &self,
        p: ProjectId,
        from: &str,
        to: &str,
    ) -> ApiResult<ArtifactList> {
        let (from, to) = (normalize(from)?, normalize(to)?);
        if to == from || to.starts_with(&format!("{from}/")) {
            return Err(ApiErr::BadRequest(format!(
                "{from} can't be moved into itself"
            )));
        }
        let below = format!("{from}/");
        let _one = self.artifacts.lock.lock().await;
        let all = db::artifacts::list(&self.state.db, p).await?;
        let moving: Vec<&Artifact> = all
            .iter()
            .filter(|a| a.path == from || a.path.starts_with(&below))
            .collect();
        if moving.is_empty() {
            return Err(ApiErr::NotFound(format!("{from} in the artifacts")));
        }
        let staying: Vec<String> = all
            .iter()
            .filter(|a| a.path != from && !a.path.starts_with(&below))
            .map(|a| a.path.clone())
            .collect();
        let now = now_ms();
        let mut ops = Vec::new();
        let mut puts = Vec::new();
        for a in moving {
            let dest = format!("{to}{}", &a.path[from.len()..]);
            if staying.contains(&dest) {
                return Err(ApiErr::Conflict(format!("{dest} exists already")));
            }
            if let Some(f) = in_the_way(&staying, &dest) {
                return Err(ApiErr::Conflict(format!(
                    "{dest} can't be written next to {f}"
                )));
            }
            ops.push(Op::Delete(a.path.clone()));
            puts.push(Op::Put(Artifact {
                path: dest,
                updated_at: now,
                ..a.clone()
            }));
        }
        ops.extend(puts);
        let who = Author {
            block: None,
            node: None,
            sandbox: false,
        };
        self.commit_ops(p, ops, &who).await?;
        drop(_one);
        self.spread(p, None).await?;
        list(&self.state, p).await
    }

    /// Sandboxes see the artifacts only of projects with a chat there. Whether it is one.
    async fn may_see_artifacts(&self, node: NodeId, p: ProjectId) -> ApiResult<bool> {
        let db = &self.state.db;
        db::projects::get(db, p)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
        let sandbox = db::nodes::get(db, node)
            .await?
            .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed);
        if sandbox && !db::blocks::node_works_on(db, node, p).await? {
            tracing::warn!(%node, project = %p, "refused artifacts: no chat of the project runs there");
            return Err(ApiErr::NotFound(format!(
                "no chat of project {p} runs there"
            )));
        }
        Ok(sandbox)
    }

    /// `DaemonRequest::FollowArtifacts`.
    pub async fn follow_artifacts(
        &self,
        node: NodeId,
        p: ProjectId,
    ) -> ApiResult<(i64, ArtifactFiles)> {
        self.may_see_artifacts(node, p).await?;
        // Changes made from here on reach it.
        let _one = self.artifacts.lock.lock().await;
        self.artifacts.follow(node, p);
        state_of(&self.state, p).await
    }

    /// `DaemonRequest::ArtifactsChanged`: the node's version of some files, decided one by one.
    pub async fn artifacts_from_node(
        &self,
        node: NodeId,
        p: ProjectId,
        block: Option<BlockId>,
        changes: Vec<ArtifactChange>,
    ) -> ApiResult<(i64, ArtifactFiles)> {
        let sandbox = self.may_see_artifacts(node, p).await?;
        let db = &self.state.db;
        let block = match block {
            Some(b) if self.owns_block(node, b).await? => {
                db::blocks::get(db, b).await?.filter(|b| b.project_id == p)
            }
            _ => None,
        };
        let from = match &block {
            Some(b) => b.title.clone(),
            None => db::nodes::get(db, node)
                .await?
                .map_or_else(|| "a node".into(), |n| n.name),
        };
        let who = Author {
            block,
            node: Some(node),
            sandbox,
        };
        let one = self.artifacts.lock.lock().await;
        let mut files: HashMap<String, BlobHash> = db::artifacts::list(db, p)
            .await?
            .into_iter()
            .map(|a| (a.path, a.hash))
            .collect();
        let mut ops = Vec::new();
        for c in changes {
            let Some(path) = normalize_path(&c.path) else {
                tracing::warn!(%node, path = %c.path, "refused an artifact outside the folder");
                continue;
            };
            let c = ArtifactChange { path, ..c };
            let (path, hash) = match decide(files.get(&c.path), &c) {
                Decision::Same | Decision::Keep => continue,
                Decision::Delete => {
                    files.remove(&c.path);
                    ops.push(Op::Delete(c.path));
                    continue;
                }
                Decision::Write => (c.path, c.hash.expect("a write has a hash")),
                Decision::Copy => {
                    let hash = c.hash.expect("a copy has a hash");
                    match free_copy(&c.path, &from, &hash, |f| files.get(f).cloned()) {
                        Some(copy) => (copy, hash),
                        None => continue,
                    }
                }
            };
            if let Some(f) = in_the_way(files.keys(), &path) {
                tracing::warn!(%node, %path, other = %f, "refused an artifact where a folder or file is");
                continue;
            }
            let (size, head) = match head(&self.state, &hash).await {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!(%node, %path, error = %e, "refused an artifact without its blob");
                    continue;
                }
            };
            if size as u64 > MAX_FILE_BYTES {
                tracing::warn!(%node, %path, size, "refused an artifact that is too big");
                continue;
            }
            files.insert(path.clone(), hash.clone());
            ops.push(Op::Put(self.row(path, hash, size, &head, &who)));
        }
        if let Err(e) = self.check_total(p, &ops).await {
            tracing::warn!(%node, project = %p, error = %e, "refused artifacts");
            ops.clear();
        }
        let changed = self.commit_ops(p, ops, &who).await?.is_some();
        drop(one);
        if changed {
            self.spread(p, Some(node)).await?;
        }
        state_of(&self.state, p).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> BlobHash {
        BlobHash::from_bytes(*blake3::hash(s.as_bytes()).as_bytes())
    }

    fn change(hash: Option<&str>, base: Option<&str>) -> ArtifactChange {
        ArtifactChange {
            path: "a.md".into(),
            hash: hash.map(h),
            base: base.map(h),
        }
    }

    #[test]
    fn decisions() {
        use Decision::*;
        let cur = h("1");
        // From the current version.
        assert_eq!(decide(Some(&cur), &change(Some("2"), Some("1"))), Write);
        assert_eq!(decide(Some(&cur), &change(None, Some("1"))), Delete);
        assert_eq!(decide(None, &change(Some("2"), None)), Write);
        // The same, whatever it started from.
        assert_eq!(decide(Some(&cur), &change(Some("1"), Some("0"))), Same);
        assert_eq!(decide(None, &change(None, Some("0"))), Same);
        // Somebody else was faster.
        assert_eq!(decide(Some(&cur), &change(Some("2"), Some("0"))), Copy);
        assert_eq!(decide(Some(&cur), &change(Some("2"), None)), Copy);
        assert_eq!(decide(Some(&cur), &change(None, Some("0"))), Keep);
        // Deleted meanwhile: the edit is newer.
        assert_eq!(decide(None, &change(Some("2"), Some("1"))), Write);
    }

    #[test]
    fn copies_never_overwrite() {
        let taken: HashMap<String, BlobHash> = [
            ("a (from Fix).md".to_owned(), h("x")),
            ("a (from Fix 2).md".to_owned(), h("y")),
        ]
        .into();
        let get = |p: &str| taken.get(p).cloned();
        assert_eq!(
            free_copy("a.md", "Fix", &h("z"), get).as_deref(),
            Some("a (from Fix 3).md")
        );
        assert_eq!(free_copy("a.md", "Fix", &h("y"), get), None);
        assert_eq!(
            free_copy("a.md", "node", &h("y"), get).as_deref(),
            Some("a (from node).md")
        );
    }

    #[test]
    fn files_and_folders_exclude_each_other() {
        let files = ["a/b.md".to_owned(), "c".to_owned()];
        assert_eq!(in_the_way(&files, "a").as_deref(), Some("a/b.md"));
        assert_eq!(in_the_way(&files, "c/d.md").as_deref(), Some("c"));
        assert_eq!(in_the_way(&files, "a/c.md"), None);
        assert_eq!(in_the_way(&files, "ab"), None);
    }

    #[test]
    fn titles() {
        let (k, t) = describe("plans/x.md", b"---\ntitle: \"Login\"\n---\n# Other");
        assert_eq!((k, t.as_deref()), (ArtifactKind::Plan, Some("Login")));
        let (k, t) = describe("notes.md", b"Intro\n\n## Why SQLite \n");
        assert_eq!(
            (k, t.as_deref()),
            (ArtifactKind::Markdown, Some("Why SQLite"))
        );
        let (k, t) = describe("r.html", b"<html><TITLE>Load\n test</TITLE>");
        assert_eq!((k, t.as_deref()), (ArtifactKind::Html, Some("Load test")));
        assert_eq!(describe("x.png", &[0x89, 0x50]).1, None);
    }

    #[test]
    fn view_tokens() {
        let p = ProjectId::new();
        let (t, expires) = view_token("k", p, 1000);
        assert!(expires >= 1000 + VIEW_TTL_MS);
        assert_eq!(check_view_token("k", &t, 1000), Some(p));
        // Stays the same for a while.
        assert_eq!(view_token("k", p, 2000).0, t);
        assert_eq!(check_view_token("k", &t, expires), None);
        assert_eq!(check_view_token("other", &t, 1000), None);
        let forged = format!("{}.{}.{}", ProjectId::new(), expires, &t[t.len() - 32..]);
        assert_eq!(check_view_token("k", &forged, 1000), None);
    }
}
