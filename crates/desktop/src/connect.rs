//! Start page (`start/index.html`) → Hub UI.
//!
//! The window opens on the bundled start page, which calls [`connect_hub`]. Once the Hub
//! answers, the window navigates to the UI that Hub serves (`TURNOUT_WEB_DIST`), so UI and Hub
//! always match and API calls, WebSockets and cookies are same-origin. Only that origin is
//! then allowed to call our IPC commands. `TURNOUT_DESKTOP_URL` loads the UI from somewhere
//! else (the Vite dev server).

use std::time::Duration;

use reqwest::{Url, header::CONTENT_TYPE};
use tauri::{AppHandle, Manager, ipc::CapabilityBuilder};
use turnout_daemon::config::{DaemonConfig, LocalSettingsPatch};
use turnout_protocol::api::{API_PREFIX, HealthResponse, routes};

use crate::daemon::{self, DesktopConfig};

const DEFAULT_HUB: &str = "http://127.0.0.1:7878";
const TIMEOUT: Duration = Duration::from_secs(5);

/// What the Hub's UI may call. Keep in step with `capabilities/default.json`; the start
/// page's own commands are deliberately not in here.
const UI_PERMISSIONS: &[&str] = &[
    "core:default",
    "core:window:allow-start-dragging",
    "core:window:allow-minimize",
    "core:window:allow-toggle-maximize",
    "core:window:allow-close",
    "core:webview:allow-set-webview-background-color",
    "allow-daemon-status",
    "allow-get-local-settings",
    "allow-update-local-settings",
    "allow-inspect-local-dir",
    "allow-pick-folder",
    "allow-window-buttons",
];

/// Address of the configured Hub, for the start page's input.
#[tauri::command]
pub async fn hub_address(cfg: tauri::State<'_, DesktopConfig>) -> Result<String, String> {
    Ok(configured(&cfg.0).await)
}

/// Check the Hub and show its UI. `url` replaces the configured address once it works.
#[tauri::command]
pub async fn connect_hub(
    app: AppHandle,
    cfg: tauri::State<'_, DesktopConfig>,
    url: Option<String>,
) -> Result<(), String> {
    let dev = std::env::var("TURNOUT_DESKTOP_URL")
        .ok()
        .filter(|u| !u.trim().is_empty());
    let target = match (&url, dev) {
        (Some(u), _) => u.clone(),
        (None, Some(dev)) => dev,
        (None, None) => configured(&cfg.0).await,
    };
    let target = parse(&target)?;
    check(&target).await?;
    if url.is_some() {
        let patch = LocalSettingsPatch {
            hub_url: Some(target.as_str().trim_end_matches('/').to_owned()),
            ..Default::default()
        };
        daemon::update_local_settings(&cfg.0, patch).await?;
    }
    let mut capability = CapabilityBuilder::new("hub-ui")
        .local(false)
        .remote(target.origin().ascii_serialization())
        .window(crate::MAIN_WINDOW);
    for p in UI_PERMISSIONS {
        capability = capability.permission(*p);
    }
    app.add_capability(capability).map_err(|e| e.to_string())?;
    app.get_webview_window(crate::MAIN_WINDOW)
        .ok_or("the window is gone")?
        .navigate(target)
        .map_err(|e| e.to_string())
}

async fn configured(cfg: &DaemonConfig) -> String {
    daemon::get_local_settings(cfg)
        .await
        .ok()
        .and_then(|s| s["hub_url"].as_str().map(str::to_owned))
        .filter(|u| !u.trim().is_empty())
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

/// A Hub answers at `base` and serves the web UI; otherwise what to do about it.
async fn check(base: &Url) -> Result<(), String> {
    let at = base.as_str().trim_end_matches('/');
    let http = turnout_daemon::tls::http()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let health = http
        .get(format!("{at}{API_PREFIX}{}", routes::HEALTH))
        .send()
        .await
        .map_err(|_| format!("Nothing answers at {at}. Is the Hub running?"))?;
    if !health.status().is_success() || health.json::<HealthResponse>().await.is_err() {
        return Err(format!(
            "Something answers at {at}, but it isn't a Turnout Hub."
        ));
    }
    let ui = http.get(at).send().await.map_err(|e| e.to_string())?;
    let html = ui
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    if !ui.status().is_success() || !html {
        return Err(format!(
            "The Hub at {at} is running but has no web UI to show. Run `make build-web`, and \
             point the Hub's TURNOUT_WEB_DIST at apps/web/dist."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

    /// Answers every request with the same body.
    async fn serve(content_type: &'static str, body: &'static str) -> Url {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = parse(&l.local_addr().unwrap().to_string()).unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 2048]).await;
                let _ = s
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        url
    }

    #[tokio::test]
    async fn explains_what_is_wrong() {
        let free = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            parse(&l.local_addr().unwrap().to_string()).unwrap()
        };
        assert!(check(&free).await.unwrap_err().contains("Nothing answers"));
        let other = serve("text/html", "<h1>router</h1>").await;
        assert!(
            check(&other)
                .await
                .unwrap_err()
                .contains("isn't a Turnout Hub")
        );
    }
}
