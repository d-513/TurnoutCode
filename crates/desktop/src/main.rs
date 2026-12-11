//! Turnout Code desktop (Tauri v2). OWNER: W5.
//!
//! * Loads `apps/web` (devUrl in dev, `apps/web/dist` in release). The web UI talks to the
//!   Hub over HTTP/WS; Tauri IPC is only for OS plumbing (tray, windows, daemon attach).
//! * Smart Attach (blueprint §3): `turnout_daemon::smart_attach` attaches to a standalone
//!   `turnoutd` via `~/.turnout/daemon.sock`, else runs the daemon in-process; closing the
//!   window minimizes to the tray instead of quitting.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;

fn main() {
    tracing_subscriber::fmt().with_env_filter("info").init();
    let daemon_cfg = turnout_daemon::config::DaemonConfig::parse_from(["turnout-desktop"]);

    tauri::Builder::default()
        .setup(move |_app| {
            let cfg = daemon_cfg.clone();
            tauri::async_runtime::spawn(async move {
                match turnout_daemon::smart_attach(cfg).await {
                    Ok(turnout_daemon::Attach::External { socket }) => {
                        tracing::info!(socket = %socket.display(), "attached to running turnoutd")
                    }
                    Ok(turnout_daemon::Attach::InProcess(_handle)) => {
                        // TODO(W5): keep handle in app state; stop on real quit.
                        tracing::info!("started in-process turnoutd")
                    }
                    Err(e) => tracing::error!(error = ?e, "smart attach failed"),
                }
            });
            // TODO(W5): tray icon + hide-on-close.
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Turnout Code desktop");
}
