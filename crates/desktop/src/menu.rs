//! Native macOS & Linux application menu bar (Tauri v2).
//!
//! Standard editing/window actions use Tauri's predefined native items so macOS
//! shortcuts (`Cmd+C/V/X/A/Z`, Hide, Minimize, Zoom, Fullscreen) work cleanly
//! inside the webview. App-specific actions emit [`EVENT_NAME`] to the main
//! webview (`apps/web/src/lib/desktopMenu.ts`).

use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{
    AppHandle, Emitter, Manager, Wry,
    menu::{AboutMetadataBuilder, Menu, MenuBuilder, MenuEvent, MenuItem, SubmenuBuilder},
};

/// Tauri event emitted to the main webview when a custom menu item is triggered.
pub const EVENT_NAME: &str = "turnout://menu";

const PREFIX: &str = "menu:";

const ID_SETTINGS: &str = "menu:settings";
const ID_NEW_CHAT: &str = "menu:new_chat";
const ID_PROJECTS: &str = "menu:projects";
const ID_NODES: &str = "menu:nodes";
const ID_PALETTE: &str = "menu:palette";
const ID_TOGGLE_SIDEBAR: &str = "menu:toggle_sidebar";
const ID_RELOAD: &str = "menu:reload";
const ID_ZOOM_RESET: &str = "menu:zoom_reset";
const ID_ZOOM_IN: &str = "menu:zoom_in";
const ID_ZOOM_OUT: &str = "menu:zoom_out";
const ID_BACK: &str = "menu:back";
const ID_FORWARD: &str = "menu:forward";
#[cfg(not(target_os = "macos"))]
const ID_QUIT: &str = "menu:quit";
#[cfg(not(target_os = "macos"))]
const ID_FULLSCREEN: &str = "menu:fullscreen";

const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 2.5;
const ZOOM_STEP: f64 = 0.1;

/// User-selected webview zoom multiplier (1.0 = Actual Size).
static USER_ZOOM: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000); // 1.0_f64.to_bits()

/// Build and attach the native application menu.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let menu = build(app)?;
    app.set_menu(menu)?;
    Ok(())
}

fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    // --- File ---
    let new_chat = MenuItem::with_id(
        app,
        ID_NEW_CHAT,
        "New Chat",
        true,
        Some("CmdOrCtrl+Shift+N"),
    )?;
    let file_projects = MenuItem::with_id(app, ID_PROJECTS, "Projects", true, None::<&str>)?;
    let file_builder = SubmenuBuilder::new(app, "File")
        .item(&new_chat)
        .item(&file_projects)
        .separator()
        .close_window();
    #[cfg(target_os = "macos")]
    let file_menu = file_builder.build()?;
    #[cfg(not(target_os = "macos"))]
    let file_menu = {
        let quit_item = MenuItem::with_id(app, ID_QUIT, "Quit Turnout", true, Some("CmdOrCtrl+Q"))?;
        file_builder.separator().item(&quit_item).build()?
    };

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
    let view_builder = SubmenuBuilder::new(app, "View")
        .item(&palette)
        .item(&toggle_sidebar)
        .separator()
        .item(&reload)
        .separator()
        .item(&zoom_reset)
        .item(&zoom_in)
        .item(&zoom_out)
        .separator();
    #[cfg(target_os = "macos")]
    let view_menu = view_builder.fullscreen().build()?;
    #[cfg(not(target_os = "macos"))]
    let view_menu = {
        let fullscreen =
            MenuItem::with_id(app, ID_FULLSCREEN, "Toggle Full Screen", true, Some("F11"))?;
        view_builder.item(&fullscreen).build()?
    };

    // --- Go ---
    // On Linux, Alt+Left/Right are handled by the webview (only outside text fields) so we don't
    // steal word-navigation in inputs. On macOS, Cmd+[ / Cmd+] don't conflict with text editing.
    #[cfg(target_os = "macos")]
    let (back_accel, forward_accel, go_settings_accel) =
        (Some("Cmd+["), Some("Cmd+]"), None::<&str>);
    #[cfg(not(target_os = "macos"))]
    let (back_accel, forward_accel, go_settings_accel) =
        (None::<&str>, None::<&str>, Some("CmdOrCtrl+,"));

    let back = MenuItem::with_id(app, ID_BACK, "Back", true, back_accel)?;
    let forward = MenuItem::with_id(app, ID_FORWARD, "Forward", true, forward_accel)?;
    let go_projects = MenuItem::with_id(app, ID_PROJECTS, "Projects", true, None::<&str>)?;
    let go_nodes = MenuItem::with_id(app, ID_NODES, "Nodes", true, None::<&str>)?;
    let go_settings = MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, go_settings_accel)?;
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

    #[cfg(target_os = "macos")]
    {
        let mut about_builder = AboutMetadataBuilder::new()
            .name(Some("Turnout Code"))
            .short_version(Some(env!("CARGO_PKG_VERSION")));
        if turnout_daemon::BUILD != "unknown" {
            about_builder = about_builder.version(Some(turnout_daemon::BUILD));
        }
        let about = about_builder.build();
        let app_settings =
            MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, Some("CmdOrCtrl+,"))?;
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

    #[cfg(not(target_os = "macos"))]
    {
        MenuBuilder::new(app)
            .items(&[&file_menu, &edit_menu, &view_menu, &go_menu, &window_menu])
            .build()
    }
}

/// Handle clicks on custom application menu items.
pub fn handle_event(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref();
    if !id.starts_with(PREFIX) {
        return;
    }
    match id {
        #[cfg(not(target_os = "macos"))]
        ID_QUIT => crate::quit(app),
        #[cfg(not(target_os = "macos"))]
        ID_FULLSCREEN => {
            if let Some(w) = app.get_webview_window(crate::MAIN_WINDOW) {
                let is_fs = w.is_fullscreen().unwrap_or(false);
                let _ = w.set_fullscreen(!is_fs);
            }
        }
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
        let factor = next * crate::scale::zoom();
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
