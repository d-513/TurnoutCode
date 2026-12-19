//! Turnout Code desktop (Tauri v2). OWNER: W5.
//!
//! * The window shows the web UI bundled into the app, with or without a Hub ([`connect`]): it
//!   talks to the Hub cross-origin when it answers, and reads this computer's folders, artifacts
//!   and chats through the daemon (`local_view`) when it doesn't.
//! * Smart Attach (blueprint §3): `turnout_daemon::smart_attach` attaches to a standalone
//!   `turnoutd` via `daemon.sock`, else runs the daemon in-process. The handle is
//!   kept in [`daemon::DaemonState`] and stopped on real quit (tray → Quit, Cmd+Q, signals).
//! * Closing the window hides it to the system tray; the tray menu has Open / Status / Quit.
//! * Loads `.env` (dotenvy) like `turnoutd`; first-time Hub enrollment is handled by the
//!   daemon (`TURNOUT_JOIN_TOKEN`, or auto-enroll with `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN`).
//! * IPC command `daemon_status` → [`daemon::DaemonStatusView`] JSON (`{ mode: ..., hub_online, node_id }`);
//!   the tray label shows whether the daemon is connected to the Hub.
//! * Local Daemon settings + local folders (Settings page / "add existing project"):
//!   `get_local_settings`, `update_local_settings({ patch })` (daemon IPC, else
//!   `settings.json` directly), `inspect_local_dir({ path })`,
//!   `pick_folder({ title? })` (macOS `osascript`, Linux desktop portal; `null` = cancelled).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod connect;
mod daemon;
mod links;
mod scale;
mod titlebar;

use std::sync::atomic::{AtomicBool, Ordering};

use daemon::{DaemonState, DaemonStatus, DaemonStatusView, DesktopConfig};
use tauri::{
    AppHandle, Manager, RunEvent, WindowEvent, Wry,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use turnout_daemon::config::LocalSettingsPatch;

const MAIN_WINDOW: &str = "main";
const TRAY_ID: &str = "turnout-tray";

/// Set once a real quit starts so window-close stops meaning "hide to tray".
#[derive(Default)]
struct Quitting(AtomicBool);

/// Tray "Status" item, retitled whenever the daemon state changes.
struct StatusItem(MenuItem<Wry>);

#[tauri::command]
fn daemon_status(state: tauri::State<'_, DaemonState>) -> DaemonStatusView {
    state.view()
}

/// Effective Local Daemon settings (`LocalSettings` JSON).
#[tauri::command]
async fn get_local_settings(
    cfg: tauri::State<'_, DesktopConfig>,
) -> Result<serde_json::Value, String> {
    daemon::get_local_settings(&cfg.0).await
}

/// Validate + save a `LocalSettingsPatch`; returns the updated `LocalSettings` JSON.
#[tauri::command]
async fn update_local_settings(
    cfg: tauri::State<'_, DesktopConfig>,
    patch: LocalSettingsPatch,
) -> Result<serde_json::Value, String> {
    daemon::update_local_settings(&cfg.0, patch).await
}

/// Inspect a local folder (`LocalDirInfo` JSON). Runs locally; no daemon needed.
#[tauri::command]
async fn inspect_local_dir(path: String) -> Result<turnout_daemon::ipc::LocalDirInfo, String> {
    turnout_daemon::ipc::inspect_local_dir(&path)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Native folder picker; `None` when the user cancels.
#[tauri::command]
async fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    daemon::pick_folder(title).await
}

fn show_main(app: &AppHandle, hash: Option<&str>) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let Some(h) = hash {
            let _ = w.eval(format!(
                "location.hash = {}",
                serde_json::to_string(h).unwrap_or_default()
            ));
        }
    }
}

fn refresh_status(app: &AppHandle) {
    let status = app.state::<DaemonState>().view();
    if let Some(item) = app.try_state::<StatusItem>() {
        let _ = item.0.set_text(status.label());
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(format!("Turnout Code — {}", status.label())));
    }
}

/// Stop the in-process daemon, then exit. Safe to call more than once.
fn quit(app: &AppHandle) {
    if app.state::<Quitting>().0.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<DaemonState>().shutdown().await;
        app.exit(0);
    });
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Turnout", true, None::<&str>)?;
    let status = MenuItem::with_id(
        app,
        "status",
        DaemonStatus::Starting.label(),
        true,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit Turnout", true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &status,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;
    app.manage(StatusItem(status));

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Turnout Code")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app, None),
            "status" => show_main(app, Some("#/nodes")),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle(), None);
            }
        });
    if cfg!(target_os = "macos") {
        // The mark alone; the menu bar colours it.
        tray = tray.icon_templated(tauri::include_image!("icons/tray.png"));
    } else if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn main() {
    // Started as a chat network's helper (`turnout_daemon::runner::netns`)?
    turnout_daemon::runner::netns::helper_if_asked();
    // Same as turnoutd/hub/cli: `.env` (cwd or a parent) so `cargo run -p turnout-desktop`
    // gets TURNOUT_HOME / TURNOUT_HUB_* / TURNOUT_API_TOKEN without going through `make`.
    let dotenv_path = dotenvy::dotenv().ok();
    turnout_daemon::child_env::init(dotenv_path.as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    // Env + `.env` + in-app overrides from `settings.json`.
    let daemon_cfg = turnout_daemon::config::DaemonConfig::from_env(dotenv_path.as_deref());
    #[cfg(target_os = "linux")]
    scale::before_gtk();

    let app = tauri::Builder::default()
        .manage(DaemonState::default())
        .manage(Quitting::default())
        .manage(DesktopConfig(daemon_cfg.clone()))
        .invoke_handler(tauri::generate_handler![
            connect::hub_address,
            connect::local_view,
            daemon_status,
            get_local_settings,
            update_local_settings,
            inspect_local_dir,
            pick_folder,
            titlebar::window_buttons
        ])
        .setup(move |app| {
            #[cfg(target_os = "linux")]
            titlebar::follow_desktop();
            let config = app.config().app.windows[0].clone();
            #[cfg(target_os = "linux")]
            let zoom = scale::start();
            #[cfg(not(target_os = "linux"))]
            let zoom = 1.0;
            let min = (
                config.min_width.unwrap_or(0.0),
                config.min_height.unwrap_or(0.0),
            );
            // Sizes are the page's: on Xwayland a window pixel is a screen pixel, not a page pixel.
            let window = tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
                .inner_size(config.width * zoom, config.height * zoom)
                .min_inner_size(min.0 * zoom, min.1 * zoom)
                .on_new_window(|url, _| links::open(url))
                // Dictation in the message bars (apps/web/src/features/voice). Only our own UI runs in this window.
                .on_permission_request(|_, kind| match kind {
                    tauri::webview::PermissionKind::Microphone => {
                        tauri::webview::PermissionResponse::Allow
                    }
                    _ => tauri::webview::PermissionResponse::Default,
                })
                .build()?;
            #[cfg(target_os = "linux")]
            enable_microphone(&window);
            #[cfg(target_os = "linux")]
            scale::follow(window, min);
            #[cfg(not(target_os = "linux"))]
            let _ = (window, min);
            if let Err(e) = connect::use_dev_ui(app.handle()) {
                tracing::error!(error = %e, "TURNOUT_DESKTOP_URL: showing the bundled UI instead");
            }
            build_tray(app.handle())?;
            let handle = app.handle().clone();
            let socket = daemon_cfg.socket_path();
            tauri::async_runtime::spawn(async move {
                let result = turnout_daemon::smart_attach(daemon_cfg).await;
                handle.state::<DaemonState>().set_attached(result);
                // Keep the tray label honest: daemon liveness + whether it reached the Hub.
                loop {
                    let status = turnout_daemon::ipc::request(
                        &socket,
                        &turnout_daemon::ipc::IpcRequest::Status,
                    )
                    .await
                    .ok();
                    handle
                        .state::<DaemonState>()
                        .set_polled(status.as_ref().map(|r| &r.result));
                    refresh_status(&handle);
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    if handle.state::<Quitting>().0.load(Ordering::SeqCst) {
                        break;
                    }
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN_WINDOW
                && !window
                    .app_handle()
                    .state::<Quitting>()
                    .0
                    .load(Ordering::SeqCst)
            {
                // Hide to tray; the daemon keeps serving blocks in the background.
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Turnout Code desktop");

    app.run(|app, event| match event {
        // Cmd+Q / OS logout etc.: route through the same graceful path.
        RunEvent::ExitRequested { api, .. }
            if !app.state::<Quitting>().0.load(Ordering::SeqCst) =>
        {
            api.prevent_exit();
            quit(app);
        }
        RunEvent::Exit => {
            // Last resort if exit bypassed `quit` (no-op when already stopped).
            tauri::async_runtime::block_on(app.state::<DaemonState>().shutdown());
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main(app, None),
        _ => {}
    });
}

/// WebKitGTK only offers `getUserMedia` with MediaStream turned on.
#[cfg(target_os = "linux")]
fn enable_microphone(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|w| {
        use webkit2gtk::{SettingsExt, WebViewExt};
        if let Some(settings) = WebViewExt::settings(&w.inner()) {
            settings.set_enable_media_stream(true);
            // Debug builds: the page's console goes to the terminal.
            settings.set_enable_write_console_messages_to_stdout(cfg!(debug_assertions));
        }
    });
}
