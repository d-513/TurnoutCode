//! The UI and the Hub.
//!
//! The window shows the web UI bundled into the app (`frontendDist`, served over Tauri's own
//! protocol), so it opens whether or not a Hub answers. The UI talks to the Hub's API
//! cross-origin at [`hub_address`] (the Hub always allows the app's origin, `api/mod.rs::
//! DESKTOP_ORIGINS`), and reads what this computer has through the daemon ([`local_view`])
//! while the Hub can't be reached. `TURNOUT_DESKTOP_URL` shows the UI from the Vite dev
//! server instead; only that origin then gets the UI's permissions at runtime.

use reqwest::Url;
use tauri::{AppHandle, Manager, ipc::CapabilityBuilder};
use turnout_daemon::config::DaemonConfig;

use crate::daemon::{self, DaemonState, DesktopConfig};

const DEFAULT_HUB: &str = "http://127.0.0.1:7878";

/// What the UI may call when it comes from the Vite dev server. Keep in step with
/// `capabilities/default.json`, which is the same for the bundled UI.
const UI_PERMISSIONS: &[&str] = &[
    "core:default",
    "core:window:allow-start-dragging",
    "core:window:allow-minimize",
    "core:window:allow-toggle-maximize",
    "core:window:allow-close",
    "core:webview:allow-set-webview-background-color",
    "allow-hub-address",
    "allow-local-view",
    "allow-daemon-status",
    "allow-get-local-settings",
    "allow-update-local-settings",
    "allow-get-app-settings",
    "allow-update-app-settings",
    "allow-inspect-local-dir",
    "allow-get-project-folders",
    "allow-set-project-folder",
    "allow-pick-folder",
    "allow-dashboard-frame-url",
    "allow-window-buttons",
];

/// The Hub this computer is set up for (Settings → This computer, `TURNOUT_HUB_URL`), as a
/// base URL without a trailing slash.
#[tauri::command]
pub async fn hub_address(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
) -> Result<String, String> {
    Ok(configured(&cfg.0, state.socket().as_deref()).await)
}

/// Read what this computer has (`turnout_daemon::local_view`). Read-only.
#[tauri::command]
pub async fn local_view(
    cfg: tauri::State<'_, DesktopConfig>,
    state: tauri::State<'_, DaemonState>,
    query: turnout_daemon::local_view::LocalQuery,
) -> Result<serde_json::Value, String> {
    daemon::local_view(&cfg.0, state.socket().as_deref(), query).await
}

/// `TURNOUT_DESKTOP_URL`: show the UI from there (development) instead of the bundled one.
pub fn use_dev_ui(app: &AppHandle) -> Result<(), String> {
    let Some(raw) = crate::prefs::desktop_url() else {
        return Ok(());
    };
    let url = parse(&raw)?;
    let mut capability = CapabilityBuilder::new("dev-ui")
        .local(false)
        .remote(url.origin().ascii_serialization())
        .window(crate::MAIN_WINDOW);
    for p in UI_PERMISSIONS {
        capability = capability.permission(*p);
    }
    app.add_capability(capability).map_err(|e| e.to_string())?;
    app.get_webview_window(crate::MAIN_WINDOW)
        .ok_or("the window is gone")?
        .navigate(url)
        .map_err(|e| e.to_string())
}

async fn configured(cfg: &DaemonConfig, socket: Option<&std::path::Path>) -> String {
    daemon::get_local_settings(cfg, socket)
        .await
        .ok()
        .and_then(|s| s["hub_url"].as_str().map(str::to_owned))
        .and_then(|u| parse(&u).ok())
        .map(|u| u.as_str().trim_end_matches('/').to_owned())
        .unwrap_or_else(|| DEFAULT_HUB.into())
}

/// Accepts what people type: `hub.lan:7878` works without a scheme.
fn parse(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    let full = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let mut url = Url::parse(&full)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .ok_or_else(|| format!("\"{raw}\" is not a web address."))?;
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized() {
        assert_eq!(
            parse(" hub.lan:7878 ").unwrap().as_str(),
            "http://hub.lan:7878/"
        );
        assert_eq!(
            parse("https://hub.example/projects?x#/nodes")
                .unwrap()
                .as_str(),
            "https://hub.example/"
        );
        for bad in ["", "file:///etc/passwd", "javascript://x", "http://"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_permissions_match_the_bundled_ui() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let bundled: Vec<&str> = file["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert_eq!(bundled, UI_PERMISSIONS);
    }
}
