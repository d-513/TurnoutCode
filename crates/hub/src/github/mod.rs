//! GitHub "Always Pull" sync (blueprint §5). OWNER: W3.
//! octocrab ETag polling every `config.github_poll_secs` -> `github_prs`,
//! `github_sync_state`; `RepoStore::fetch_origin`; emits `ServerEvent::PrUpdated` /
//! `OriginUpdated`. PR actions (push & open, review comments, failing CI logs) are exposed
//! as functions W2's API handlers call.

use crate::state::AppState;

pub async fn spawn_sync(state: AppState) {
    if state.config.github_token.is_none() {
        tracing::info!("GITHUB_TOKEN not set; GitHub sync disabled");
    }
}
