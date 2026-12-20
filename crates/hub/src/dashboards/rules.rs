//! What decides what a dashboard may do: finding dashboards in the project's artifacts, the mode and
//! the telling that hold *now*, and which chats count.
//!
//! The user's choices are in `hub.db` (`db::dashboards`), each with the hash of what the user saw. They
//! are never trusted as they are: [`standing`] compares them with the files as they are at this moment,
//! every time something is decided (a call, each host function a call makes, a chat's start).

use crate::{
    artifacts, db,
    db::dashboards::State,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use std::{collections::BTreeMap, sync::Arc};
use turnout_protocol::{
    cas::BlobHash,
    dashboards::{BACKEND, DIR, Dashboard, DashboardMode, MANIFEST, Manifest, WEB, valid_name},
    ids::{BlockId, ProjectId},
    model::Block,
};

/// A manifest that is longer than this is not read.
const MAX_MANIFEST: i64 = 64 * 1024;
/// So is a backend.
pub const MAX_BACKEND: i64 = 1024 * 1024;

/// One dashboard as its files say.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    /// What is wrong with the manifest, in words.
    pub manifest: Result<Manifest, String>,
    /// The file that was read for it.
    manifest_hash: Option<BlobHash>,
    /// What is wrong with the files other than the manifest.
    pub trouble: Option<String>,
    pub backend: Option<BlobHash>,
    pub has_page: bool,
    pub updated_at: i64,
}

impl Found {
    pub fn problem(&self) -> Option<String> {
        self.manifest
            .as_ref()
            .err()
            .cloned()
            .or_else(|| self.trouble.clone())
    }

    /// It can run: a good manifest and a backend.
    pub fn runnable(&self) -> Result<&Manifest, String> {
        if let Some(p) = self.problem() {
            return Err(p);
        }
        if self.backend.is_none() {
            return Err(format!("{} has no {BACKEND}", self.name));
        }
        Ok(self.manifest.as_ref().expect("checked"))
    }

    /// Hash of what chats are told about it; the user's *Tell chats* holds only for this.
    pub fn told_hash(&self) -> Option<String> {
        let m = self.manifest.as_ref().ok()?;
        let mut h = blake3::Hasher::new();
        for part in [&m.description, &m.prompt] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        for g in &m.branches {
            h.update(&(g.len() as u64).to_le_bytes());
            h.update(g.as_bytes());
        }
        Some(h.finalize().to_hex().to_string())
    }

    pub fn backend_hash(&self) -> Option<String> {
        self.backend.as_ref().map(ToString::to_string)
    }
}

/// All the dashboards of a project as of one version of its artifacts.
#[derive(Debug, Default)]
pub struct Seen {
    pub version: i64,
    pub items: BTreeMap<String, Arc<Found>>,
}

impl Seen {
    pub fn get(&self, name: &str) -> Option<&Arc<Found>> {
        self.items.get(name)
    }
}

/// The dashboards of a project. Rebuilt only when its artifacts changed.
pub async fn seen(state: &AppState, p: ProjectId) -> ApiResult<Arc<Seen>> {
    let version = db::artifacts::version(&state.db, p).await?;
    if let Some(s) = state.dashboards.cached(p, version) {
        return Ok(s);
    }
    let listed = artifacts::list(state, p).await?;
    let mut by_name: BTreeMap<String, Vec<(String, turnout_protocol::artifacts::Artifact)>> =
        BTreeMap::new();
    let prefix = format!("{DIR}/");
    for a in listed.files {
        let Some(rest) = a.path.strip_prefix(&prefix) else {
            continue;
        };
        let Some((name, file)) = rest.split_once('/') else {
            continue;
        };
        if valid_name(name) {
            by_name
                .entry(name.to_owned())
                .or_default()
                .push((file.to_owned(), a));
        }
    }
    // Any change of the artifacts comes here, also while a chat starts: only what changed is read again.
    let before = state.dashboards.last_seen(p);
    let mut items = BTreeMap::new();
    for (name, files) in by_name {
        let was = before.as_ref().and_then(|s| s.get(&name)).map(|f| &**f);
        items.insert(
            name.clone(),
            Arc::new(build(state, &name, files, was).await),
        );
    }
    let s = Arc::new(Seen {
        version: listed.version,
        items,
    });
    state.dashboards.remember(p, s.clone());
    Ok(s)
}

async fn build(
    state: &AppState,
    name: &str,
    files: Vec<(String, turnout_protocol::artifacts::Artifact)>,
    was: Option<&Found>,
) -> Found {
    let mut backend = None;
    let mut has_page = false;
    let mut manifest = Err(format!("{MANIFEST} is missing"));
    let mut manifest_hash = None;
    let mut trouble = None;
    let updated_at = files.iter().map(|(_, a)| a.updated_at).max().unwrap_or(0);
    for (file, a) in &files {
        if file == MANIFEST {
            manifest_hash = Some(a.hash.clone());
            manifest = if let Some(was) = was.filter(|w| w.manifest_hash == manifest_hash) {
                was.manifest.clone()
            } else if a.size > MAX_MANIFEST {
                Err(format!("{MANIFEST} is longer than 64 KiB"))
            } else {
                match state.vault.read_bytes(&a.hash).await {
                    Ok(b) => match String::from_utf8(b) {
                        Ok(t) => Manifest::parse(&t),
                        Err(_) => Err(format!("{MANIFEST} is not text")),
                    },
                    Err(e) => {
                        tracing::warn!(dashboard = name, error = %e, "reading a manifest failed");
                        manifest_hash = None;
                        Err(format!("{MANIFEST} can't be read right now"))
                    }
                }
            };
        } else if file == BACKEND {
            if a.size > MAX_BACKEND {
                trouble = Some(format!("{BACKEND} is longer than 1 MiB"));
            }
            backend = Some(a.hash.clone());
        } else if file == &format!("{WEB}/index.html") {
            has_page = true;
        }
    }
    Found {
        name: name.to_owned(),
        manifest,
        manifest_hash,
        trouble,
        backend,
        has_page,
        updated_at,
    }
}

/// What a dashboard may do and say now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub mode: DashboardMode,
    /// The mode the user chose, which stopped holding.
    pub dropped_from: Option<DashboardMode>,
    pub tell: bool,
    /// It was told, until its description, prompt or branches changed.
    pub tell_changed: bool,
    pub paused: bool,
}

/// `running`: the hash of the `backend.js` that is running, if something is. The user's mode holds only
/// when that, and the one in the artifacts now, are the one it was chosen for.
pub fn standing(f: &Found, row: Option<&State>, running: Option<&str>) -> Standing {
    let chosen = row.map_or(DashboardMode::default(), |r| r.mode);
    let current = f.backend_hash();
    let same = row.is_some_and(|r| {
        r.mode_hash.is_some()
            && r.mode_hash == current
            && running.is_none_or(|run| Some(run) == r.mode_hash.as_deref())
    });
    let (mode, dropped_from) = if chosen.pinned() && !same {
        (DashboardMode::ReadProject, Some(chosen))
    } else {
        (chosen, None)
    };
    let wants = row.is_some_and(|r| r.tell);
    let told = f.told_hash();
    let same_words = told.is_some() && row.is_some_and(|r| r.tell_hash == told);
    Standing {
        mode,
        dropped_from,
        tell: wants && same_words,
        tell_changed: wants && !same_words,
        paused: row.is_some_and(|r| r.paused),
    }
}

/// How the app lists a dashboard.
pub async fn describe(state: &AppState, p: ProjectId, f: &Found, row: Option<&State>) -> Dashboard {
    let s = standing(f, row, None);
    let m = f.manifest.as_ref().ok();
    let data_bytes = state.dashboards.data_bytes(p, &f.name).await;
    Dashboard {
        project_id: p,
        name: f.name.clone(),
        title: m.map_or_else(|| f.name.clone(), |m| m.title.clone()),
        description: m.map(|m| m.description.clone()).unwrap_or_default(),
        branches: m.map(|m| m.branches.clone()).unwrap_or_default(),
        events: m.map(|m| m.events.clone()).unwrap_or_default(),
        timers: m.map(|m| m.timers.clone()).unwrap_or_default(),
        problem: f.problem(),
        has_page: f.has_page,
        has_backend: f.backend.is_some(),
        mode: s.mode,
        dropped_from: s.dropped_from,
        tell: s.tell,
        tell_changed: s.tell_changed,
        paused: s.paused,
        data_bytes,
        last_error: state.dashboards.last_error(p, &f.name),
        updated_at: f.updated_at,
    }
}

/// Whether a chat counts for a dashboard: its branch matches, or the branch of a chat above it (the one
/// that started it, and so on up) does. Never more than that: the dashboard decides who is told, who may
/// post and whose events arrive.
pub async fn counts(state: &AppState, m: &Manifest, chat: &Block) -> ApiResult<bool> {
    if m.covers(&chat.branch) {
        return Ok(true);
    }
    let mut at: BlockId = chat.id;
    // Cycles can't happen (a chat is started by an earlier one), but never loop on a damaged row.
    for _ in 0..64 {
        let Some(link) = db::agents::get(&state.db, at).await? else {
            return Ok(false);
        };
        let Some(parent) = db::blocks::get(&state.db, link.parent).await? else {
            return Ok(false);
        };
        if m.covers(&parent.branch) {
            return Ok(true);
        }
        at = parent.id;
    }
    Ok(false)
}

/// The dashboard `name` as a chat of its project may deal with it: it exists, has a good manifest, and the
/// chat counts for it.
pub async fn for_chat(
    state: &AppState,
    chat: &Block,
    name: &str,
) -> ApiResult<(Arc<Found>, Option<State>)> {
    let seen = seen(state, chat.project_id).await?;
    let gone = || ApiErr::NotFound(format!("dashboard {name}"));
    let f = seen.get(name).cloned().ok_or_else(gone)?;
    let m = match &f.manifest {
        Ok(m) => m,
        Err(e) => return Err(ApiErr::Conflict(format!("dashboard {name} is broken: {e}"))),
    };
    // Not "you don't count": a chat is not told what other dashboards exist.
    if !counts(state, m, chat).await? {
        return Err(gone());
    }
    let row = db::dashboards::get(&state.db, chat.project_id, name).await?;
    Ok((f, row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(backend: Option<&str>) -> Found {
        Found {
            name: "d".into(),
            manifest: Manifest::parse("title = \"T\"\ndescription = \"x\""),
            manifest_hash: None,
            trouble: None,
            backend: backend.map(|b| BlobHash::from_bytes(*blake3::hash(b.as_bytes()).as_bytes())),
            has_page: true,
            updated_at: 0,
        }
    }

    fn row(mode: DashboardMode, f: &Found) -> State {
        State {
            name: "d".into(),
            mode,
            mode_hash: f.backend_hash(),
            tell: true,
            tell_hash: f.told_hash(),
            turns: 0,
            paused: false,
            gone_at: None,
        }
    }

    #[test]
    fn a_pinned_mode_holds_for_the_backend_the_user_saw() {
        let f = found(Some("one"));
        let r = row(DashboardMode::Everything, &f);
        assert_eq!(standing(&f, Some(&r), None).mode, DashboardMode::Everything);
        let h = f.backend_hash().unwrap();
        assert_eq!(
            standing(&f, Some(&r), Some(&h)).mode,
            DashboardMode::Everything
        );
        // The file changed.
        let g = found(Some("two"));
        let s = standing(&g, Some(&r), None);
        assert_eq!(s.mode, DashboardMode::ReadProject);
        assert_eq!(s.dropped_from, Some(DashboardMode::Everything));
        // Something else than what the user saw is running.
        let s = standing(&f, Some(&r), Some("blake3:other"));
        assert_eq!(s.mode, DashboardMode::ReadProject);
        // Gone altogether.
        assert_eq!(
            standing(&found(None), Some(&r), None).mode,
            DashboardMode::ReadProject
        );
        // The mode that needs no pin is never dropped.
        let own = row(DashboardMode::OwnData, &f);
        assert_eq!(standing(&g, Some(&own), None).mode, DashboardMode::OwnData);
    }

    #[test]
    fn telling_holds_for_the_words_the_user_saw() {
        let f = found(None);
        let r = row(DashboardMode::ReadProject, &f);
        assert!(standing(&f, Some(&r), None).tell);
        let mut g = f.clone();
        g.manifest = Manifest::parse("title = \"T\"\ndescription = \"changed\"");
        let s = standing(&g, Some(&r), None);
        assert!(!s.tell && s.tell_changed);
        assert!(!standing(&f, None, None).tell);
    }
}
