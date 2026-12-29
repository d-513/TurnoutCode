//! Saved CLI / TUI connection state (`$XDG_CONFIG_HOME/turnout/cli.toml`).
//!
//! Precedence for Hub URL and API token:
//!   1. CLI flag (`--hub-url`, `--api-token`) or environment variable (`TURNOUT_HUB_URL`, `TURNOUT_API_TOKEN`)
//!   2. Saved login in `~/.config/turnout/cli.toml`
//!   3. Node daemon's `hub_url` in `~/.config/turnout/node.toml` (URL only)
//!   4. Built-in default (`http://127.0.0.1:7878`)

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use turnout_protocol::layered;

pub const DEFAULT_HUB_URL: &str = "http://127.0.0.1:7878";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCliConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

pub fn cli_config_path() -> PathBuf {
    layered::config_home().join("cli.toml")
}

pub fn node_config_path() -> PathBuf {
    layered::config_home().join("node.toml")
}

pub fn load_from(path: &Path) -> SavedCliConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return SavedCliConfig::default();
    };
    toml::from_str(&raw).unwrap_or_default()
}

pub fn save_to(path: &Path, cfg: &SavedCliConfig) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(cfg)?;
    std::fs::write(path, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Read `hub_url` from a `node.toml` if present.
pub fn node_hub_url(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let table: toml::Table = raw.parse().ok()?;
    table
        .get("hub_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Resolve the effective `(hub_url, api_token)` using the standard precedence.
pub fn resolve_connection_from(
    flag_hub_url: Option<&str>,
    flag_api_token: Option<&str>,
    cli_path: &Path,
    node_path: &Path,
) -> (String, Option<String>) {
    let saved = load_from(cli_path);
    let hub_url = flag_hub_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| saved.hub_url.clone().filter(|s| !s.trim().is_empty()))
        .or_else(|| node_hub_url(node_path))
        .unwrap_or_else(|| DEFAULT_HUB_URL.to_owned());

    let token = flag_api_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            // Only reuse a saved token if it was saved for the same Hub URL (or no URL was saved).
            let same_hub = saved
                .hub_url
                .as_deref()
                .is_none_or(|u| u.trim_end_matches('/') == hub_url.trim_end_matches('/'));
            same_hub
                .then(|| saved.api_token.clone())
                .flatten()
                .filter(|t| !t.trim().is_empty())
        });

    (hub_url, token)
}

pub fn resolve_connection(
    flag_hub_url: Option<&str>,
    flag_api_token: Option<&str>,
) -> (String, Option<String>) {
    resolve_connection_from(
        flag_hub_url,
        flag_api_token,
        &cli_config_path(),
        &node_config_path(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_resolves_with_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let cli_path = dir.path().join("cli.toml");
        let node_path = dir.path().join("node.toml");

        // Nothing saved -> default URL, no token.
        let (url, tok) = resolve_connection_from(None, None, &cli_path, &node_path);
        assert_eq!(url, DEFAULT_HUB_URL);
        assert!(tok.is_none());

        // node.toml provides hub_url fallback.
        std::fs::write(&node_path, "hub_url = \"https://hub.lan\"\n").unwrap();
        let (url, tok) = resolve_connection_from(None, None, &cli_path, &node_path);
        assert_eq!(url, "https://hub.lan");
        assert!(tok.is_none());

        // Saved cli.toml wins over node.toml and provides token for matching hub.
        save_to(
            &cli_path,
            &SavedCliConfig {
                hub_url: Some("https://saved.example.com".into()),
                api_token: Some("tok-123".into()),
                username: Some("alice".into()),
            },
        )
        .unwrap();
        let (url, tok) = resolve_connection_from(None, None, &cli_path, &node_path);
        assert_eq!(url, "https://saved.example.com");
        assert_eq!(tok.as_deref(), Some("tok-123"));

        // Explicit flag URL targeting a different hub does NOT leak the saved token.
        let (url, tok) = resolve_connection_from(
            Some("https://other.example.com"),
            None,
            &cli_path,
            &node_path,
        );
        assert_eq!(url, "https://other.example.com");
        assert!(tok.is_none());

        // Explicit flag URL matching saved hub (modulo trailing slash) reuses saved token.
        let (url, tok) = resolve_connection_from(
            Some("https://saved.example.com/"),
            None,
            &cli_path,
            &node_path,
        );
        assert_eq!(url, "https://saved.example.com/");
        assert_eq!(tok.as_deref(), Some("tok-123"));

        // Explicit flag token always wins.
        let (_, tok) = resolve_connection_from(
            Some("https://other.example.com"),
            Some("override-tok"),
            &cli_path,
            &node_path,
        );
        assert_eq!(tok.as_deref(), Some("override-tok"));
    }
}
