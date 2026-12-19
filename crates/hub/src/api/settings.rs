//! `GET` / `PATCH /settings`: global Hub settings (see `crate::settings`).

use super::body;
use crate::{
    db,
    error::{ApiErr, ApiResult},
    scheduler::{Scheduler, ops::validate_branch},
    settings::{
        self, AGENT_LIMITS, DEFAULT_BRANCH, HELPER_AGENT, MIN_POLL_SECS, ORIGIN_POLL_SECS,
        PREVIEW_DOMAIN, SYNC_MODE,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use turnout_protocol::{
    api::{HubSettings, UpdateHubSettingsRequest},
    now_ms,
};

/// Upper bound of the poll period (1 day).
const MAX_POLL_SECS: u64 = 86_400;

pub async fn get(State(state): State<AppState>) -> ApiResult<Json<HubSettings>> {
    Ok(Json(settings::effective(&state).await?))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(sched): Extension<std::sync::Arc<Scheduler>>,
    req: Result<Json<UpdateHubSettingsRequest>, JsonRejection>,
) -> ApiResult<Json<HubSettings>> {
    let req = body(req)?;
    let mut writes: Vec<(&str, String)> = Vec::new();
    if let Some(d) = req.preview_domain {
        let d = d.trim().trim_matches('.').to_ascii_lowercase();
        validate_domain(&d)?;
        writes.push((PREVIEW_DOMAIN, d));
    }
    if let Some(s) = req.origin_poll_secs {
        if !(MIN_POLL_SECS..=MAX_POLL_SECS).contains(&s) {
            return Err(ApiErr::BadRequest(format!(
                "origin_poll_secs must be between {MIN_POLL_SECS} and {MAX_POLL_SECS}"
            )));
        }
        writes.push((ORIGIN_POLL_SECS, s.to_string()));
    }
    if let Some(b) = req.default_branch {
        let b = b.trim().to_owned();
        validate_branch(&b)?;
        writes.push((DEFAULT_BRANCH, b));
    }
    if let Some(l) = req.agent_limits {
        if !l.valid() {
            return Err(ApiErr::BadRequest(format!(
                "every agent limit must be between 1 and {}",
                turnout_protocol::agents::AgentLimits::MAX
            )));
        }
        let json = serde_json::to_string(&l).map_err(|e| ApiErr::Internal(e.into()))?;
        writes.push((AGENT_LIMITS, json));
    }
    if let Some(g) = req.helper_agent {
        let g = g.cleaned().map_err(ApiErr::BadRequest)?;
        let json = serde_json::to_string(&g).map_err(|e| ApiErr::Internal(e.into()))?;
        writes.push((HELPER_AGENT, json));
    }
    let new_mode = req.sync_mode;
    if let Some(m) = new_mode {
        writes.push((SYNC_MODE, m.as_str().to_owned()));
    }
    if !writes.is_empty() {
        let now = now_ms();
        let mut tx = db::begin_write(&state.db).await?;
        for (k, v) in &writes {
            db::settings::set(&mut *tx, k, v, now).await?;
        }
        tx.commit().await?;
    }
    if let Some(m) = new_mode {
        sched.sync_mode_changed(m).await;
    }
    Ok(Json(settings::effective(&state).await?))
}

/// Hostname suffix: dot-separated labels of `[a-z0-9-]`, no leading/trailing `-`.
fn validate_domain(d: &str) -> ApiResult<()> {
    let ok = !d.is_empty()
        && d.len() <= 253
        && d.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if ok {
        Ok(())
    } else {
        Err(ApiErr::BadRequest(format!("invalid preview_domain {d:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::validate_domain;

    #[test]
    fn domains() {
        for ok in [
            "turnout.local",
            "preview.example.com",
            "localhost",
            "a-b.dev",
        ] {
            assert!(validate_domain(ok).is_ok(), "{ok}");
        }
        for bad in ["", "a..b", "-a.com", "a_b.com", "a b", "x.com/", "a-.com"] {
            assert!(validate_domain(bad).is_err(), "{bad}");
        }
    }
}
