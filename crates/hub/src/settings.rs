//! Effective global Hub settings with strict precedence:
//! **built-in default < `hub.toml` < UI (`hub_settings` DB) < `TURNOUT_*` env < CLI flags**.
//!
//! Any setting pinned by an environment variable or CLI flag (`cfg.is_env_locked(key)`) always
//! uses `state.config`, ignoring any row in `hub_settings`. Readers that must honour runtime
//! changes (preview proxy, origin poll loop, project creation, scheduler) go through here
//! instead of reading `state.config` directly.

use crate::{config::HubConfig, db, state::AppState};
use std::collections::BTreeMap;
use turnout_protocol::{
    agents::AgentLimits, api::HubSettings, models::HelperAgent, sync::SyncMode,
};

pub const PREVIEW_DOMAIN: &str = "preview_domain";
pub const ORIGIN_POLL_SECS: &str = "origin_poll_secs";
pub const DEFAULT_BRANCH: &str = "default_branch";
/// JSON of [`AgentLimits`].
pub const AGENT_LIMITS: &str = "agent_limits";
/// [`SyncMode`] as text; missing = fall back to `hub.toml` / default.
pub const SYNC_MODE: &str = "sync_mode";

/// JSON of [`HelperAgent`]; missing = fall back to `hub.toml` / default.
pub const HELPER_AGENT: &str = "helper_agent";
/// HTTP(S) URL sandboxes use to reach the Hub; missing = `HubConfig::hub_guest_url`.
pub const HUB_GUEST_URL: &str = "hub_guest_url";
/// Git author name for commits inside sandboxes.
pub const SANDBOX_GIT_NAME: &str = "sandbox_git_name";
/// Git author email for commits inside sandboxes.
pub const SANDBOX_GIT_EMAIL: &str = "sandbox_git_email";
/// Auto-stop idle sandboxes after this many minutes (`0` = disabled).
pub const SANDBOX_IDLE_STOP_MINS: &str = "sandbox_idle_stop_mins";
/// Global default OCI image (Docker / Podman / krun / kata).
pub const SANDBOX_DEFAULT_OCI_IMAGE: &str = "sandbox_default_oci_image";
/// Global default Incus VM image.
pub const SANDBOX_DEFAULT_INCUS_VM_IMAGE: &str = "sandbox_default_incus_vm_image";
/// Global default Incus container image.
pub const SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE: &str = "sandbox_default_incus_container_image";
/// Global default `cloud-init.user-data` for Incus instances.
pub const SANDBOX_DEFAULT_INCUS_CLOUD_INIT: &str = "sandbox_default_incus_cloud_init";
/// Global default Tart VM image.
pub const SANDBOX_DEFAULT_TART_IMAGE: &str = "sandbox_default_tart_image";

/// Lower bound of the origin poll period.
pub const MIN_POLL_SECS: u64 = 10;

fn resolve_agent_limits(cfg: &HubConfig, db_val: Option<&str>) -> AgentLimits {
    let base = cfg.agent_limits();
    let from_db: Option<AgentLimits> = db_val.and_then(|v| serde_json::from_str(v).ok());
    let pick = |key: &str, cfg_v: u32, db_v: Option<u32>| {
        if cfg.is_env_locked(key) {
            cfg_v
        } else {
            db_v.unwrap_or(cfg_v)
        }
    };
    AgentLimits {
        max_depth: pick(
            "agent_max_depth",
            base.max_depth,
            from_db.map(|l| l.max_depth),
        ),
        max_running_per_chat: pick(
            "agent_max_running_per_chat",
            base.max_running_per_chat,
            from_db.map(|l| l.max_running_per_chat),
        ),
        max_per_family: pick(
            "agent_max_per_family",
            base.max_per_family,
            from_db.map(|l| l.max_per_family),
        ),
        max_agent_turns: pick(
            "agent_max_agent_turns",
            base.max_agent_turns,
            from_db.map(|l| l.max_agent_turns),
        ),
    }
}

fn resolve_helper_agent(cfg: &HubConfig, db_val: Option<&str>) -> HelperAgent {
    let base = cfg.helper_agent();
    let from_db: Option<HelperAgent> = db_val.and_then(|v| serde_json::from_str(v).ok());
    let harness = if cfg.is_env_locked("helper_agent_harness") {
        base.harness
    } else if let Some(ref d) = from_db {
        d.harness
    } else {
        base.harness
    };
    let model = if harness.is_none() {
        None
    } else if cfg.is_env_locked("helper_agent_model") {
        base.model
    } else if let Some(ref d) = from_db {
        d.model.clone()
    } else {
        base.model
    };
    let effort = if cfg.is_env_locked("helper_agent_effort") {
        base.effort
    } else if let Some(ref d) = from_db {
        d.effort
    } else {
        base.effort
    };
    HelperAgent {
        harness,
        model,
        effort,
    }
}

fn resolve_opt_str(
    cfg: &HubConfig,
    key: &str,
    cfg_val: Option<&str>,
    db_val: Option<&str>,
) -> Option<String> {
    let clean = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    if cfg.is_env_locked(key) {
        return clean(cfg_val);
    }
    clean(db_val).or_else(|| clean(cfg_val))
}

/// Like [`resolve_opt_str`], but preserves internal whitespace/newlines (e.g. YAML cloud-init)
/// while still treating whitespace-only strings as unset.
fn resolve_opt_raw(
    cfg: &HubConfig,
    key: &str,
    cfg_val: Option<&str>,
    db_val: Option<&str>,
) -> Option<String> {
    let clean = |s: Option<&str>| s.filter(|v| !v.trim().is_empty()).map(str::to_owned);
    if cfg.is_env_locked(key) {
        return clean(cfg_val);
    }
    clean(db_val).or_else(|| clean(cfg_val))
}

fn resolve_all(cfg: &HubConfig, endpoint_id: String, o: &BTreeMap<String, String>) -> HubSettings {
    let preview_domain = if cfg.is_env_locked(PREVIEW_DOMAIN) {
        cfg.preview_domain.clone()
    } else {
        o.get(PREVIEW_DOMAIN)
            .cloned()
            .unwrap_or_else(|| cfg.preview_domain.clone())
    };
    let origin_poll_secs = if cfg.is_env_locked(ORIGIN_POLL_SECS) {
        cfg.origin_poll_secs
    } else {
        o.get(ORIGIN_POLL_SECS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.origin_poll_secs)
    }
    .max(MIN_POLL_SECS);
    let default_branch = if cfg.is_env_locked(DEFAULT_BRANCH) {
        cfg.default_branch.clone()
    } else {
        o.get(DEFAULT_BRANCH)
            .cloned()
            .unwrap_or_else(|| cfg.default_branch.clone())
    };
    let sync_mode = if cfg.is_env_locked(SYNC_MODE) {
        cfg.sync_mode
    } else {
        o.get(SYNC_MODE)
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.sync_mode)
    };
    let sandbox_idle_stop_mins = if cfg.is_env_locked(SANDBOX_IDLE_STOP_MINS) {
        cfg.sandbox_idle_stop_mins
    } else {
        o.get(SANDBOX_IDLE_STOP_MINS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.sandbox_idle_stop_mins)
    };

    HubSettings {
        hub_data_dir: cfg.hub_data_dir.display().to_string(),
        config_path: cfg.config_path.display().to_string(),
        allow_ui_config_edit: cfg.allow_ui_config_edit,
        env_overrides: cfg.ui_env_overrides(),
        preview_domain,
        origin_poll_secs,
        default_branch,
        endpoint_id,
        agent_limits: resolve_agent_limits(cfg, o.get(AGENT_LIMITS).map(String::as_str)),
        sync_mode,
        helper_agent: resolve_helper_agent(cfg, o.get(HELPER_AGENT).map(String::as_str)),
        hub_guest_url: resolve_opt_str(
            cfg,
            HUB_GUEST_URL,
            cfg.hub_guest_url.as_deref(),
            o.get(HUB_GUEST_URL).map(String::as_str),
        ),
        sandbox_git_name: resolve_opt_str(
            cfg,
            SANDBOX_GIT_NAME,
            cfg.sandbox_git_name.as_deref(),
            o.get(SANDBOX_GIT_NAME).map(String::as_str),
        ),
        sandbox_git_email: resolve_opt_str(
            cfg,
            SANDBOX_GIT_EMAIL,
            cfg.sandbox_git_email.as_deref(),
            o.get(SANDBOX_GIT_EMAIL).map(String::as_str),
        ),
        sandbox_idle_stop_mins,
        sandbox_default_oci_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_OCI_IMAGE,
            cfg.sandbox_default_oci_image.as_deref(),
            o.get(SANDBOX_DEFAULT_OCI_IMAGE).map(String::as_str),
        ),
        sandbox_default_incus_vm_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_INCUS_VM_IMAGE,
            cfg.sandbox_default_incus_vm_image.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_VM_IMAGE).map(String::as_str),
        ),
        sandbox_default_incus_container_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE,
            cfg.sandbox_default_incus_container_image.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE)
                .map(String::as_str),
        ),
        sandbox_default_incus_cloud_init: resolve_opt_raw(
            cfg,
            SANDBOX_DEFAULT_INCUS_CLOUD_INIT,
            cfg.sandbox_default_incus_cloud_init.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_CLOUD_INIT).map(String::as_str),
        ),
        sandbox_default_tart_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_TART_IMAGE,
            cfg.sandbox_default_tart_image.as_deref(),
            o.get(SANDBOX_DEFAULT_TART_IMAGE).map(String::as_str),
        ),
    }
}

/// Full settings view (strict `ENV > DB (UI) > hub.toml > default`).
pub async fn effective(state: &AppState) -> Result<HubSettings, sqlx::Error> {
    let o = db::settings::all(&state.db).await?;
    Ok(resolve_all(
        &state.config,
        state.nodes.hub_endpoint_id(),
        &o,
    ))
}

/// Effective preview host suffix (falls back to config on DB errors).
pub async fn preview_domain(state: &AppState) -> String {
    if state.config.is_env_locked(PREVIEW_DOMAIN) {
        return state.config.preview_domain.clone();
    }
    db::settings::get(&state.db, PREVIEW_DOMAIN)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| state.config.preview_domain.clone())
}

/// Effective origin poll period in seconds (>= [`MIN_POLL_SECS`]).
pub async fn origin_poll_secs(state: &AppState) -> u64 {
    if state.config.is_env_locked(ORIGIN_POLL_SECS) {
        return state.config.origin_poll_secs.max(MIN_POLL_SECS);
    }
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
    if state.config.is_env_locked(DEFAULT_BRANCH) {
        return state.config.default_branch.clone();
    }
    db::settings::get(&state.db, DEFAULT_BRANCH)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| state.config.default_branch.clone())
}

/// What chats that agents start may do.
pub async fn agent_limits(state: &AppState) -> AgentLimits {
    let db_val = db::settings::get(&state.db, AGENT_LIMITS)
        .await
        .ok()
        .flatten();
    resolve_agent_limits(&state.config, db_val.as_deref())
}

/// When nodes sync their folders by themselves.
pub async fn sync_mode(state: &AppState) -> SyncMode {
    if state.config.is_env_locked(SYNC_MODE) {
        return state.config.sync_mode;
    }
    db::settings::get(&state.db, SYNC_MODE)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(state.config.sync_mode)
}

/// Which agent, model and effort do the small jobs (commit messages, chat titles).
pub async fn helper_agent(state: &AppState) -> HelperAgent {
    let db_val = db::settings::get(&state.db, HELPER_AGENT)
        .await
        .ok()
        .flatten();
    resolve_helper_agent(&state.config, db_val.as_deref())
}

/// Effective HTTP(S) URL sandboxes reach the Hub at (`ENV > DB > hub.toml`).
pub async fn hub_guest_url(state: &AppState) -> Option<String> {
    let db_val = db::settings::get(&state.db, HUB_GUEST_URL)
        .await
        .ok()
        .flatten();
    resolve_opt_str(
        &state.config,
        HUB_GUEST_URL,
        state.config.hub_guest_url.as_deref(),
        db_val.as_deref(),
    )
}

/// Configured Git author identity for sandboxes (falls back to Hub git config if unset).
pub async fn sandbox_git_identity(state: &AppState) -> (Option<String>, Option<String>) {
    let name_db = db::settings::get(&state.db, SANDBOX_GIT_NAME)
        .await
        .ok()
        .flatten();
    let email_db = db::settings::get(&state.db, SANDBOX_GIT_EMAIL)
        .await
        .ok()
        .flatten();
    (
        resolve_opt_str(
            &state.config,
            SANDBOX_GIT_NAME,
            state.config.sandbox_git_name.as_deref(),
            name_db.as_deref(),
        ),
        resolve_opt_str(
            &state.config,
            SANDBOX_GIT_EMAIL,
            state.config.sandbox_git_email.as_deref(),
            email_db.as_deref(),
        ),
    )
}

/// Auto-stop idle sandboxes after this many minutes (`0` = disabled).
pub async fn sandbox_idle_stop_mins(state: &AppState) -> u32 {
    if state.config.is_env_locked(SANDBOX_IDLE_STOP_MINS) {
        return state.config.sandbox_idle_stop_mins;
    }
    db::settings::get(&state.db, SANDBOX_IDLE_STOP_MINS)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(state.config.sandbox_idle_stop_mins)
}

/// Resolved Hub-global sandbox image and cloud-init defaults (`ENV > DB > hub.toml`).
/// `None` means fall back to the built-in pullable defaults in `turnout_protocol::sandboxes`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandboxDefaults {
    pub oci_image: Option<String>,
    pub incus_vm_image: Option<String>,
    pub incus_container_image: Option<String>,
    pub incus_cloud_init: Option<String>,
    pub tart_image: Option<String>,
}

/// Effective Hub-global sandbox defaults (`ENV > DB > hub.toml`).
pub async fn sandbox_defaults(state: &AppState) -> SandboxDefaults {
    let o = db::settings::all(&state.db).await.unwrap_or_default();
    let cfg = &state.config;
    SandboxDefaults {
        oci_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_OCI_IMAGE,
            cfg.sandbox_default_oci_image.as_deref(),
            o.get(SANDBOX_DEFAULT_OCI_IMAGE).map(String::as_str),
        ),
        incus_vm_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_INCUS_VM_IMAGE,
            cfg.sandbox_default_incus_vm_image.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_VM_IMAGE).map(String::as_str),
        ),
        incus_container_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE,
            cfg.sandbox_default_incus_container_image.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE)
                .map(String::as_str),
        ),
        incus_cloud_init: resolve_opt_raw(
            cfg,
            SANDBOX_DEFAULT_INCUS_CLOUD_INIT,
            cfg.sandbox_default_incus_cloud_init.as_deref(),
            o.get(SANDBOX_DEFAULT_INCUS_CLOUD_INIT).map(String::as_str),
        ),
        tart_image: resolve_opt_str(
            cfg,
            SANDBOX_DEFAULT_TART_IMAGE,
            cfg.sandbox_default_tart_image.as_deref(),
            o.get(SANDBOX_DEFAULT_TART_IMAGE).map(String::as_str),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn env_overrides_strictly_beat_db_and_toml() {
        let mut cfg = HubConfig::for_test(PathBuf::from("/tmp/hub"));
        cfg.preview_domain = "env.example".into();
        cfg.origin_poll_secs = 90;
        cfg.default_branch = "trunk".into();
        cfg.sync_mode = SyncMode::Manual;
        cfg.agent_max_depth = 5;
        cfg.sandbox_idle_stop_mins = 15;
        cfg.sandbox_default_oci_image = Some("ghcr.io/env/dev:1".into());
        cfg.sandbox_default_incus_vm_image = Some("images:ubuntu/24.04/cloud".into());
        cfg.env_overrides = vec![
            "preview_domain".into(),
            "sync_mode".into(),
            "agent_max_depth".into(),
            "sandbox_default_oci_image".into(),
        ];
        let db: BTreeMap<String, String> = [
            (PREVIEW_DOMAIN.into(), "db.example".into()),
            (ORIGIN_POLL_SECS.into(), "30".into()),
            (DEFAULT_BRANCH.into(), "develop".into()),
            (SYNC_MODE.into(), "automatic".into()),
            (
                AGENT_LIMITS.into(),
                serde_json::to_string(&AgentLimits {
                    max_depth: 9,
                    max_running_per_chat: 20,
                    max_per_family: 50,
                    max_agent_turns: 300,
                })
                .unwrap(),
            ),
            (SANDBOX_IDLE_STOP_MINS.into(), "0".into()),
            (SANDBOX_DEFAULT_OCI_IMAGE.into(), "ghcr.io/db/dev:2".into()),
            (
                SANDBOX_DEFAULT_INCUS_VM_IMAGE.into(),
                "images:debian/13/cloud".into(),
            ),
            (
                SANDBOX_DEFAULT_INCUS_CLOUD_INIT.into(),
                "#cloud-config\npackages: [ripgrep]\n".into(),
            ),
            (
                SANDBOX_DEFAULT_TART_IMAGE.into(),
                "ghcr.io/acme/macos:latest".into(),
            ),
        ]
        .into_iter()
        .collect();

        let eff = resolve_all(&cfg, "ep".into(), &db);
        // Env-locked fields ignore DB overrides:
        assert_eq!(eff.preview_domain, "env.example");
        assert_eq!(eff.sync_mode, SyncMode::Manual);
        assert_eq!(eff.agent_limits.max_depth, 5);
        assert_eq!(
            eff.sandbox_default_oci_image.as_deref(),
            Some("ghcr.io/env/dev:1")
        );
        // Non-env-locked fields honor DB over TOML/default:
        assert_eq!(eff.origin_poll_secs, 30);
        assert_eq!(eff.default_branch, "develop");
        assert_eq!(eff.agent_limits.max_running_per_chat, 20);
        assert_eq!(eff.sandbox_idle_stop_mins, 0);
        assert_eq!(
            eff.sandbox_default_incus_vm_image.as_deref(),
            Some("images:debian/13/cloud")
        );
        assert_eq!(
            eff.sandbox_default_incus_cloud_init.as_deref(),
            Some("#cloud-config\npackages: [ripgrep]\n")
        );
        assert_eq!(
            eff.sandbox_default_tart_image.as_deref(),
            Some("ghcr.io/acme/macos:latest")
        );
    }
}
