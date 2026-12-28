//! Native application menu bar.
//!
//! * **macOS**: attaches a native AppKit menu bar via Tauri (`app.set_menu`) so macOS shortcuts
//!   (`Cmd+C/V/X/A/Z`, Hide, Minimize, Zoom, Fullscreen) work cleanly in the global top bar.
//! * **Linux**: never calls `app.set_menu` (which would draw an in-window `gtk::MenuBar` above
//!   the frameless webview). Instead, [`crate::linux_menu`] exports `com.canonical.dbusmenu` to
//!   global menu bars (KDE Plasma on Wayland & X11/Xwayland, XFCE/MATE/Budgie, Unity) and
//!   handles app keyboard shortcuts on the GTK window. Desktops without a global bar show no
//!   menubar at all.
//!
//! App-specific actions emit [`EVENT_NAME`] to the main webview (`apps/web/src/lib/desktopMenu.ts`).

use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{AppHandle, Emitter, Manager, menu::MenuEvent};
#[cfg(target_os = "macos")]
use tauri::{
    Wry,
    menu::{AboutMetadataBuilder, Menu, MenuBuilder, MenuItem, SubmenuBuilder},
};

/// Tauri event emitted to the main webview when a custom menu item is triggered.
pub const EVENT_NAME: &str = "turnout://menu";

const PREFIX: &str = "menu:";

pub(crate) const ID_SETTINGS: &str = "menu:settings";
pub(crate) const ID_NEW_CHAT: &str = "menu:new_chat";
pub(crate) const ID_PROJECTS: &str = "menu:projects";
pub(crate) const ID_NODES: &str = "menu:nodes";
pub(crate) const ID_PALETTE: &str = "menu:palette";
pub(crate) const ID_TOGGLE_SIDEBAR: &str = "menu:toggle_sidebar";
pub(crate) const ID_RELOAD: &str = "menu:reload";
pub(crate) const ID_ZOOM_RESET: &str = "menu:zoom_reset";
pub(crate) const ID_ZOOM_IN: &str = "menu:zoom_in";
pub(crate) const ID_ZOOM_OUT: &str = "menu:zoom_out";
pub(crate) const ID_BACK: &str = "menu:back";
pub(crate) const ID_FORWARD: &str = "menu:forward";
#[cfg(target_os = "linux")]
pub(crate) const ID_QUIT: &str = "menu:quit";
#[cfg(target_os = "linux")]
pub(crate) const ID_FULLSCREEN: &str = "menu:fullscreen";
#[cfg(target_os = "linux")]
pub(crate) const ID_CLOSE_WINDOW: &str = "menu:close_window";
#[cfg(target_os = "linux")]
pub(crate) const ID_MINIMIZE: &str = "menu:minimize";
#[cfg(target_os = "linux")]
pub(crate) const ID_MAXIMIZE: &str = "menu:maximize";
#[cfg(target_os = "linux")]
pub(crate) const ID_UNDO: &str = "menu:undo";
#[cfg(target_os = "linux")]
pub(crate) const ID_REDO: &str = "menu:redo";
#[cfg(target_os = "linux")]
pub(crate) const ID_CUT: &str = "menu:cut";
#[cfg(target_os = "linux")]
pub(crate) const ID_COPY: &str = "menu:copy";
#[cfg(target_os = "linux")]
pub(crate) const ID_PASTE: &str = "menu:paste";
#[cfg(target_os = "linux")]
pub(crate) const ID_SELECT_ALL: &str = "menu:select_all";

const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 2.5;
const ZOOM_STEP: f64 = 0.1;

/// User-selected webview zoom multiplier (1.0 = Actual Size).
static USER_ZOOM: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000); // 1.0_f64.to_bits()

/// Attach the platform's global application menu (never an in-window menubar).
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let menu = build_macos(app)?;
        app.set_menu(menu)?;
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_menu::install(app);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn build_macos(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    // --- File ---
    let new_chat = MenuItem::with_id(
        app,
        ID_NEW_CHAT,
        "New Chat",
        true,
        Some("CmdOrCtrl+Shift+N"),
    )?;
    let file_projects = MenuItem::with_id(app, ID_PROJECTS, "Projects", true, None::<&str>)?;
    let file_menu = SubmenuBuilder::new(app, "File")
        .item(&new_chat)
        .item(&file_projects)
        .separator()
        .close_window()
        .build()?;

    // --- Edit ---
    let edit_menu = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;

    // --- View ---
    let palette = MenuItem::with_id(
        app,
        ID_PALETTE,
        "Command Palette…",
        true,
        Some("CmdOrCtrl+K"),
    )?;
    // Bare `[` is handled by the webview only when not typing; binding it as an OS accelerator
    // would intercept `[` inside text inputs, code editors, and terminals.
    let toggle_sidebar =
        MenuItem::with_id(app, ID_TOGGLE_SIDEBAR, "Toggle Sidebar", true, None::<&str>)?;
    let reload = MenuItem::with_id(app, ID_RELOAD, "Reload", true, Some("CmdOrCtrl+R"))?;
    let zoom_reset =
        MenuItem::with_id(app, ID_ZOOM_RESET, "Actual Size", true, Some("CmdOrCtrl+0"))?;
    let zoom_in = MenuItem::with_id(app, ID_ZOOM_IN, "Zoom In", true, Some("CmdOrCtrl+="))?;
    let zoom_out = MenuItem::with_id(app, ID_ZOOM_OUT, "Zoom Out", true, Some("CmdOrCtrl+-"))?;
    let view_menu = SubmenuBuilder::new(app, "View")
        .item(&palette)
        .item(&toggle_sidebar)
        .separator()
        .item(&reload)
        .separator()
        .item(&zoom_reset)
        .item(&zoom_in)
        .item(&zoom_out)
        .separator()
        .fullscreen()
        .build()?;

    // --- Go ---
    let back = MenuItem::with_id(app, ID_BACK, "Back", true, Some("Cmd+["))?;
    let forward = MenuItem::with_id(app, ID_FORWARD, "Forward", true, Some("Cmd+]"))?;
    let go_projects = MenuItem::with_id(app, ID_PROJECTS, "Projects", true, None::<&str>)?;
    let go_nodes = MenuItem::with_id(app, ID_NODES, "Nodes", true, None::<&str>)?;
    let go_settings = MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, None::<&str>)?;
    let go_menu = SubmenuBuilder::new(app, "Go")
        .item(&back)
        .item(&forward)
        .separator()
        .item(&go_projects)
        .item(&go_nodes)
        .item(&go_settings)
        .build()?;

    // --- Window ---
    let window_menu = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .separator()
        .close_window()
        .build()?;

    let mut about_builder = AboutMetadataBuilder::new()
        .name(Some("Turnout Code"))
        .short_version(Some(env!("CARGO_PKG_VERSION")));
    if turnout_daemon::BUILD != "unknown" {
        about_builder = about_builder.version(Some(turnout_daemon::BUILD));
    }
    let about = about_builder.build();
    let app_settings = MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, Some("CmdOrCtrl+,"))?;
    let app_menu = SubmenuBuilder::new(app, "Turnout Code")
        .about(Some(about))
        .separator()
        .item(&app_settings)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .quit()
        .build()?;

    MenuBuilder::new(app)
        .items(&[
            &app_menu,
            &file_menu,
            &edit_menu,
            &view_menu,
            &go_menu,
            &window_menu,
        ])
        .build()
}

/// Handle clicks on custom application menu items (macOS Tauri menu events).
pub fn handle_event(app: &AppHandle, event: MenuEvent) {
    dispatch_id(app, event.id().as_ref());
}

/// Dispatch a menu item ID from either a native Tauri menu event, a Linux DBusMenu click, or a
/// Linux window keyboard shortcut. Must be called on the main thread when triggering GTK/WebKit
/// operations on Linux.
pub(crate) fn dispatch_id(app: &AppHandle, id: &str) {
    if !id.starts_with(PREFIX) {
        return;
    }
    match id {
        #[cfg(target_os = "linux")]
        ID_QUIT => crate::quit(app),
        #[cfg(target_os = "linux")]
        ID_FULLSCREEN => {
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                let is_fs = w.is_fullscreen().unwrap_or(false);
                let _ = w.set_fullscreen(!is_fs);
            }
        }
        #[cfg(target_os = "linux")]
        ID_CLOSE_WINDOW => {
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                let _ = w.close();
            }
        }
        #[cfg(target_os = "linux")]
        ID_MINIMIZE => {
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                let _ = w.minimize();
            }
        }
        #[cfg(target_os = "linux")]
        ID_MAXIMIZE => {
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                if w.is_maximized().unwrap_or(false) {
                    let _ = w.unmaximize();
                } else {
                    let _ = w.maximize();
                }
            }
        }
        #[cfg(target_os = "linux")]
        ID_UNDO => exec_edit(app, "Undo"),
        #[cfg(target_os = "linux")]
        ID_REDO => exec_edit(app, "Redo"),
        #[cfg(target_os = "linux")]
        ID_CUT => exec_edit(app, "Cut"),
        #[cfg(target_os = "linux")]
        ID_COPY => exec_edit(app, "Copy"),
        #[cfg(target_os = "linux")]
        ID_PASTE => exec_edit(app, "Paste"),
        #[cfg(target_os = "linux")]
        ID_SELECT_ALL => exec_edit(app, "SelectAll"),
        ID_RELOAD => {
            crate::show_main(app, None);
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                let _ = w.eval("location.reload()");
            }
        }
        ID_ZOOM_RESET => apply_zoom(app, None),
        ID_ZOOM_IN => apply_zoom(app, Some(ZOOM_STEP)),
        ID_ZOOM_OUT => apply_zoom(app, Some(-ZOOM_STEP)),
        _ => {
            if let Some(action) = action_for_id(id) {
                crate::show_main(app, None);
                let _ = app.emit_to(crate::MAIN_WINDOW, EVENT_NAME, action);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn exec_edit(app: &AppHandle, command: &'static str) {
    if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
        let _ = w.with_webview(move |wv| {
            use webkit2gtk::WebViewExt;
            wv.inner().execute_editing_command(command);
        });
    }
}

fn action_for_id(id: &str) -> Option<&'static str> {
    match id {
        ID_SETTINGS => Some("settings"),
        ID_NEW_CHAT => Some("new_chat"),
        ID_PROJECTS => Some("projects"),
        ID_NODES => Some("nodes"),
        ID_PALETTE => Some("palette"),
        ID_TOGGLE_SIDEBAR => Some("toggle_sidebar"),
        ID_BACK => Some("back"),
        ID_FORWARD => Some("forward"),
        _ => None,
    }
}

fn next_zoom(current: f64, delta: Option<f64>) -> f64 {
    let raw = match delta {
        None => 1.0,
        Some(d) => current + d,
    };
    let clamped = raw.clamp(ZOOM_MIN, ZOOM_MAX);
    (clamped * 100.0).round() / 100.0
}

fn apply_zoom(app: &AppHandle, delta: Option<f64>) {
    let current = f64::from_bits(USER_ZOOM.load(Ordering::Relaxed));
    let next = next_zoom(current, delta);
    USER_ZOOM.store(next.to_bits(), Ordering::Relaxed);
    if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
        #[cfg(target_os = "linux")]
        let factor = crate::scale::webkit_zoom_for(next);
        #[cfg(not(target_os = "linux"))]
        let factor = next;
        let _ = w.set_zoom(factor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_and_clamps() {
        assert_eq!(next_zoom(1.0, Some(ZOOM_STEP)), 1.1);
        assert_eq!(next_zoom(1.1, Some(-ZOOM_STEP)), 1.0);
        assert_eq!(next_zoom(1.5, None), 1.0);
        assert_eq!(next_zoom(ZOOM_MAX, Some(ZOOM_STEP)), ZOOM_MAX);
        assert_eq!(next_zoom(ZOOM_MIN, Some(-ZOOM_STEP)), ZOOM_MIN);
    }

    #[test]
    fn action_mapping_covers_webview_items() {
        assert_eq!(action_for_id(ID_NEW_CHAT), Some("new_chat"));
        assert_eq!(action_for_id(ID_SETTINGS), Some("settings"));
        assert_eq!(action_for_id(ID_PROJECTS), Some("projects"));
        assert_eq!(action_for_id(ID_NODES), Some("nodes"));
        assert_eq!(action_for_id(ID_PALETTE), Some("palette"));
        assert_eq!(action_for_id(ID_TOGGLE_SIDEBAR), Some("toggle_sidebar"));
        assert_eq!(action_for_id(ID_BACK), Some("back"));
        assert_eq!(action_for_id(ID_FORWARD), Some("forward"));
        // Tray IDs and native-only IDs do not map to webview events.
        assert_eq!(action_for_id("open"), None);
        assert_eq!(action_for_id("quit"), None);
        assert_eq!(action_for_id(ID_RELOAD), None);
    }
}
