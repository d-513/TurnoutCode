//! Which node the desktop app uses, kept current for its whole lifetime.
//!
//! [`DaemonState::tick`] runs every few seconds: it looks for a running `turnoutd`
//! (`turnout_daemon::attach::look`), lets the pure rule `attach::decide` pick, and carries it out:
//! use that daemon, wait for one that is starting, start the node inside the app, or say why
//! there is none. So a `turnoutd` that stops is taken over (mode `auto`) or waited for
//! (`external`), and one that restarts is used again. The in-process [`DaemonHandle`] lives here
//! so it keeps running while the window is hidden to the tray, and is stopped exactly once on quit.

use std::{
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;
use turnout_daemon::attach::{self, DaemonHandle, LockInfo, NodeMode, Plan};
use turnout_daemon::ipc::PingInfo;

/// How long quit waits for the in-process daemon to flush and stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(8);
/// Between looks while all is well, and while something is changing.
pub const SLOW: Duration = Duration::from_secs(5);
pub const FAST: Duration = Duration::from_secs(1);

enum Inner {
    Starting,
    External {
        socket: PathBuf,
        ping: PingInfo,
        warnings: Vec<String>,
    },
    InProcess {
        handle: DaemonHandle,
        socket: PathBuf,
    },
    Waiting {
        since: Instant,
        holder: Option<LockInfo>,
    },
    Stuck(String),
    Absent(String),
    Off,
    Failed(String),
    Stopped,
}

/// What the tray and Settings → This computer show (`daemon_status`).
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct DaemonStatusView {
    /// `starting`, `in_app` (the node runs inside this app), `external` (a separate `turnoutd`),
    /// `waiting` (one holds the data folder and is starting), `stuck`, `absent` (mode `external`
    /// and none runs), `off` (viewer only), `failed` (the in-app node stopped), `stopped` (quitting).
    pub mode: &'static str,
    /// The app's setting this run started with.
    pub node_mode: NodeMode,
    pub pid: Option<u32>,
    pub socket: Option<String>,
    pub state_dir: Option<String>,
    /// What the node was built from, and this app.
    pub build: Option<String>,
    pub app_build: &'static str,
    /// Why there is no working node, if so.
    pub problem: Option<String>,
    /// A node is used, but something about it is off (other build, other data folder).
    pub warnings: Vec<String>,
    /// The node's Hub link (its IPC `status`); `None` = unknown / it didn't answer.
    pub hub_online: Option<bool>,
    /// This computer's node on the Hub; `None` until it has joined.
    pub node_id: Option<String>,
}

impl DaemonStatusView {
    /// One line for the tray.
    pub fn label(&self) -> String {
        let base = match self.mode {
            "" | "starting" => "Node: starting…".to_owned(),
            "in_app" => "Node: runs in this app".to_owned(),
            "external" => format!("Node: turnoutd (pid {})", self.pid.unwrap_or_default()),
            "waiting" => match self.pid {
                Some(pid) => format!("Node: turnoutd (pid {pid}) is starting…"),
                None => "Node: waiting for turnoutd…".to_owned(),
            },
            "stuck" => "Node: turnoutd doesn't answer".to_owned(),
            "absent" => "Node: no turnoutd running".to_owned(),
            "off" => "Node: off (viewer only)".to_owned(),
            "failed" => "Node: failed".to_owned(),
            _ => "Node: stopped".to_owned(),
        };
        let hub = match (self.mode, self.hub_online) {
            ("in_app" | "external", Some(true)) => " · Hub connected",
            ("in_app" | "external", Some(false)) => " · Hub not connected",
            _ => "",
        };
        let warn = if self.warnings.is_empty() {
            ""
        } else {
            " · see Settings"
        };
        format!("{base}{hub}{warn}")
    }
}

/// Last answer of the daemon's IPC `status`.
#[derive(Clone, Debug, Default)]
struct Polled {
    hub_online: Option<bool>,
    node_id: Option<String>,
}

/// In-app starts that failed in a row, and when the last one was.
#[derive(Default)]
struct Backoff {
    failures: u32,
    last: Option<Instant>,
}

impl Backoff {
    /// 10 s after the first failure, doubling, at most 5 min.
    fn ready(&self) -> bool {
        let wait =
            Duration::from_secs(10 * 2u64.pow(self.failures.min(5))).min(Duration::from_secs(300));
        self.failures == 0 || self.last.is_none_or(|l| l.elapsed() >= wait)
    }
}

pub struct DaemonState {
    inner: Mutex<Inner>,
    polled: Mutex<Polled>,
    backoff: Mutex<Backoff>,
    mode: NodeMode,
    /// Where this app looks (`DaemonConfig::state_dir`), for the in-app node's view.
    state_dir: PathBuf,
}

enum Now {
    Poll(PathBuf),
    Finished(DaemonHandle),
    Look(Option<Instant>),
    Stopped,
}

impl DaemonState {
    pub fn new(mode: NodeMode, state_dir: PathBuf) -> Self {
        Self {
            inner: Mutex::new(Inner::Starting),
            polled: Mutex::default(),
            backoff: Mutex::default(),
            mode,
            state_dir,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Replace the state, unless quitting has begun (a late in-process daemon is then stopped).
    fn set(&self, next: Inner) {
        let mut g = self.lock();
        if matches!(*g, Inner::Stopped) {
            if let Inner::InProcess { handle, .. } = next {
                handle.shutdown.cancel();
            }
            return;
        }
        *g = next;
    }

    /// One look; returns when to look again.
    pub async fn tick(&self, cfg: &turnout_daemon::config::DaemonConfig) -> Duration {
        let now = {
            let mut g = self.lock();
            match &*g {
                Inner::Stopped => Now::Stopped,
                Inner::InProcess { handle, .. } if handle.join.is_finished() => {
                    match std::mem::replace(&mut *g, Inner::Starting) {
                        Inner::InProcess { handle, .. } => Now::Finished(handle),
                        _ => unreachable!(),
                    }
                }
                Inner::InProcess { socket, .. } => Now::Poll(socket.clone()),
                Inner::Waiting { since, .. } => Now::Look(Some(*since)),
                _ => Now::Look(None),
            }
        };
        let since = match now {
            Now::Stopped => return SLOW,
            Now::Poll(socket) => {
                self.poll(&socket).await;
                return SLOW;
            }
            Now::Finished(handle) => {
                let why = match handle.join.await {
                    Ok(Ok(())) => "the node stopped by itself".to_owned(),
                    Ok(Err(e)) => format!("{e:#}"),
                    Err(e) => format!("the node crashed: {e}"),
                };
                tracing::error!(error = %why, "in-app turnoutd stopped");
                self.failed(why);
                return FAST;
            }
            Now::Look(since) => since,
        };
        let seen = attach::look(cfg).await;
        let waited = since.map(|s| s.elapsed()).unwrap_or_default();
        match attach::decide(self.mode, &seen, waited) {
            Plan::Attach {
                socket,
                ping,
                warnings,
            } => {
                let changed =
                    !matches!(&*self.lock(), Inner::External { ping: p, .. } if p.pid == ping.pid);
                if changed {
                    tracing::info!(socket = %socket.display(), pid = ping.pid, build = %ping.version,
                        ?warnings, "using turnoutd");
                }
                self.backoff
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .failures = 0;
                self.set(Inner::External {
                    socket: socket.clone(),
                    ping,
                    warnings,
                });
                self.poll(&socket).await;
                SLOW
            }
            Plan::Wait { holder } => {
                self.set(Inner::Waiting {
                    since: since.unwrap_or_else(Instant::now),
                    holder,
                });
                self.forget_poll();
                FAST
            }
            Plan::Stuck { problem } => {
                self.set(Inner::Stuck(problem));
                self.forget_poll();
                SLOW
            }
            Plan::Absent { problem } => {
                self.set(Inner::Absent(problem));
                self.forget_poll();
                SLOW
            }
            Plan::Off => {
                self.set(Inner::Off);
                self.forget_poll();
                SLOW
            }
            Plan::RunInApp => {
                self.forget_poll();
                if !self
                    .backoff
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ready()
                {
                    return SLOW;
                }
                self.backoff.lock().unwrap_or_else(|e| e.into_inner()).last = Some(Instant::now());
                match attach::start_in_process(cfg.clone()).await {
                    Ok(handle) => {
                        tracing::info!("running the node in this app");
                        self.set(Inner::InProcess {
                            handle,
                            socket: cfg.socket_path(),
                        });
                        self.poll(&cfg.socket_path()).await;
                        SLOW
                    }
                    Err(e) => {
                        let why = format!("{e:#}");
                        tracing::error!(error = %why, "could not run the node in this app");
                        // Lost a race to a turnoutd starting now: the next look finds it.
                        if why.contains("already using") || why.contains("already running") {
                            self.set(Inner::Starting);
                        } else {
                            self.failed(why);
                        }
                        FAST
                    }
                }
            }
        }
    }

    fn failed(&self, why: String) {
        let mut b = self.backoff.lock().unwrap_or_else(|e| e.into_inner());
        b.failures += 1;
        b.last = Some(Instant::now());
        drop(b);
        self.set(Inner::Failed(why));
        self.forget_poll();
    }

    async fn poll(&self, socket: &std::path::Path) {
        let status = turnout_daemon::ipc::request(socket, &turnout_daemon::ipc::IpcRequest::Status)
            .await
            .ok()
            .filter(|r| r.ok);
        self.set_polled(status.as_ref().map(|r| &r.result));
    }

    fn forget_poll(&self) {
        self.polled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hub_online = None;
    }

    /// Record the daemon's IPC `status` (`None` = it didn't answer).
    pub fn set_polled(&self, status: Option<&serde_json::Value>) {
        let mut p = self.polled.lock().unwrap_or_else(|e| e.into_inner());
        p.hub_online = status.and_then(|s| s["hub_online"].as_bool());
        // Who we are doesn't change because one poll failed.
        if let Some(s) = status {
            p.node_id = s["node_id"].as_str().map(str::to_owned);
        }
    }

    /// The socket of the node in use, if any.
    pub fn socket(&self) -> Option<PathBuf> {
        match &*self.lock() {
            Inner::External { socket, .. } | Inner::InProcess { socket, .. } => {
                Some(socket.clone())
            }
            _ => None,
        }
    }

    pub fn view(&self) -> DaemonStatusView {
        let polled = self
            .polled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut v = DaemonStatusView {
            node_mode: self.mode,
            app_build: turnout_daemon::BUILD,
            hub_online: polled.hub_online,
            node_id: polled.node_id,
            ..Default::default()
        };
        let g = self.lock();
        v.mode = match &*g {
            Inner::Starting => "starting",
            Inner::External {
                socket,
                ping,
                warnings,
            } => {
                v.pid = Some(ping.pid);
                v.socket = Some(socket.display().to_string());
                v.state_dir = Some(ping.state_dir.clone());
                v.build = Some(ping.version.clone());
                v.warnings = warnings.clone();
                "external"
            }
            Inner::InProcess { socket, .. } => {
                v.pid = Some(std::process::id());
                v.socket = Some(socket.display().to_string());
                v.state_dir = Some(self.state_dir.display().to_string());
                v.build = Some(turnout_daemon::BUILD.into());
                "in_app"
            }
            Inner::Waiting { holder, .. } => {
                if let Some(h) = holder {
                    v.pid = Some(h.pid);
                    v.socket = Some(h.socket.display().to_string());
                    v.build = Some(h.build.clone());
                }
                v.state_dir = Some(self.state_dir.display().to_string());
                "waiting"
            }
            Inner::Stuck(p) => {
                v.problem = Some(p.clone());
                "stuck"
            }
            Inner::Absent(p) => {
                v.problem = Some(p.clone());
                "absent"
            }
            Inner::Off => "off",
            Inner::Failed(e) => {
                v.problem = Some(format!("The node in this app stopped: {e}"));
                "failed"
            }
            Inner::Stopped => "stopped",
        };
        v
    }

    /// Stop the in-process daemon (an external one keeps running). Idempotent.
    pub async fn shutdown(&self) {
        let prev = std::mem::replace(&mut *self.lock(), Inner::Stopped);
        if let Inner::InProcess { handle, .. } = prev {
            tracing::info!("stopping the node in this app");
            match tokio::time::timeout(STOP_TIMEOUT, handle.stop()).await {
                Ok(Ok(())) => tracing::info!("the node in this app stopped"),
                Ok(Err(e)) => {
                    tracing::warn!(error = ?e, "the node in this app stopped with an error")
                }
                Err(_) => {
                    tracing::warn!("the node in this app did not stop within {STOP_TIMEOUT:?}")
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Local Daemon settings + local folder helpers (Tauri commands in `main.rs`)
// ---------------------------------------------------------------------------------------

use turnout_daemon::config::{DaemonConfig, SettingsStore};
use turnout_daemon::ipc::{self, IpcRequest};
use turnout_protocol::api::UpdateNodeConfigRequest;

/// Desktop's view of the daemon config (`node.toml` < env + `.env`), used to find
/// `daemon.sock` and as the fallback when no daemon answers.
pub struct DesktopConfig(pub DaemonConfig);

/// Send `req` to the node in use (`socket`, from [`DaemonState::socket`]); `Ok(None)` when there
/// is none or it doesn't answer (caller falls back).
async fn via_daemon(
    socket: Option<&std::path::Path>,
    req: &IpcRequest,
) -> Result<Option<serde_json::Value>, String> {
    let Some(socket) = socket else {
        return Ok(None);
    };
    match ipc::request(socket, req).await {
        Ok(r) if r.ok => Ok(Some(r.result)),
        Ok(r) => Err(r.error.unwrap_or_else(|| "daemon error".into())),
        // Daemon vanished between probe and request: use the fallback.
        Err(_) => Ok(None),
    }
}

/// Effective settings from the running daemon, else straight from `node.toml`.
pub async fn get_local_settings(
    cfg: &DaemonConfig,
    socket: Option<&std::path::Path>,
) -> Result<serde_json::Value, String> {
    if let Some(v) = via_daemon(socket, &IpcRequest::GetSettings).await? {
        return Ok(v);
    }
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || SettingsStore::new(&cfg, false).get())
        .await
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
}

/// Save via the running daemon (applies live), else write `node.toml` directly
/// (picked up when the daemon next starts).
pub async fn update_local_settings(
    cfg: &DaemonConfig,
    socket: Option<&std::path::Path>,
    patch: UpdateNodeConfigRequest,
) -> Result<serde_json::Value, String> {
    let req = IpcRequest::UpdateSettings {
        patch: patch.clone(),
    };
    if let Some(v) = via_daemon(socket, &req).await? {
        return Ok(v);
    }
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || SettingsStore::new(&cfg, false).update(&patch))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
        .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
}

/// What this computer has (`turnout_daemon::local_view`), from the running daemon, else read
/// from its cache and folders here.
pub async fn local_view(
    cfg: &DaemonConfig,
    socket: Option<&std::path::Path>,
    query: turnout_daemon::local_view::LocalQuery,
) -> Result<serde_json::Value, String> {
    let req = IpcRequest::Local {
        query: query.clone(),
    };
    if let Some(v) = via_daemon(socket, &req).await? {
        return Ok(v);
    }
    let path = cfg.local_cache_path();
    if !path.exists() {
        return Err("This computer has not worked on anything yet.".into());
    }
    let cache = turnout_daemon::local_cache::LocalCache::open(&path)
        .await
        .map_err(|e| format!("{e:#}"))?;
    turnout_daemon::local_view::answer(&cache, query)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Remembered per-project main folders on this node (`project_id -> path`).
pub async fn get_project_folders(
    cfg: &DaemonConfig,
    socket: Option<&std::path::Path>,
) -> Result<serde_json::Value, String> {
    if let Some(v) = via_daemon(socket, &IpcRequest::GetProjectFolders).await? {
        return Ok(v);
    }
    let path = cfg.local_cache_path();
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let cache = turnout_daemon::local_cache::LocalCache::open(&path)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let map = cache
        .project_folders()
        .await
        .map_err(|e| format!("{e:#}"))?;
    serde_json::to_value(map).map_err(|e| e.to_string())
}

/// Remember (or clear when `path` is `None`/empty) a project's main folder on this node.
pub async fn set_project_folder(
    cfg: &DaemonConfig,
    socket: Option<&std::path::Path>,
    project_id: turnout_protocol::ids::ProjectId,
    path: Option<String>,
    seed_hub: bool,
) -> Result<Option<String>, String> {
    let req = IpcRequest::SetProjectFolder {
        project_id,
        path: path.clone(),
        seed_hub,
    };
    if let Some(v) = via_daemon(socket, &req).await? {
        return serde_json::from_value(v).map_err(|e| e.to_string());
    }
    let cache = turnout_daemon::local_cache::LocalCache::open(&cfg.local_cache_path())
        .await
        .map_err(|e| format!("{e:#}"))?;
    let Some(raw) = path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        cache
            .delete_project_folder(project_id)
            .await
            .map_err(|e| format!("{e:#}"))?;
        return Ok(None);
    };
    let validated = turnout_daemon::runner::workspace::validate_project_folder(project_id, raw)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let display = validated.display().to_string();
    cache
        .set_project_folder(project_id, &display)
        .await
        .map_err(|e| format!("{e:#}"))?;
    Ok(Some(display))
}

/// Native folder picker. `Ok(None)` = user cancelled.
pub async fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        let prompt = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Choose a folder");
        let script = format!(
            "POSIX path of (choose folder with prompt {})",
            applescript_string(prompt)
        );
        let out = tokio::process::Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(&script)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| format!("cannot run osascript: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            // -128 = "User canceled."
            if err.contains("-128") {
                return Ok(None);
            }
            return Err(format!("folder picker failed: {}", err.trim()));
        }
        Ok(trim_picked_path(&String::from_utf8_lossy(&out.stdout)))
    }
    #[cfg(target_os = "linux")]
    {
        let mut d = rfd::AsyncFileDialog::new();
        if let Some(t) = title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            d = d.set_title(t);
        }
        Ok(d.pick_folder()
            .await
            .map(|f| f.path().display().to_string()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = title;
        Err("there is no folder picker on this system; enter the path manually".into())
    }
}

/// Quote `s` as an AppleScript string literal.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn applescript_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `POSIX path of` returns `/path/to/dir/\n`; drop the newline and the trailing slash.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn trim_picked_path(raw: &str) -> Option<String> {
    let p = raw.trim_end_matches(['\n', '\r']);
    if p.is_empty() {
        return None;
    }
    let trimmed = p.trim_end_matches('/');
    Some(if trimmed.is_empty() { "/" } else { trimmed }.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet_cfg(home: &std::path::Path) -> DaemonConfig {
        let mut cfg = DaemonConfig::for_home(home);
        cfg.hub_endpoint_id = None;
        cfg.hub_endpoint_file = None;
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.host_sandboxes = false;
        cfg.code_root = home.join("code");
        cfg
    }

    /// Two apps on one data folder, the first runs the node; when it quits the second takes
    /// over (auto) and a third that only uses turnoutd says it's missing (external).
    #[tokio::test]
    async fn in_app_external_takeover_and_absent() {
        let home = tempfile::tempdir().unwrap();
        let cfg = quiet_cfg(home.path());
        let a = DaemonState::new(NodeMode::Auto, cfg.state_dir());
        a.tick(&cfg).await;
        let v = a.view();
        assert_eq!(v.mode, "in_app", "{v:?}");
        assert_eq!(v.pid, Some(std::process::id()));
        assert_eq!(v.socket, Some(cfg.socket_path().display().to_string()));
        assert_eq!(v.hub_online, Some(false));
        assert!(
            v.label()
                .starts_with("Node: runs in this app · Hub not connected"),
            "{}",
            v.label()
        );
        assert_eq!(a.socket(), Some(cfg.socket_path()));

        let b = DaemonState::new(NodeMode::Auto, cfg.state_dir());
        b.tick(&cfg).await;
        let v = b.view();
        assert_eq!(v.mode, "external", "{v:?}");
        assert_eq!(v.state_dir, Some(cfg.state_dir().display().to_string()));
        assert_eq!(v.build.as_deref(), Some(turnout_daemon::BUILD));
        assert!(v.warnings.is_empty() && v.problem.is_none());

        let c = DaemonState::new(NodeMode::External, cfg.state_dir());
        c.tick(&cfg).await;
        assert_eq!(c.view().mode, "external");

        a.shutdown().await;
        assert_eq!(a.view().mode, "stopped");
        // Quitting: nothing starts again.
        a.tick(&cfg).await;
        assert_eq!(a.view().mode, "stopped");

        c.tick(&cfg).await;
        let v = c.view();
        assert_eq!(v.mode, "absent", "{v:?}");
        assert!(v.problem.unwrap().contains("No turnoutd is running"));
        assert_eq!(c.socket(), None);

        b.tick(&cfg).await;
        assert_eq!(b.view().mode, "in_app", "{:?}", b.view());
        c.tick(&cfg).await;
        assert_eq!(c.view().mode, "external");
        b.shutdown().await;

        let off = DaemonState::new(NodeMode::Off, cfg.state_dir());
        off.tick(&cfg).await;
        assert_eq!(off.view().mode, "off");
        assert_eq!(off.view().label(), "Node: off (viewer only)");
    }

    #[test]
    fn applescript_quoting() {
        assert_eq!(applescript_string("Pick"), "\"Pick\"");
        assert_eq!(applescript_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(applescript_string("x\ny"), "\"x y\"");
    }

    #[test]
    fn node_id_survives_a_failed_poll() {
        let state = DaemonState::new(NodeMode::Auto, "/s".into());
        assert_eq!(state.view().label(), "Node: starting…");
        assert_eq!(DaemonStatusView::default().label(), "Node: starting…");
        assert_eq!(state.view().node_id, None);
        state.set_polled(Some(
            &serde_json::json!({"hub_online": true, "node_id": "n1"}),
        ));
        state.set_polled(None);
        assert_eq!(state.view().hub_online, None);
        assert_eq!(state.view().node_id.as_deref(), Some("n1"));
    }

    #[test]
    fn picked_path_trimming() {
        assert_eq!(
            trim_picked_path("/Users/me/code/\n").as_deref(),
            Some("/Users/me/code")
        );
        assert_eq!(trim_picked_path("/\n").as_deref(), Some("/"));
        assert_eq!(trim_picked_path("\n"), None);
    }

    #[tokio::test]
    async fn settings_fallback_without_daemon() {
        let tmp = std::env::temp_dir().join(format!("turnout-desktop-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let mut cfg = DaemonConfig::for_home(tmp.join("home"));
        cfg.code_root = tmp.join("code");
        cfg.worktree_root = None;
        let s = get_local_settings(&cfg, None).await.unwrap();
        assert_eq!(s["worktree_root"], serde_json::Value::Null);
        assert_eq!(s["restart_required"], false);
        let wt = tmp.join("trees");
        let s = update_local_settings(
            &cfg,
            None,
            UpdateNodeConfigRequest {
                worktree_root: Some(wt.display().to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(s["worktree_root"], wt.display().to_string());
        let again = get_local_settings(&cfg, None).await.unwrap();
        assert_eq!(again["worktree_root"], wt.display().to_string());
        assert!(
            update_local_settings(
                &cfg,
                None,
                UpdateNodeConfigRequest {
                    hub_url: Some("nope".into()),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
