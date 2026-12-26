//! The artifacts folder of each project on this node ([`turnout_protocol::artifacts`]): next to the
//! branch folders, synced with the Hub.
//!
//! * The Hub's state comes on `FollowArtifacts` (every connection, and whenever a chat starts) and with
//!   every `ArtifactsUpdated`. A file that is as this node last had it from the Hub (`known`, in
//!   `local_cache.db`) is made the Hub's; one that was changed here meanwhile stays and is sent.
//! * The folder is watched; changes go out as `ArtifactsChanged` with what they started from as `base`,
//!   also when they were made while the Hub couldn't be reached. Writing the Hub's state is never sent
//!   back: afterwards the file is what is known.
//! * A change is a chat's when exactly one chat of the project was working here when it was made.

use super::cas_sync::{debounce_loop, download_blob, upload_blob};
use crate::{hub_client::HubLink, local_cache::LocalCache};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_cas::BlobStore;
use turnout_protocol::{
    artifacts::{
        AGENT_NOTE, ArtifactChange, ArtifactFiles, MAX_FILE_BYTES, mime_type, normalize_path,
    },
    cas::BlobHash,
    ids::{BlockId, ProjectId},
    rpc::{DaemonRequest, HubResponse},
};

/// Told to every agent: [`AGENT_NOTE`] about `dir`, the dashboards guide, and (when Code Graph
/// is enabled for this project) the Code Graph guide.
pub fn note(dir: &Path, skill: Option<&Path>, codegraph_skill: Option<&Path>) -> String {
    let mut out = AGENT_NOTE.replace("{dir}", &dir.display().to_string());
    if let Some(skill) = skill {
        out.push_str("\n\n");
        out.push_str(&super::dashboards::skill_line(skill));
    }
    if let Some(cg) = codegraph_skill {
        out.push_str("\n\n");
        out.push_str(&super::codegraph::skill_line(cg));
    }
    out
}

/// Text files embedded in a prompt, at most.
const EMBED_TEXT: u64 = 64 * 1024;
/// Images sent along with a prompt, at most.
const EMBED_IMAGE: u64 = 5 * 1024 * 1024;

/// What a prompt carries for its attachments (paths in the folder `dir`), as far as the agent
/// understands it (`caps`: its `promptCapabilities`): a link to each file, its text or the image if
/// it can take those, and a line naming them for those that read only text.
pub async fn prompt_blocks(
    dir: &Path,
    paths: &[String],
    caps: &serde_json::Value,
) -> (String, Vec<serde_json::Value>) {
    if paths.is_empty() {
        return (String::new(), vec![]);
    }
    let mut line = String::from("\n\nAttached files (in the project's artifacts folder):");
    let mut blocks = Vec::new();
    for rel in paths {
        let abs = dir.join(rel);
        line.push_str(&format!("\n- {}", abs.display()));
        let uri = file_uri(&abs);
        let mime = mime_type(rel).split(';').next().unwrap_or("").to_owned();
        let size = tokio::fs::metadata(&abs).await.map(|m| m.len()).ok();
        let name = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| rel.clone());
        let mut link = serde_json::json!({
            "type": "resource_link", "uri": uri, "name": name, "mimeType": mime,
        });
        if let Some(s) = size {
            link["size"] = s.into();
        }
        blocks.push(link);
        let Some(size) = size else { continue };
        let image = mime.starts_with("image/");
        if image {
            // Only pictures a model takes, shrunk first; the original stays one link away.
            if caps["image"] == true
                && size <= EMBED_IMAGE
                && let Ok(bytes) = tokio::fs::read(&abs).await
            {
                let m = mime.clone();
                let shrunk =
                    tokio::task::spawn_blocking(move || super::media::for_model(&bytes, &m))
                        .await
                        .ok()
                        .flatten();
                if let Some((bytes, mime)) = shrunk {
                    blocks.push(serde_json::json!({
                        "type": "image", "mimeType": mime, "data": base64(&bytes), "uri": uri,
                    }));
                }
            }
        } else if !image && caps["embeddedContext"] == true && size <= EMBED_TEXT {
            let text = tokio::fs::read(&abs)
                .await
                .ok()
                .and_then(|b| String::from_utf8(b).ok());
            if let Some(text) = text {
                blocks.push(serde_json::json!({
                    "type": "resource",
                    "resource": {"uri": uri, "mimeType": mime, "text": text},
                }));
            }
        }
    }
    (line, blocks)
}

fn file_uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Files that are written next to the real one while it is saved.
const TEMP: &str = ".turnout-tmp-";

/// Editors' and browsers' files that are not the user's work.
pub fn ignored(name: &str) -> bool {
    name.starts_with(TEMP)
        || name.starts_with(".#")
        || name.ends_with('~')
        || name == ".DS_Store"
        || name == "4913"
        || [".swp", ".swx", ".swo", ".tmp", ".crdownload", ".part"]
            .iter()
            .any(|e| name.ends_with(e))
}

/// What changed here since the Hub's version was last had.
pub fn changes(
    local: &BTreeMap<String, BlobHash>,
    known: &BTreeMap<String, BlobHash>,
) -> Vec<ArtifactChange> {
    let paths: std::collections::BTreeSet<&String> = local.keys().chain(known.keys()).collect();
    paths
        .into_iter()
        .filter(|p| local.get(*p) != known.get(*p))
        .map(|p| ArtifactChange {
            path: p.clone(),
            hash: local.get(p).cloned(),
            base: known.get(p).cloned(),
        })
        .collect()
}

/// What to do with a path when the Hub's state comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Here it is what the Hub has.
    Same,
    /// Make it the Hub's.
    Take,
    /// Changed here: it stays, and goes to the Hub.
    Mine,
}

/// `adopt`: the Hub decided about this node's version already (kept a newer one, or put this one
/// next to it), so the Hub's is taken even though it was changed here.
pub fn step(
    hub: Option<&BlobHash>,
    known: Option<&BlobHash>,
    local: Option<&BlobHash>,
    adopt: bool,
) -> Step {
    if local == hub {
        Step::Same
    } else if local == known || adopt {
        Step::Take
    } else {
        Step::Mine
    }
}

/// Paths whose version from here the Hub has decided about without taking it: a deletion of
/// something it has a newer version of, or an edit it stored under another name.
pub fn decided(sent: &[ArtifactChange], hub: &ArtifactFiles) -> HashSet<String> {
    sent.iter()
        .filter(|c| hub.get(&c.path) != c.hash.as_ref())
        .filter(|c| match &c.hash {
            None => true,
            Some(h) => hub.iter().any(|(p, x)| x == h && *p != c.path),
        })
        .map(|c| c.path.clone())
        .collect()
}

/// A file found in the folder.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    abs: PathBuf,
    mtime: SystemTime,
    size: u64,
}

/// The folder's files by path, without links, editors' files and what no path may be.
fn walk(dir: &Path) -> BTreeMap<String, Found> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_owned()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(t) = e.file_type() else { continue };
            if t.is_symlink() || ignored(&name) || name == ".git" {
                continue;
            }
            if t.is_dir() {
                todo.push(e.path());
                continue;
            }
            let abs = e.path();
            let Some(rel) = abs
                .strip_prefix(dir)
                .ok()
                .and_then(|r| r.to_str())
                .and_then(normalize_path)
            else {
                continue;
            };
            let Ok(m) = e.metadata() else { continue };
            let mtime = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.insert(
                rel,
                Found {
                    abs,
                    mtime,
                    size: m.len(),
                },
            );
        }
    }
    out
}

/// The file is as the last scan saw it (`exists`), or still isn't there.
fn still(f: &Folder, path: &str, exists: bool) -> bool {
    match std::fs::symlink_metadata(f.dir.join(path)) {
        Err(_) => !exists,
        Ok(m) => {
            exists
                && f.seen
                    .lock()
                    .unwrap()
                    .get(path)
                    .is_some_and(|(t, s, _)| m.modified().ok() == Some(*t) && *s == m.len())
        }
    }
}

struct Folder {
    project: ProjectId,
    dir: PathBuf,
    /// One sync at a time.
    one: tokio::sync::Mutex<()>,
    /// The Hub's version last applied.
    version: Mutex<i64>,
    /// On this connection.
    followed: AtomicBool,
    /// Chats working here while files changed, since the last send.
    authors: Mutex<HashSet<BlockId>>,
    /// Hashes of files by path, valid while time and size are the same.
    seen: Mutex<HashMap<String, (SystemTime, u64, BlobHash)>>,
    /// Too big, said once.
    warned: Mutex<HashSet<(String, u64)>>,
    _watcher: Mutex<Option<notify::RecommendedWatcher>>,
    cancel: CancellationToken,
}

type Working = Box<dyn Fn(ProjectId) -> Vec<BlockId> + Send + Sync>;

pub struct Artifacts {
    store: BlobStore,
    link: HubLink,
    cache: LocalCache,
    debounce: Duration,
    folders: Mutex<HashMap<ProjectId, Arc<Folder>>>,
    /// The chats of a project that are working on this node.
    working: OnceLock<Working>,
}

impl Artifacts {
    pub fn new(
        store: BlobStore,
        link: HubLink,
        cache: LocalCache,
        debounce: Duration,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let me = Arc::new(Self {
            store,
            link,
            cache,
            debounce,
            folders: Default::default(),
            working: OnceLock::new(),
        });
        // The Hub forgets who follows what when the connection ends.
        let weak = Arc::downgrade(&me);
        let mut online = me.link.watch_online();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    r = online.changed() => if r.is_err() { break },
                }
                let Some(me) = weak.upgrade() else { break };
                if !*online.borrow_and_update() {
                    for f in me.folders.lock().unwrap().values() {
                        f.followed.store(false, Ordering::SeqCst);
                    }
                }
            }
            if let Some(me) = weak.upgrade() {
                for f in me.folders.lock().unwrap().drain() {
                    f.1.cancel.cancel();
                }
            }
        });
        me
    }

    pub fn set_working(&self, f: impl Fn(ProjectId) -> Vec<BlockId> + Send + Sync + 'static) {
        let _ = self.working.set(Box::new(f));
    }

    fn working(&self, p: ProjectId) -> Vec<BlockId> {
        self.working.get().map(|f| f(p)).unwrap_or_default()
    }

    /// The project's folder, made and watched from now on.
    fn folder(self: &Arc<Self>, p: ProjectId, dir: &Path) -> anyhow::Result<Arc<Folder>> {
        if let Some(f) = self.folders.lock().unwrap().get(&p) {
            return Ok(f.clone());
        }
        std::fs::create_dir_all(dir)?;
        let f = Arc::new(Folder {
            project: p,
            dir: dir.to_owned(),
            one: Default::default(),
            version: Mutex::new(-1),
            followed: AtomicBool::new(false),
            authors: Default::default(),
            seen: Default::default(),
            warned: Default::default(),
            _watcher: Mutex::new(None),
            cancel: CancellationToken::new(),
        });
        let (tx, rx) = mpsc::unbounded_channel::<()>();
        let weak = Arc::downgrade(self);
        let root = dir.to_owned();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(ev) = res else { return };
                let ours = ev.paths.iter().all(|p| {
                    p.file_name().is_some_and(|n| ignored(&n.to_string_lossy())) || p == &root
                });
                if ours || ev.kind.is_access() {
                    return;
                }
                if let Some(me) = weak.upgrade() {
                    let who = me.working(p);
                    if let Some(f) = me.folders.lock().unwrap().get(&p).cloned() {
                        f.authors.lock().unwrap().extend(who);
                    }
                }
                let _ = tx.send(());
            })?;
        notify::Watcher::watch(&mut watcher, dir, notify::RecursiveMode::Recursive)?;
        *f._watcher.lock().unwrap() = Some(watcher);
        let weak = Arc::downgrade(self);
        let folder = Arc::downgrade(&f);
        tokio::spawn(debounce_loop(
            rx,
            self.debounce,
            f.cancel.clone(),
            move || {
                let (weak, folder) = (weak.clone(), folder.clone());
                async move {
                    if let (Some(me), Some(f)) = (weak.upgrade(), folder.upgrade())
                        && let Err(e) = me.sync(&f, None).await
                    {
                        tracing::warn!(project = %f.project, error = %e, "sending artifacts failed");
                    }
                }
            },
        ));
        let mut all = self.folders.lock().unwrap();
        Ok(all.entry(p).or_insert(f).clone())
    }

    /// Follow the project on this connection: the Hub's state now and its changes from now on.
    /// `again`: also if it does already (a new connection, or files that should be there aren't).
    pub async fn follow(
        self: &Arc<Self>,
        p: ProjectId,
        dir: &Path,
        again: bool,
    ) -> anyhow::Result<()> {
        let f = self.folder(p, dir)?;
        if f.followed.load(Ordering::SeqCst) && !again {
            return Ok(());
        }
        let (version, files) = match self
            .link
            .request(DaemonRequest::FollowArtifacts { project_id: p })
            .await?
        {
            HubResponse::Artifacts { version, files } => (version, files),
            other => anyhow::bail!("unexpected answer to FollowArtifacts: {other:?}"),
        };
        f.followed.store(true, Ordering::SeqCst);
        // Whatever it had applied: the Hub's database may be a new one.
        *f.version.lock().unwrap() = -1;
        self.sync(&f, Some((version, files))).await
    }

    /// `HubRequest::ArtifactsUpdated`.
    pub fn updated(self: &Arc<Self>, p: ProjectId, version: i64, files: ArtifactFiles) {
        let Some(f) = self.folders.lock().unwrap().get(&p).cloned() else {
            return;
        };
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.sync(&f, Some((version, files))).await {
                tracing::warn!(project = %p, error = %e, "applying artifacts failed");
            }
        });
    }

    /// Send what changed now, e.g. at the end of a chat's turn.
    pub async fn flush(self: &Arc<Self>, p: ProjectId) {
        let Some(f) = self.folders.lock().unwrap().get(&p).cloned() else {
            return;
        };
        if let Err(e) = self.sync(&f, None).await {
            tracing::warn!(project = %p, error = %e, "sending artifacts failed");
        }
    }

    /// Make sure `paths` are in the folder (attachments, before the agent gets its message).
    pub async fn ready(
        self: &Arc<Self>,
        p: ProjectId,
        dir: &Path,
        paths: &[String],
    ) -> anyhow::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.follow(p, dir, false).await?;
        let here = |paths: &[String]| paths.iter().all(|a| dir.join(a).is_file());
        if !here(paths) {
            self.follow(p, dir, true).await?;
        }
        anyhow::ensure!(
            here(paths),
            "attachments are missing in the artifacts folder: {}",
            paths.join(", ")
        );
        Ok(())
    }

    /// Apply the Hub's state if it is newer, then send what changed here.
    async fn sync(&self, f: &Folder, state: Option<(i64, ArtifactFiles)>) -> anyhow::Result<()> {
        let _one = f.one.lock().await;
        if let Some((version, files)) = state {
            if version <= *f.version.lock().unwrap() {
                return Ok(());
            }
            self.apply(f, &files, &HashSet::new()).await?;
            *f.version.lock().unwrap() = version;
        }
        if !f.followed.load(Ordering::SeqCst) {
            return Ok(()); // it goes when the Hub is back
        }
        let local = self.scan(f).await;
        let known = self.cache.artifacts_known(f.project).await?;
        let mut sent = changes(&local, &known);
        if sent.is_empty() {
            f.authors.lock().unwrap().clear();
            return Ok(());
        }
        for c in &mut sent {
            if let Some(h) = &c.hash
                && !self.store.contains(h).await
            {
                // Swept from the local store since it was hashed.
                c.hash = Some(self.store.put_file(&f.dir.join(&c.path)).await?);
            }
        }
        let hashes: Vec<BlobHash> = sent.iter().filter_map(|c| c.hash.clone()).collect();
        self.upload_missing(&hashes).await?;
        let authors: Vec<BlockId> = f.authors.lock().unwrap().drain().collect();
        let block_id = match authors.as_slice() {
            [one] => Some(*one),
            _ => None,
        };
        tracing::debug!(project = %f.project, n = sent.len(), ?block_id, "sending artifacts");
        let (version, files) = match self
            .link
            .request(DaemonRequest::ArtifactsChanged {
                project_id: f.project,
                block_id,
                changes: sent.clone(),
            })
            .await?
        {
            HubResponse::Artifacts { version, files } => (version, files),
            other => anyhow::bail!("unexpected answer to ArtifactsChanged: {other:?}"),
        };
        self.apply(f, &files, &decided(&sent, &files)).await?;
        let mut v = f.version.lock().unwrap();
        *v = (*v).max(version);
        Ok(())
    }

    async fn upload_missing(&self, hashes: &[BlobHash]) -> anyhow::Result<()> {
        if hashes.is_empty() {
            return Ok(());
        }
        let missing = match self
            .link
            .request(DaemonRequest::MissingBlobs {
                hashes: hashes.to_vec(),
            })
            .await?
        {
            HubResponse::MissingBlobs(m) => m,
            other => anyhow::bail!("unexpected MissingBlobs response: {other:?}"),
        };
        for h in &missing {
            upload_blob(&self.link, &self.store, h).await?;
        }
        Ok(())
    }

    /// The folder's files with their hashes.
    async fn scan(&self, f: &Folder) -> BTreeMap<String, BlobHash> {
        let dir = f.dir.clone();
        let found = tokio::task::spawn_blocking(move || walk(&dir))
            .await
            .unwrap_or_default();
        let mut out = BTreeMap::new();
        for (path, file) in found {
            if file.size > MAX_FILE_BYTES {
                if f.warned.lock().unwrap().insert((path.clone(), file.size)) {
                    tracing::warn!(project = %f.project, %path, size = file.size,
                        "an artifact is too big to be shared and stays on this node");
                }
                continue;
            }
            let cached = f.seen.lock().unwrap().get(&path).cloned();
            let hash = match cached {
                Some((t, s, h)) if t == file.mtime && s == file.size => h,
                _ => match self.store.put_file(&file.abs).await {
                    Ok(h) => {
                        let seen = (file.mtime, file.size, h.clone());
                        f.seen.lock().unwrap().insert(path.clone(), seen);
                        h
                    }
                    // Gone or being written.
                    Err(_) => continue,
                },
            };
            out.insert(path, hash);
        }
        out
    }

    /// Make the folder the Hub's `files`, but for what was changed here and not `adopt`ed.
    async fn apply(
        &self,
        f: &Folder,
        files: &ArtifactFiles,
        adopt: &HashSet<String>,
    ) -> anyhow::Result<()> {
        let local = self.scan(f).await;
        let known = self.cache.artifacts_known(f.project).await?;
        let paths: std::collections::BTreeSet<&String> = files
            .keys()
            .chain(known.keys())
            .chain(local.keys())
            .collect();
        for path in paths {
            let (hub, here) = (files.get(path), local.get(path));
            let step = step(hub, known.get(path), here, adopt.contains(path));
            let done = match step {
                Step::Mine => continue,
                // Changed since it was looked at.
                Step::Take if !still(f, path, here.is_some()) => continue,
                Step::Same => Ok(()),
                Step::Take => match hub {
                    Some(h) => self.write(f, path, h).await,
                    None => self.remove(f, path).await,
                },
            };
            match done {
                Ok(()) => self.cache.set_artifact_known(f.project, path, hub).await?,
                Err(e) => {
                    tracing::warn!(project = %f.project, %path, error = %e, "can't apply an artifact")
                }
            }
        }
        Ok(())
    }

    async fn write(&self, f: &Folder, path: &str, hash: &BlobHash) -> anyhow::Result<()> {
        if !self.store.contains(hash).await {
            download_blob(&self.link, &self.store, hash).await?;
        }
        let dest = f.dir.join(path);
        let parent = dest.parent().unwrap_or(&f.dir);
        tokio::fs::create_dir_all(parent).await?;
        let tmp = parent.join(format!("{TEMP}{}", uuid::Uuid::now_v7()));
        let res = async {
            tokio::fs::copy(self.store.blob_path(hash), &tmp).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::Permissions::from_mode(0o644);
                tokio::fs::set_permissions(&tmp, mode).await?;
            }
            tokio::fs::rename(&tmp, &dest).await
        }
        .await;
        if res.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        res?;
        let m = tokio::fs::metadata(&dest).await?;
        let mtime = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        f.seen
            .lock()
            .unwrap()
            .insert(path.to_owned(), (mtime, m.len(), hash.clone()));
        Ok(())
    }

    async fn remove(&self, f: &Folder, path: &str) -> anyhow::Result<()> {
        let dest = f.dir.join(path);
        match tokio::fs::remove_file(&dest).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        f.seen.lock().unwrap().remove(path);
        // Folders that are empty now (only if they are).
        let mut d = dest.parent();
        while let Some(dir) = d.filter(|d| *d != f.dir && d.starts_with(&f.dir)) {
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
            d = dir.parent();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> BlobHash {
        BlobHash::from_bytes(*blake3::hash(s.as_bytes()).as_bytes())
    }

    fn files(f: &[(&str, &str)]) -> BTreeMap<String, BlobHash> {
        f.iter().map(|(p, c)| (p.to_string(), h(c))).collect()
    }

    #[test]
    fn what_changed_here() {
        let known = files(&[("a.md", "1"), ("b.md", "1"), ("c.md", "1")]);
        let local = files(&[("a.md", "1"), ("b.md", "2"), ("d.md", "1")]);
        let c = changes(&local, &known);
        let paths: Vec<_> = c.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["b.md", "c.md", "d.md"]);
        assert_eq!(
            (c[0].hash.clone(), c[0].base.clone()),
            (Some(h("2")), Some(h("1")))
        );
        assert_eq!((c[1].hash.clone(), c[1].base.clone()), (None, Some(h("1"))));
        assert_eq!((c[2].hash.clone(), c[2].base.clone()), (Some(h("1")), None));
    }

    #[test]
    fn the_hubs_state_never_overwrites_work_from_here() {
        let (one, two, three) = (h("1"), h("2"), h("3"));
        // Unchanged here: take the Hub's, also a deletion.
        assert_eq!(step(Some(&two), Some(&one), Some(&one), false), Step::Take);
        assert_eq!(step(None, Some(&one), Some(&one), false), Step::Take);
        assert_eq!(step(Some(&two), None, None, false), Step::Take);
        // Deleted here, and the Hub has nothing either.
        assert_eq!(step(None, Some(&one), None, false), Step::Same);
        // Changed here: stays, unless the Hub has decided about it.
        assert_eq!(
            step(Some(&two), Some(&one), Some(&three), false),
            Step::Mine
        );
        assert_eq!(step(Some(&two), Some(&one), None, false), Step::Mine);
        assert_eq!(step(Some(&two), Some(&one), Some(&three), true), Step::Take);
        assert_eq!(step(Some(&two), Some(&one), Some(&two), false), Step::Same);
    }

    #[test]
    fn what_the_hub_decided() {
        let sent = vec![
            ArtifactChange {
                path: "a.md".into(),
                hash: Some(h("x")),
                base: Some(h("0")),
            },
            ArtifactChange {
                path: "b.md".into(),
                hash: None,
                base: Some(h("0")),
            },
            ArtifactChange {
                path: "c.md".into(),
                hash: Some(h("y")),
                base: None,
            },
            ArtifactChange {
                path: "d.md".into(),
                hash: Some(h("z")),
                base: None,
            },
        ];
        let hub = files(&[
            ("a.md", "1"),
            ("a (from n).md", "x"),
            ("b.md", "1"),
            ("d.md", "z"),
        ]);
        let mut d: Vec<_> = decided(&sent, &hub).into_iter().collect();
        d.sort();
        // c.md was refused (too much): it stays here.
        assert_eq!(d, ["a.md", "b.md"]);
    }

    #[test]
    fn encodings() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(file_uri(Path::new("/a b/ü.md")), "file:///a%20b/%C3%BC.md");
    }

    #[tokio::test]
    async fn attachments_as_the_agent_understands_them() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::create_dir_all(d.join("uploads")).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(4, 4)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(d.join("uploads/a.png"), png.into_inner()).unwrap();
        std::fs::write(d.join("uploads/broken.png"), [0x89, b'P']).unwrap();
        std::fs::write(d.join("plan.md"), "# Plan").unwrap();
        let paths = ["uploads/a.png".to_owned(), "plan.md".to_owned()];
        let (line, b) = prompt_blocks(d, &paths, &serde_json::json!({})).await;
        assert!(
            line.contains(&d.join("plan.md").display().to_string()),
            "{line}"
        );
        let kinds: Vec<_> = b.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["resource_link", "resource_link"]);
        assert_eq!(b[0]["mimeType"], "image/png");
        assert_eq!(b[1]["name"], "plan.md");
        let caps = serde_json::json!({"image": true, "embeddedContext": true});
        let (_, b) = prompt_blocks(d, &paths, &caps).await;
        let kinds: Vec<_> = b.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            ["resource_link", "image", "resource_link", "resource"]
        );
        assert_eq!(b[3]["resource"]["text"], "# Plan");
        for block in b {
            serde_json::from_value::<agent_client_protocol::v1::schema::ContentBlock>(block)
                .unwrap();
        }
        // A picture that can't be read is only linked, never sent as bytes.
        let (_, b) = prompt_blocks(d, &["uploads/broken.png".to_owned()], &caps).await;
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn editor_files_are_no_artifacts() {
        for n in [
            ".#a.md",
            "a.md~",
            ".a.md.swp",
            "4913",
            ".turnout-tmp-1",
            "x.crdownload",
        ] {
            assert!(ignored(n), "{n}");
        }
        for n in ["a.md", ".env", "plan.tmp.md"] {
            assert!(!ignored(n), "{n}");
        }
    }

    #[test]
    fn walking_skips_links_and_editor_files() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::create_dir_all(d.join("plans/old")).unwrap();
        std::fs::write(d.join("plans/x.md"), "x").unwrap();
        std::fs::write(d.join("plans/old/y.md"), "y").unwrap();
        std::fs::write(d.join("plans/.x.md.swp"), "s").unwrap();
        std::fs::write(d.join(".env"), "e").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", d.join("passwd")).unwrap();
        let found: Vec<String> = walk(d).into_keys().collect();
        assert_eq!(found, [".env", "plans/old/y.md", "plans/x.md"]);
    }
}
