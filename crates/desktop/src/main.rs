//! Turnout Code desktop (Tauri v2). OWNER: W5.
//!
//! * The window shows the web UI bundled into the app, with or without a Hub ([`connect`]): it
//!   talks to the Hub cross-origin when it answers, and reads this computer's folders, artifacts
//!   and chats through the daemon (`local_view`) when it doesn't.
//! * Smart Attach (blueprint §3): [`daemon::DaemonState::tick`] looks every few seconds and uses a
//!   running `turnoutd`, else runs the node in-process (per the app setting `node`: `auto`,
//!   `external`, `off`, [`prefs`]). The in-process handle is stopped on real quit (tray → Quit,
//!   Cmd+Q, SIGTERM / SIGINT / SIGHUP, e.g. at logout).
//! * Closing the window hides it to the system tray (`close_to_tray`, else it quits); the tray
//!   menu has Open / Status / Quit. One app per data folder ([`single`]): starting it again shows
//!   the window. `--autostart` (the login item, [`autostart`]) and `--hidden` start it in the tray.
//! * Loads `.env` (dotenvy) like `turnoutd`; first-time Hub enrollment is handled by the
//!   daemon (`TURNOUT_JOIN_TOKEN`, or auto-enroll with `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN`).
//! * IPC command `daemon_status` → [`daemon::DaemonStatusView`] (which node, its pid, data folder,
//!   build, problems); the tray label says the same in one line. `get_app_settings` /
//!   `update_app_settings({ patch })` → [`prefs::AppSettings`].
//! * Local Daemon settings + local folders (Settings page / "add existing project"):
//!   `get_local_settings`, `update_local_settings({ patch })` (daemon IPC, else
//!   `node.toml` directly), `inspect_local_dir({ path })`,
//!   `pick_folder({ title? })` (macOS `osascript`, Linux desktop portal; `null` = cancelled).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod connect;
mod daemon;
mod dashboards;
mod links;
#[cfg(target_os = "linux")]
mod linux_menu;
mod menu;
mod prefs;
mod scale;
mod shell_env;
mod single;
mod titlebar;

use std::sync::atomic::{AtomicBool, Ordering};

use daemon::{DaemonState, DaemonStatusView, DesktopConfig};
use prefs::{AppSettings, AppSettingsPatch, Prefs};
use tauri::{
    AppHandle, Manager, RunEvent, WindowEvent, Wry,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use turnout_protocol::api::UpdateNodeConfigRequest;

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

/// Effective Local Daemon settings (`NodeConfigView` JSON).
#[tauri::command]
async fn get_local_settings(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
) -> Result<serde_json::Value, String> {
    daemon::get_local_settings(&cfg.0, state.socket().as_deref()).await
}

/// Validate + save an `UpdateNodeConfigRequest` to `node.toml`; returns `NodeConfigView` JSON.
#[tauri::command]
async fn update_local_settings(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
    patch: UpdateNodeConfigRequest,
) -> Result<serde_json::Value, String> {
    daemon::update_local_settings(&cfg.0, state.socket().as_deref(), patch).await
}

/// The app's own settings ([`prefs`]).
#[tauri::command]
async fn get_app_settings(prefs: tauri::State<'_, Prefs>) -> Result<AppSettings, String> {
    Ok(prefs.get())
}

#[tauri::command]
async fn update_app_settings(
    prefs: tauri::State<'_, Prefs>,
    patch: AppSettingsPatch,
) -> Result<AppSettings, String> {
    prefs.update(&patch)
}

/// Inspect a local folder (`LocalDirInfo` JSON). Runs locally; no daemon needed.
#[tauri::command]
async fn inspect_local_dir(path: String) -> Result<turnout_daemon::ipc::LocalDirInfo, String> {
    turnout_daemon::ipc::inspect_local_dir(&path)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Per-project remembered main folders on this computer (`{ [project_id]: path }`).
#[tauri::command]
async fn get_project_folders(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
) -> Result<serde_json::Value, String> {
    daemon::get_project_folders(&cfg.0, state.socket().as_deref()).await
}

/// Remember (or clear when `path` is `None`/empty) a project's main folder on this computer.
#[tauri::command]
async fn set_project_folder(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
    project_id: turnout_protocol::ids::ProjectId,
    path: Option<String>,
    seed_hub: Option<bool>,
) -> Result<Option<String>, String> {
    daemon::set_project_folder(
        &cfg.0,
        state.socket().as_deref(),
        project_id,
        path,
        seed_hub.unwrap_or(false),
    )
    .await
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

fn refresh_status(app: &AppHandle, last: &mut String) {
    let label = app.state::<DaemonState>().view().label();
    if *last == label {
        return;
    }
    if let Some(item) = app.try_state::<StatusItem>() {
        let _ = item.0.set_text(&label);
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(format!("Turnout Code — {label}")));
    }
    *last = label;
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
        DaemonStatusView::default().label(),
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
            "status" => show_main(app, Some("#/settings/local")),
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
    // macOS GUI launches inherit `/usr/bin:/bin:/usr/sbin:/sbin`; hydrate from the login shell
    // before loading config or starting any threads.
    shell_env::hydrate_macos_path();
    // Same as turnoutd/hub/cli: `.env` (cwd or a parent) unless `TURNOUT_NO_DOTENV=1`.
    let dotenv_path = if turnout_protocol::layered::env_switch("no_dotenv").unwrap_or(false) {
        None
    } else {
        dotenvy::dotenv().ok()
    };
    turnout_daemon::child_env::init(dotenv_path.as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    // Strict precedence: built-in defaults < node.toml < env (+ `.env`).
    let daemon_cfg = turnout_daemon::config::DaemonConfig::from_env(dotenv_path.as_deref());
    let prefs = Prefs::load(&daemon_cfg.config_dir());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let at_login = args.iter().any(|a| a == "--autostart");
    let hidden = args.iter().any(|a| a == "--hidden") || (at_login && prefs.start_hidden());
    let first = match single::claim(&daemon_cfg.runtime_dir(), !at_login) {
        single::Instance::First(first) => first,
        single::Instance::Other => {
            tracing::info!("Turnout Code already runs; showed its window");
            return;
        }
    };
    tracing::info!(
        node = prefs.started_with.as_str(),
        hidden,
        build = turnout_daemon::BUILD,
        "Turnout Code starting"
    );
    autostart::refresh();
    #[cfg(target_os = "linux")]
    scale::before_gtk();

    let app = tauri::Builder::default()
        .manage(DaemonState::new(prefs.started_with, daemon_cfg.state_dir()))
        .manage(Quitting::default())
        .manage(DesktopConfig(daemon_cfg.clone()))
        .manage(prefs)
        .manage(dashboards::Dashboards::default())
        // A dashboard's page from the files on this computer (`dashboards.rs`).
        .register_asynchronous_uri_scheme_protocol(dashboards::SCHEME, |ctx, request, respond| {
            dashboards::handle(ctx.app_handle(), request, respond)
        })
        .invoke_handler(tauri::generate_handler![
            connect::hub_address,
            connect::local_view,
            daemon_status,
            get_local_settings,
            update_local_settings,
            get_app_settings,
            update_app_settings,
            inspect_local_dir,
            get_project_folders,
            set_project_folder,
            pick_folder,
            dashboards::dashboard_frame_url,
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
                .visible(!hidden)
                .inner_size(config.width * zoom, config.height * zoom)
                .min_inner_size(min.0 * zoom, min.1 * zoom)
                .on_new_window(|url, _| links::open(url))
                // Dictation in the message bars (apps/web/src/features/voice). Only allow our own UI origin.
                .on_permission_request(|req, kind| match kind {
                    tauri::webview::PermissionKind::Microphone => {
                        let allowed = req.url().is_ok_and(|url| {
                            matches!(url.scheme(), "tauri" | "http" | "https")
                                && url.host_str().is_some_and(|h| {
                                    h == "tauri.localhost" || h == "localhost" || h == "127.0.0.1"
                                })
                        });
                        if allowed {
                            tauri::webview::PermissionResponse::Allow
                        } else {
                            tauri::webview::PermissionResponse::Deny
                        }
                    }
                    _ => tauri::webview::PermissionResponse::Default,
                })
                .build()?;
            #[cfg(target_os = "linux")]
            set_up_webkit(&window);
            #[cfg(target_os = "linux")]
            scale::follow(window, min);
            #[cfg(not(target_os = "linux"))]
            let _ = (window, min);
            if let Err(e) = connect::use_dev_ui(app.handle()) {
                tracing::error!(error = %e, "TURNOUT_DESKTOP_URL: showing the bundled UI instead");
            }
            build_tray(app.handle())?;
            menu::install(app.handle())?;
            let shower = app.handle().clone();
            first.serve(move || show_main(&shower, None));
            #[cfg(unix)]
            quit_on_signals(app.handle().clone());
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                // Which node, kept current; the tray says which and whether it reached the Hub.
                let mut last = String::new();
                loop {
                    if handle.state::<Quitting>().0.load(Ordering::SeqCst) {
                        break;
                    }
                    let next = handle.state::<DaemonState>().tick(&daemon_cfg).await;
                    refresh_status(&handle, &mut last);
                    tokio::time::sleep(next).await;
                }
            });
            Ok(())
        })
        .on_menu_event(menu::handle_event)
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN_WINDOW
                && !window
                    .app_handle()
                    .state::<Quitting>()
                    .0
                    .load(Ordering::SeqCst)
            {
                api.prevent_close();
                if window.app_handle().state::<Prefs>().close_to_tray() {
                    // Hide to tray; the node keeps serving chats in the background.
                    let _ = window.hide();
                } else {
                    quit(window.app_handle());
                }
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

/// SIGTERM (logout, shutdown, `kill`), SIGINT and SIGHUP quit like the tray's Quit, so the
/// in-app node stops cleanly instead of dying with the process.
#[cfg(unix)]
fn quit_on_signals(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        ) else {
            tracing::warn!("cannot listen for signals");
            return;
        };
        let name = tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
            _ = hup.recv() => "SIGHUP",
        };
        tracing::info!(signal = name, "quitting");
        quit(&app);
    });
}

/// WebKitGTK only offers `getUserMedia` with MediaStream turned on. Keep smooth scrolling and GPU
/// hardware acceleration enabled so discrete wheel steps and long conversations composite smoothly
/// on the GPU instead of software-rasterizing on the CPU (respects `WEBKIT_DISABLE_COMPOSITING_MODE`).
#[cfg(target_os = "linux")]
fn set_up_webkit(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|w| {
        use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
        if let Some(settings) = WebViewExt::settings(&w.inner()) {
            settings.set_enable_media_stream(true);
            settings.set_enable_smooth_scrolling(true);
            settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Always);
            // Debug builds: the page's console goes to the terminal.
            settings.set_enable_write_console_messages_to_stdout(cfg!(debug_assertions));
        }
    });
}
