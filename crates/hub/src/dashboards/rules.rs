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
    dashboards::{
        BACKEND, DIR, Dashboard, DashboardMode, MANIFEST, MAX_DASHBOARDS, Manifest, WEB, valid_name,
    },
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
    /// `backend.js` or `dashboard.toml` has what a sandbox wrote.
    pub from_sandbox: bool,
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
    pub fn tell_seen(&self) -> Option<String> {
        let m = self.manifest.as_ref().ok()?;
        Some(hash_of(&(&m.description, &m.prompt, &m.branches)))
    }

    /// Hash of what the user's mode holds for: what runs, when, and for which chats. Not the page: it can
    /// only call this backend.
    pub fn mode_seen(&self) -> Option<String> {
        let m = self.manifest.as_ref().ok()?;
        Some(hash_of(&(&self.backend, &m.branches, &m.events, &m.timers)))
    }

    /// What it may do while the user hasn't chosen: a sandbox's chats see nothing of the project's other
    /// chats, so what they write doesn't either.
    fn default_mode(&self) -> DashboardMode {
        match self.from_sandbox {
            true => DashboardMode::OwnData,
            false => DashboardMode::default(),
        }
    }
}

fn hash_of(what: &impl serde::Serialize) -> String {
    let json = serde_json::to_vec(what).expect("plain data");
    blake3::hash(&json).to_hex().to_string()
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
    // After the files were listed: what a sandbox has written is noted with the file, and never forgotten.
    let code = |f: &str| f == MANIFEST || f == BACKEND;
    let hashes: Vec<&BlobHash> = by_name
        .values()
        .flatten()
        .filter(|(f, _)| code(f))
        .map(|(_, a)| &a.hash)
        .collect();
    let sandbox = db::artifacts::from_sandbox(&state.db, p, &hashes).await?;
    // Any change of the artifacts comes here, also while a chat starts: only what changed is read again.
    let before = state.dashboards.last_seen(p);
    let mut items = BTreeMap::new();
    for (n, (name, files)) in by_name.into_iter().enumerate() {
        let was = before.as_ref().and_then(|s| s.get(&name)).map(|f| &**f);
        let from_sandbox = files
            .iter()
            .any(|(f, a)| code(f) && sandbox.contains(&a.hash));
        let mut found = if n < MAX_DASHBOARDS {
            build(state, &name, files, was).await
        } else {
            too_many(&name, &files)
        };
        found.from_sandbox = from_sandbox;
        items.insert(name, Arc::new(found));
    }
    let s = Arc::new(Seen {
        version: listed.version,
        items,
    });
    state.dashboards.remember(p, s.clone());
    Ok(s)
}

/// One past the limit: listed, not read.
fn too_many(name: &str, files: &[(String, turnout_protocol::artifacts::Artifact)]) -> Found {
    Found {
        name: name.to_owned(),
        manifest: Err(format!(
            "this project has more than {MAX_DASHBOARDS} dashboards, and only the first \
             {MAX_DASHBOARDS} by name run: delete some"
        )),
        manifest_hash: None,
        trouble: None,
        backend: None,
        from_sandbox: false,
        has_page: false,
        updated_at: files.iter().map(|(_, a)| a.updated_at).max().unwrap_or(0),
    }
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
        from_sandbox: false,
        has_page,
        updated_at,
    }
}

/// The `backend.js` that is running.
#[derive(Clone, Debug)]
pub struct Running {
    pub hash: BlobHash,
    /// A sandbox wrote it.
    pub from_sandbox: bool,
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

/// `running`: the `backend.js` that is running, if something is. A mode the user chose that allows more
/// than the default holds only while the files are what it was chosen for, and that is what runs.
pub fn standing(f: &Found, row: Option<&State>, running: Option<&Running>) -> Standing {
    let default = match running {
        Some(r) if r.from_sandbox => DashboardMode::OwnData,
        _ => f.default_mode(),
    };
    let chosen = row.and_then(|r| r.mode).unwrap_or(default);
    let seen = f.mode_seen();
    let same = seen.is_some()
        && row.is_some_and(|r| r.mode_hash == seen)
        && running.is_none_or(|r| f.backend.as_ref() == Some(&r.hash));
    let (mode, dropped_from) = if chosen <= default || same {
        (chosen, None)
    } else {
        // A manifest that can't be read is its `problem`; whether anything changed shows once it can.
        (default, seen.is_some().then_some(chosen))
    };
    let wants = row.is_some_and(|r| r.tell);
    let told = f.tell_seen();
    let same_words = row.is_some_and(|r| r.tell_hash == told);
    Standing {
        mode,
        dropped_from,
        tell: wants && told.is_some() && same_words,
        tell_changed: wants && told.is_some() && !same_words,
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
        sandbox_default: f.from_sandbox && row.is_none_or(|r| r.mode.is_none()),
        mode_seen: f.mode_seen(),
        tell: s.tell,
        tell_changed: s.tell_changed,
        tell_seen: f.tell_seen(),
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
    if !counts(state, m, chat).await? {
        return Err(ApiErr::NotFound(elsewhere(name, m, &chat.branch)));
    }
    let row = db::dashboards::get(&state.db, chat.project_id, name).await?;
    Ok((f, row))
}

/// Why a chat on `branch` can't post: the dashboard is there, for others.
fn elsewhere(name: &str, m: &Manifest, branch: &str) -> String {
    const NAMED: usize = 5;
    let named: Vec<String> = m
        .branches
        .iter()
        .take(NAMED)
        .map(|g| format!("`{g}`"))
        .collect();
    let more = match m.branches.len().saturating_sub(NAMED) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    format!(
        "dashboard {name} doesn't take data from this chat's branch `{branch}`. It takes it from chats on \
         {}{more}, and the chats they start.",
        named.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(text: &str) -> BlobHash {
        BlobHash::from_bytes(*blake3::hash(text.as_bytes()).as_bytes())
    }

    fn runs(text: &str, from_sandbox: bool) -> Running {
        Running {
            hash: hash(text),
            from_sandbox,
        }
    }

    fn found(backend: Option<&str>) -> Found {
        Found {
            name: "d".into(),
            manifest: Manifest::parse("title = \"T\"\ndescription = \"x\""),
            manifest_hash: None,
            trouble: None,
            backend: backend.map(hash),
            from_sandbox: false,
            has_page: true,
            updated_at: 0,
        }
    }

    fn row(mode: DashboardMode, f: &Found) -> State {
        State {
            name: "d".into(),
            mode: Some(mode),
            mode_hash: f.mode_seen(),
            tell: true,
            tell_hash: f.tell_seen(),
            turns: 0,
            paused: false,
            gone_at: None,
        }
    }

    #[test]
    fn a_pinned_mode_holds_for_what_the_user_saw() {
        let f = found(Some("one"));
        let r = row(DashboardMode::Everything, &f);
        assert_eq!(standing(&f, Some(&r), None).mode, DashboardMode::Everything);
        assert_eq!(
            standing(&f, Some(&r), Some(&runs("one", false))).mode,
            DashboardMode::Everything
        );
        // The file changed.
        let g = found(Some("two"));
        let s = standing(&g, Some(&r), None);
        assert_eq!(s.mode, DashboardMode::ReadProject);
        assert_eq!(s.dropped_from, Some(DashboardMode::Everything));
        // Something else than what the user saw is running.
        let s = standing(&f, Some(&r), Some(&runs("other", false)));
        assert_eq!(s.mode, DashboardMode::ReadProject);
        // Gone altogether.
        assert_eq!(
            standing(&found(None), Some(&r), None).mode,
            DashboardMode::ReadProject
        );
        // The mode that needs no pin is never dropped.
        let own = row(DashboardMode::OwnData, &f);
        assert_eq!(standing(&g, Some(&own), None).mode, DashboardMode::OwnData);
        // What it covers, or when it runs, changed; or the words only.
        for (extra, holds) in [
            ("branches = [\"main\"]", false),
            ("events = [\"chat_finished\"]", false),
            ("[timers]\nx = \"5m\"", false),
            ("prompt = \"new\"", true),
        ] {
            let mut g = f.clone();
            g.manifest = Manifest::parse(&format!("title = \"T\"\ndescription = \"x\"\n{extra}"));
            let s = standing(&g, Some(&r), None);
            assert_eq!(s.mode == DashboardMode::Everything, holds, "{extra}");
            assert_eq!(s.dropped_from.is_none(), holds, "{extra}");
        }
        // Broken: nothing is said to have changed, and nothing more is allowed.
        let mut g = f.clone();
        g.manifest = Err("broken".into());
        let s = standing(&g, Some(&r), None);
        assert_eq!((s.mode, s.dropped_from), (DashboardMode::ReadProject, None));
        assert!(!s.tell && !s.tell_changed);
    }

    #[test]
    fn what_a_sandbox_wrote_has_its_own_data_until_the_user_chooses() {
        let mut f = found(Some("one"));
        f.from_sandbox = true;
        assert_eq!(standing(&f, None, None).mode, DashboardMode::OwnData);
        // Told or counted, but no mode chosen.
        let mut r = row(DashboardMode::ReadProject, &f);
        (r.mode, r.mode_hash) = (None, None);
        assert_eq!(standing(&f, Some(&r), None).mode, DashboardMode::OwnData);
        // Chosen: pinned like the ones that allow more.
        let r = row(DashboardMode::ReadProject, &f);
        let s = standing(&f, Some(&r), None);
        assert_eq!((s.mode, s.dropped_from), (DashboardMode::ReadProject, None));
        let mut g = found(Some("two"));
        g.from_sandbox = true;
        let s = standing(&g, Some(&r), None);
        assert_eq!(
            (s.mode, s.dropped_from),
            (DashboardMode::OwnData, Some(DashboardMode::ReadProject))
        );
        // The sandbox's is still running when a computer's takes its place.
        let g = found(Some("two"));
        let s = standing(&g, None, Some(&runs("one", true)));
        assert_eq!(s.mode, DashboardMode::OwnData);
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
