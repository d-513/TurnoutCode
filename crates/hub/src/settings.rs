//! Effective global Hub settings = `HubConfig` (env/CLI) overridden by rows in the
//! `hub_settings` table (written by `PATCH /api/v1/settings`). Readers that must honour
//! runtime changes (preview proxy, origin poll loop, project creation) go through here
//! instead of `state.config`.

use crate::{db, state::AppState};
use turnout_protocol::{
    agents::AgentLimits, api::HubSettings, models::HelperAgent, sync::SyncMode,
};

pub const PREVIEW_DOMAIN: &str = "preview_domain";
pub const ORIGIN_POLL_SECS: &str = "origin_poll_secs";
pub const DEFAULT_BRANCH: &str = "default_branch";
/// JSON of [`AgentLimits`].
pub const AGENT_LIMITS: &str = "agent_limits";
/// [`SyncMode`] as text; missing = automatic.
pub const SYNC_MODE: &str = "sync_mode";

/// JSON of [`HelperAgent`]; missing = automatic.
pub const HELPER_AGENT: &str = "helper_agent";

/// Built-in default branch when neither the request, the origin nor the settings say.
pub const FALLBACK_DEFAULT_BRANCH: &str = "main";
/// Lower bound of the origin poll period.
pub const MIN_POLL_SECS: u64 = 10;

/// Full settings view (DB overrides applied).
pub async fn effective(state: &AppState) -> Result<HubSettings, sqlx::Error> {
    let o = db::settings::all(&state.db).await?;
    let cfg = &state.config;
    Ok(HubSettings {
        hub_data_dir: cfg.hub_data_dir.display().to_string(),
        preview_domain: o
            .get(PREVIEW_DOMAIN)
            .cloned()
            .unwrap_or_else(|| cfg.preview_domain.clone()),
        origin_poll_secs: o
            .get(ORIGIN_POLL_SECS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.origin_poll_secs),
        default_branch: o
            .get(DEFAULT_BRANCH)
            .cloned()
            .unwrap_or_else(|| FALLBACK_DEFAULT_BRANCH.to_owned()),
        endpoint_id: state.nodes.hub_endpoint_id(),
        agent_limits: o
            .get(AGENT_LIMITS)
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default(),
        sync_mode: o
            .get(SYNC_MODE)
            .and_then(|v| v.parse().ok())
            .unwrap_or_default(),
        helper_agent: o
            .get(HELPER_AGENT)
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default(),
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

/// Effective origin poll period in seconds (>= [`MIN_POLL_SECS`]).
pub async fn origin_poll_secs(state: &AppState) -> u64 {
    db::settings::get(&state.db, ORIGIN_POLL_SECS)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(state.config.origin_poll_secs)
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

/// What chats that agents start may do.
pub async fn agent_limits(state: &AppState) -> AgentLimits {
    db::settings::get(&state.db, AGENT_LIMITS)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// When nodes sync their folders by themselves.
pub async fn sync_mode(state: &AppState) -> SyncMode {
    db::settings::get(&state.db, SYNC_MODE)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or_default()
}

/// Which agent, model and effort do the small jobs (commit messages, chat titles).
pub async fn helper_agent(state: &AppState) -> HelperAgent {
    db::settings::get(&state.db, HELPER_AGENT)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}
