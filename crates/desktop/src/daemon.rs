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

pub struct DaemonState(Mutex<Inner>);

impl Default for DaemonState {
    fn default() -> Self {
        Self(Mutex::new(Inner::Starting))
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
