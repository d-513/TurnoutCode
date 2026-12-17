//! Smart Attach state held by the desktop app for its whole lifetime.
//!
//! The in-process [`DaemonHandle`] (if any) lives here so it keeps running while the window
//! is hidden to the tray, and is stopped exactly once on real quit.

use std::{path::PathBuf, sync::Mutex, time::Duration};

use serde::Serialize;
use turnout_daemon::{Attach, DaemonHandle};

/// How long quit waits for the in-process daemon to flush and stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

enum Inner {
    Starting,
    External { socket: PathBuf },
    InProcess(DaemonHandle),
    Failed(String),
    Stopped,
}

/// Snapshot for the tray label and the `daemon_status` IPC command.
#[derive(Clone, Debug, Serialize)]
pub struct DaemonStatusView {
    #[serde(flatten)]
    pub status: DaemonStatus,
    /// Daemon's Hub link (from its IPC `status`); `None` = unknown / daemon not answering.
    pub hub_online: Option<bool>,
    /// This computer's node on the Hub; `None` until the daemon has joined.
    pub node_id: Option<String>,
}

/// Last answer of the daemon's IPC `status`.
#[derive(Clone, Debug, Default)]
struct Polled {
    hub_online: Option<bool>,
    node_id: Option<String>,
}

impl DaemonStatusView {
    pub fn label(&self) -> String {
        let base = self.status.label();
        match (&self.status, self.hub_online) {
            (
                DaemonStatus::External { .. } | DaemonStatus::InProcess { running: true },
                Some(true),
            ) => {
                format!("{base} · Hub connected")
            }
            (
                DaemonStatus::External { .. } | DaemonStatus::InProcess { running: true },
                Some(false),
            ) => {
                format!("{base} · not connected to Hub")
            }
            _ => base,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DaemonStatus {
    Starting,
    External { socket: String },
    InProcess { running: bool },
    Failed { error: String },
    Stopped,
}

impl DaemonStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Starting => "Daemon: starting…".into(),
            Self::External { .. } => "Daemon: attached to turnoutd".into(),
            Self::InProcess { running: true } => "Daemon: running in-app".into(),
            Self::InProcess { running: false } => "Daemon: in-app (exited)".into(),
            Self::Failed { .. } => "Daemon: failed to start".into(),
            Self::Stopped => "Daemon: stopped".into(),
        }
    }
}

pub struct DaemonState(Mutex<Inner>, Mutex<Polled>);

impl Default for DaemonState {
    fn default() -> Self {
        Self(Mutex::new(Inner::Starting), Mutex::default())
    }
}

impl DaemonState {
    pub fn set_attached(&self, result: anyhow::Result<Attach>) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*g, Inner::Stopped) {
            // Quit raced ahead of attach: don't leave a late in-process daemon running.
            if let Ok(Attach::InProcess(handle)) = result {
                handle.shutdown.cancel();
            }
            return;
        }
        *g = match result {
            Ok(Attach::External { socket }) => {
                tracing::info!(socket = %socket.display(), "attached to running turnoutd");
                Inner::External { socket }
            }
            Ok(Attach::InProcess(handle)) => {
                tracing::info!("started in-process turnoutd");
                Inner::InProcess(handle)
            }
            Err(e) => {
                tracing::error!(error = ?e, "smart attach failed");
                Inner::Failed(format!("{e:#}"))
            }
        };
    }

    /// Record the daemon's IPC `status` (`None` = it didn't answer).
    pub fn set_polled(&self, status: Option<&serde_json::Value>) {
        let mut p = self.1.lock().unwrap_or_else(|e| e.into_inner());
        p.hub_online = status.and_then(|s| s["hub_online"].as_bool());
        // Who we are doesn't change because one poll failed.
        if let Some(s) = status {
            p.node_id = s["node_id"].as_str().map(str::to_owned);
        }
    }

    pub fn view(&self) -> DaemonStatusView {
        let polled = self.1.lock().unwrap_or_else(|e| e.into_inner()).clone();
        DaemonStatusView {
            status: self.status(),
            hub_online: polled.hub_online,
            node_id: polled.node_id,
        }
    }

    pub fn status(&self) -> DaemonStatus {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match &*g {
            Inner::Starting => DaemonStatus::Starting,
            Inner::External { socket } => DaemonStatus::External {
                socket: socket.display().to_string(),
            },
            Inner::InProcess(h) => DaemonStatus::InProcess {
                running: !h.join.is_finished(),
            },
            Inner::Failed(e) => DaemonStatus::Failed { error: e.clone() },
            Inner::Stopped => DaemonStatus::Stopped,
        }
    }

    /// Stop the in-process daemon (no-op when attached externally). Idempotent.
    pub async fn shutdown(&self) {
        let prev = {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, Inner::Stopped)
        };
        if let Inner::InProcess(handle) = prev {
            tracing::info!("stopping in-process turnoutd");
            match tokio::time::timeout(STOP_TIMEOUT, handle.stop()).await {
                Ok(Ok(())) => tracing::info!("in-process turnoutd stopped"),
                Ok(Err(e)) => tracing::warn!(error = ?e, "in-process turnoutd exited with error"),
                Err(_) => {
                    tracing::warn!("in-process turnoutd did not stop within {STOP_TIMEOUT:?}")
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Local Daemon settings + local folder helpers (Tauri commands in `main.rs`)
// ---------------------------------------------------------------------------------------

use turnout_daemon::config::{DaemonConfig, LocalSettingsPatch, SettingsStore};
use turnout_daemon::ipc::{self, IpcRequest};

/// Desktop's view of the daemon config (env + `.env` + `settings.json`), used to find
/// `daemon.sock` and as the fallback when no daemon answers.
pub struct DesktopConfig(pub DaemonConfig);

/// Send `req` to the daemon; `Ok(None)` when no daemon answers (caller falls back).
async fn via_daemon(
    cfg: &DaemonConfig,
    req: &IpcRequest,
) -> Result<Option<serde_json::Value>, String> {
    let socket = cfg.socket_path();
    if !ipc::probe(&socket).await {
        return Ok(None);
    }
    match ipc::request(&socket, req).await {
        Ok(r) if r.ok => Ok(Some(r.result)),
        Ok(r) => Err(r.error.unwrap_or_else(|| "daemon error".into())),
        // Daemon vanished between probe and request: use the fallback.
        Err(_) => Ok(None),
    }
}

/// Effective settings from the running daemon, else straight from `settings.json`.
pub async fn get_local_settings(cfg: &DaemonConfig) -> Result<serde_json::Value, String> {
    if let Some(v) = via_daemon(cfg, &IpcRequest::GetSettings).await? {
        return Ok(v);
    }
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || SettingsStore::new(&cfg, false).get())
        .await
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
}

/// Save via the running daemon (applies live), else write `settings.json` directly
/// (picked up when the daemon next starts).
pub async fn update_local_settings(
    cfg: &DaemonConfig,
    patch: LocalSettingsPatch,
) -> Result<serde_json::Value, String> {
    let req = IpcRequest::UpdateSettings {
        patch: patch.clone(),
    };
    if let Some(v) = via_daemon(cfg, &req).await? {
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
    query: turnout_daemon::local_view::LocalQuery,
) -> Result<serde_json::Value, String> {
    let req = IpcRequest::Local {
        query: query.clone(),
    };
    if let Some(v) = via_daemon(cfg, &req).await? {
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

    #[test]
    fn applescript_quoting() {
        assert_eq!(applescript_string("Pick"), "\"Pick\"");
        assert_eq!(applescript_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(applescript_string("x\ny"), "\"x y\"");
    }

    #[test]
    fn node_id_survives_a_failed_poll() {
        let state = DaemonState::default();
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
        let s = get_local_settings(&cfg).await.unwrap();
        assert_eq!(s["worktree_root"], serde_json::Value::Null);
        assert_eq!(s["restart_required"], false);
        let wt = tmp.join("trees");
        let s = update_local_settings(
            &cfg,
            LocalSettingsPatch {
                worktree_root: Some(wt.display().to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(s["worktree_root"], wt.display().to_string());
        let again = get_local_settings(&cfg).await.unwrap();
        assert_eq!(again["worktree_root"], wt.display().to_string());
        assert!(
            update_local_settings(
                &cfg,
                LocalSettingsPatch {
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
