//! `GET` / `PATCH /settings`: global Hub settings (see `crate::settings`).

use super::body;
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    scheduler::{Scheduler, ops::validate_branch},
    settings::{
        self, AGENT_LIMITS, DEFAULT_BRANCH, HELPER_AGENT, HUB_GUEST_URL, MIN_POLL_SECS,
        ORIGIN_POLL_SECS, PREVIEW_DOMAIN, SANDBOX_GIT_EMAIL, SANDBOX_GIT_NAME,
        SANDBOX_IDLE_STOP_MINS, SYNC_MODE,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use turnout_protocol::{
    api::{HubSettings, UpdateHubSettingsRequest},
    layered, now_ms,
};

/// Upper bound of the poll period (1 day).
const MAX_POLL_SECS: u64 = 86_400;
/// Upper bound of idle sandbox auto-stop (7 days).
const MAX_IDLE_STOP_MINS: u32 = 10_080;

pub async fn get(State(state): State<AppState>) -> ApiResult<Json<HubSettings>> {
    Ok(Json(settings::effective(&state).await?))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(sched): Extension<std::sync::Arc<Scheduler>>,
    auth: AuthUser,
    req: Result<Json<UpdateHubSettingsRequest>, JsonRejection>,
) -> ApiResult<Json<HubSettings>> {
    auth.require_admin()?;
    if !state.config.allow_ui_config_edit {
        return Err(ApiErr::Forbidden(
            "Hub UI configuration editing is disabled (allow_ui_config_edit = false)".into(),
        ));
    }
    let req = body(req)?;
    let current = settings::effective(&state).await?;
    let check_unlocked = |key: &str| -> ApiResult<()> {
        if state.config.is_env_locked(key) {
            return Err(ApiErr::Conflict(format!(
                "`{key}` is set by {} (environment/CLI) and cannot be overridden from the UI",
                layered::env_name(key)
            )));
        }
        Ok(())
    };
    let mut writes: Vec<(&str, String)> = Vec::new();
    let mut deletes: Vec<&str> = Vec::new();
    if let Some(d) = req.preview_domain {
        let d = d.trim().trim_matches('.').to_ascii_lowercase();
        validate_domain(&d)?;
        if d != current.preview_domain {
            check_unlocked(PREVIEW_DOMAIN)?;
        }
        writes.push((PREVIEW_DOMAIN, d));
    }
    if let Some(s) = req.origin_poll_secs {
        if !(MIN_POLL_SECS..=MAX_POLL_SECS).contains(&s) {
            return Err(ApiErr::BadRequest(format!(
                "origin_poll_secs must be between {MIN_POLL_SECS} and {MAX_POLL_SECS}"
            )));
        }
        if s != current.origin_poll_secs {
            check_unlocked(ORIGIN_POLL_SECS)?;
        }
        writes.push((ORIGIN_POLL_SECS, s.to_string()));
    }
    if let Some(b) = req.default_branch {
        let b = b.trim().to_owned();
        validate_branch(&b)?;
        if b != current.default_branch {
            check_unlocked(DEFAULT_BRANCH)?;
        }
        writes.push((DEFAULT_BRANCH, b));
    }
    if let Some(l) = req.agent_limits {
        if !l.valid() {
            return Err(ApiErr::BadRequest(format!(
                "every agent limit must be between 1 and {}",
                turnout_protocol::agents::AgentLimits::MAX
            )));
        }
        if l.max_depth != current.agent_limits.max_depth {
            check_unlocked("agent_max_depth")?;
        }
        if l.max_running_per_chat != current.agent_limits.max_running_per_chat {
            check_unlocked("agent_max_running_per_chat")?;
        }
        if l.max_per_family != current.agent_limits.max_per_family {
            check_unlocked("agent_max_per_family")?;
        }
        if l.max_agent_turns != current.agent_limits.max_agent_turns {
            check_unlocked("agent_max_agent_turns")?;
        }
        let json = serde_json::to_string(&l).map_err(|e| ApiErr::Internal(e.into()))?;
        writes.push((AGENT_LIMITS, json));
    }
    if let Some(g) = req.helper_agent {
        let g = g.cleaned().map_err(ApiErr::BadRequest)?;
        if g.harness != current.helper_agent.harness {
            check_unlocked("helper_agent_harness")?;
        }
        if g.model != current.helper_agent.model {
            check_unlocked("helper_agent_model")?;
        }
        if g.effort != current.helper_agent.effort {
            check_unlocked("helper_agent_effort")?;
        }
        let json = serde_json::to_string(&g).map_err(|e| ApiErr::Internal(e.into()))?;
        writes.push((HELPER_AGENT, json));
    }
    let new_mode = req.sync_mode;
    if let Some(m) = new_mode {
        if m != current.sync_mode {
            check_unlocked(SYNC_MODE)?;
        }
        writes.push((SYNC_MODE, m.as_str().to_owned()));
    }
    if let Some(guest_url) = req.hub_guest_url {
        check_unlocked(HUB_GUEST_URL)?;
        match guest_url.map(|u| u.trim().trim_end_matches('/').to_owned()) {
            Some(u) if !u.is_empty() => {
                validate_guest_url(&u)?;
                writes.push((HUB_GUEST_URL, u));
            }
            _ => deletes.push(HUB_GUEST_URL),
        }
    }
    if let Some(name) = req.sandbox_git_name {
        check_unlocked(SANDBOX_GIT_NAME)?;
        match name.map(|s| s.trim().to_owned()) {
            Some(s) if !s.is_empty() => {
                validate_git_field("sandbox_git_name", &s)?;
                writes.push((SANDBOX_GIT_NAME, s));
            }
            _ => deletes.push(SANDBOX_GIT_NAME),
        }
    }
    if let Some(email) = req.sandbox_git_email {
        check_unlocked(SANDBOX_GIT_EMAIL)?;
        match email.map(|s| s.trim().to_owned()) {
            Some(s) if !s.is_empty() => {
                validate_git_field("sandbox_git_email", &s)?;
                writes.push((SANDBOX_GIT_EMAIL, s));
            }
            _ => deletes.push(SANDBOX_GIT_EMAIL),
        }
    }
    if let Some(mins) = req.sandbox_idle_stop_mins {
        if mins > MAX_IDLE_STOP_MINS {
            return Err(ApiErr::BadRequest(format!(
                "sandbox_idle_stop_mins must be between 0 and {MAX_IDLE_STOP_MINS}"
            )));
        }
        if mins != current.sandbox_idle_stop_mins {
            check_unlocked(SANDBOX_IDLE_STOP_MINS)?;
        }
        writes.push((SANDBOX_IDLE_STOP_MINS, mins.to_string()));
    }
    if !writes.is_empty() || !deletes.is_empty() {
        let now = now_ms();
        let mut tx = db::begin_write(&state.db).await?;
        for (k, v) in &writes {
            db::settings::set(&mut *tx, k, v, now).await?;
        }
        for k in &deletes {
            db::settings::delete(&mut *tx, k).await?;
        }
        tx.commit().await?;
    }
    if let Some(m) = new_mode {
        sched.sync_mode_changed(m).await;
    }
    Ok(Json(settings::effective(&state).await?))
}

/// HTTP(S) URL sandboxes reach the Hub at.
fn validate_guest_url(u: &str) -> ApiResult<()> {
    let parsed = reqwest::Url::parse(u)
        .map_err(|e| ApiErr::BadRequest(format!("invalid hub_guest_url `{u}`: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ApiErr::BadRequest(format!(
            "hub_guest_url `{u}` must start with http:// or https://"
        )));
    }
    if u.bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(ApiErr::BadRequest(format!(
            "hub_guest_url `{u}` contains invalid characters"
        )));
    }
    Ok(())
}

fn validate_git_field(field: &str, v: &str) -> ApiResult<()> {
    if v.len() > 200 || v.bytes().any(|b| b.is_ascii_control()) {
        return Err(ApiErr::BadRequest(format!(
            "{field} must be 200 characters or fewer with no control characters"
        )));
    }
    Ok(())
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
