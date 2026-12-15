//! Links that want a window of their own (`target="_blank"`) go to the user's browser.

use tauri::{Runtime, Url, webview::NewWindowResponse};

/// Never opens a window here. Also asked by pages in the preview, so only for web and mail
/// addresses: anything else could start a program.
pub fn open<R: Runtime>(url: Url) -> NewWindowResponse<R> {
    if matches!(url.scheme(), "http" | "https" | "mailto") {
        tauri::async_runtime::spawn(async move {
            if let Err(e) = hand_over(&url).await {
                tracing::warn!(error = %e, "could not open a link in the browser");
            }
        });
    }
    NewWindowResponse::Deny
}

/// Through the desktop portal: a browser started from here would inherit our environment
/// (the dev shell's libraries, Turnout's secrets).
#[cfg(target_os = "linux")]
async fn hand_over(url: &Url) -> anyhow::Result<()> {
    let request = ashpd::desktop::open_uri::OpenFileRequest::default();
    request.send_uri(url).await?.response()?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn hand_over(url: &Url) -> anyhow::Result<()> {
    let opened = tokio::process::Command::new("/usr/bin/open")
        .arg(url.as_str())
        .status()
        .await?;
    anyhow::ensure!(opened.success(), "`open` failed: {opened}");
    Ok(())
}
