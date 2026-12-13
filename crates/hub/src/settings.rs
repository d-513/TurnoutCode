//! Effective global Hub settings = `HubConfig` (env/CLI) overridden by rows in the
//! `hub_settings` table (written by `PATCH /api/v1/settings`). Readers that must honour
//! runtime changes (preview proxy, GitHub poll loop, project creation) go through here
//! instead of `state.config`.

use crate::{db, state::AppState};
use turnout_protocol::api::HubSettings;

pub const PREVIEW_DOMAIN: &str = "preview_domain";
pub const GITHUB_POLL_SECS: &str = "github_poll_secs";
pub const DEFAULT_BRANCH: &str = "default_branch";

/// Built-in default branch when neither the request, the origin nor the settings say.
pub const FALLBACK_DEFAULT_BRANCH: &str = "main";
/// Lower bound of the GitHub/origin poll period.
pub const MIN_POLL_SECS: u64 = 10;

/// Full settings view (DB overrides applied).
pub async fn effective(state: &AppState) -> Result<HubSettings, sqlx::Error> {
    let o = db::settings::all(&state.db).await?;
    let cfg = &state.config;
    Ok(HubSettings {
        hub_data_dir: cfg.data_dir.display().to_string(),
        preview_domain: o
            .get(PREVIEW_DOMAIN)
            .cloned()
            .unwrap_or_else(|| cfg.preview_domain.clone()),
        github_poll_secs: o
            .get(GITHUB_POLL_SECS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.github_poll_secs),
        github_configured: cfg
            .github_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty()),
        default_branch: o
            .get(DEFAULT_BRANCH)
            .cloned()
            .unwrap_or_else(|| FALLBACK_DEFAULT_BRANCH.to_owned()),
        endpoint_id: state.nodes.hub_endpoint_id(),
    })
}

/// Effective preview host suffix (falls back to config on DB errors).
pub async fn preview_domain(state: &AppState) -> String {
    db::settings::get(&state.db, PREVIEW_DOMAIN)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| state.config.preview_domain.clone())
}

/// Effective GitHub poll period in seconds (>= [`MIN_POLL_SECS`]).
pub async fn github_poll_secs(state: &AppState) -> u64 {
    db::settings::get(&state.db, GITHUB_POLL_SECS)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(state.config.github_poll_secs)
        .max(MIN_POLL_SECS)
}

/// Effective default branch for new projects.
pub async fn default_branch(state: &AppState) -> String {
    db::settings::get(&state.db, DEFAULT_BRANCH)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| FALLBACK_DEFAULT_BRANCH.to_owned())
}
