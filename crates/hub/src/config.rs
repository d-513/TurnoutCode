//! Hub configuration: strict precedence **built-in default < `hub.toml` < UI (`hub_settings`) <
//! `TURNOUT_*` env (`.env` loaded by `main`) < CLI flags**. Each field's name is its file key;
//! env and flag are derived from it (`turnout_protocol::layered`).
//! Keep in sync with `docs/CONFIG.md`, `.env.example` and `nix/hub-module.nix`.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches};
use turnout_protocol::{
    agents::AgentLimits,
    layered,
    model::{Effort, HarnessKind},
    models::HelperAgent,
    sync::SyncMode,
};

/// File name of the Hub's config file in `$XDG_CONFIG_HOME/turnout`.
pub const FILE: &str = "hub.toml";

#[derive(Clone, Debug, clap::Parser)]
#[command(
    name = "turnout-hub",
    version,
    about = "Turnout Code Hub control plane"
)]
pub struct HubConfig {
    /// The config file (TOML, keys = these options' names). Default
    /// `$XDG_CONFIG_HOME/turnout/hub.toml`, which may be missing; a file named here must exist.
    #[arg(long, env = "TURNOUT_HUB_CONFIG")]
    pub hub_config: Option<PathBuf>,

    /// HTTP/WS listen address for the UI API (`/api/v1`) and PWA.
    #[arg(long, env = "TURNOUT_HUB_HTTP_ADDR", default_value = "127.0.0.1:7878")]
    pub hub_http_addr: String,

    /// Data dir: `hub.db`, `repos/<project-id>.git`, `vault/`, `hub.key`, `hub.endpoint`.
    /// Default `$XDG_DATA_HOME/turnout/hub`; services use `/var/lib/turnout`.
    #[arg(long, env = "TURNOUT_HUB_DATA_DIR", default_value_os_t = default_data_dir())]
    pub hub_data_dir: PathBuf,

    /// sqlx SQLite URL; default `sqlite:<hub_data_dir>/hub.db`.
    #[arg(long, env = "TURNOUT_DATABASE_URL")]
    pub database_url: Option<String>,

    /// Bootstrap admin account username (created on startup when `admin_password` or `api_token`
    /// is set).
    #[arg(long, env = "TURNOUT_ADMIN_USER", default_value = "admin")]
    pub admin_user: String,
    #[arg(
        long,
        env = "TURNOUT_ADMIN_PASSWORD",
        default_value = "",
        hide_env_values = true
    )]
    pub admin_password: String,

    /// Static bearer token accepted by the API (authenticates as the bootstrap admin).
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,

    /// Optional OIDC issuer URL (enables OIDC sign-in when set).
    #[arg(long, env = "TURNOUT_OIDC_ISSUER")]
    pub oidc_issuer: Option<String>,
    /// OIDC client ID (required when `oidc_issuer` is set).
    #[arg(long, env = "TURNOUT_OIDC_CLIENT_ID")]
    pub oidc_client_id: Option<String>,
    /// OIDC client secret (optional for public PKCE clients).
    #[arg(long, env = "TURNOUT_OIDC_CLIENT_SECRET", hide_env_values = true)]
    pub oidc_client_secret: Option<String>,
    /// OIDC callback URL (optional; derived from request `X-Forwarded-Proto` + `Host` if unset).
    #[arg(long, env = "TURNOUT_OIDC_REDIRECT_URL")]
    pub oidc_redirect_url: Option<String>,
    /// OIDC scopes requested during sign-in.
    #[arg(
        long,
        env = "TURNOUT_OIDC_SCOPES",
        default_value = "openid profile email"
    )]
    pub oidc_scopes: String,
    /// Display label for the OIDC button on the sign-in screen.
    #[arg(long, env = "TURNOUT_OIDC_PROVIDER_NAME", default_value = "SSO")]
    pub oidc_provider_name: String,
    /// Automatically create a Turnout account on first OIDC sign-in.
    #[arg(
        long,
        env = "TURNOUT_OIDC_AUTO_PROVISION",
        value_parser = layered::parse_switch,
        default_value = "on",
        num_args = 0..=1,
        default_missing_value = "on",
        action = clap::ArgAction::Set
    )]
    pub oidc_auto_provision: bool,
    /// Comma-separated verified emails promoted to `admin` on OIDC sign-in.
    #[arg(long, env = "TURNOUT_OIDC_ADMIN_EMAILS", value_delimiter = ',')]
    pub oidc_admin_emails: Vec<String>,
    /// Comma-separated OIDC groups promoted to `admin` on OIDC sign-in.
    #[arg(long, env = "TURNOUT_OIDC_ADMIN_GROUPS", value_delimiter = ',')]
    pub oidc_admin_groups: Vec<String>,
    /// Comma-separated verified emails allowed to sign in via OIDC.
    #[arg(long, env = "TURNOUT_OIDC_ALLOWED_EMAILS", value_delimiter = ',')]
    pub oidc_allowed_emails: Vec<String>,
    /// Comma-separated verified email domains allowed to sign in via OIDC.
    #[arg(long, env = "TURNOUT_OIDC_ALLOWED_DOMAINS", value_delimiter = ',')]
    pub oidc_allowed_domains: Vec<String>,
    /// Comma-separated OIDC groups allowed to sign in via OIDC.
    #[arg(long, env = "TURNOUT_OIDC_ALLOWED_GROUPS", value_delimiter = ',')]
    pub oidc_allowed_groups: Vec<String>,
    /// Disable username/password sign-in (requires OIDC to be configured).
    #[arg(
        long,
        env = "TURNOUT_DISABLE_PASSWORD_LOGIN",
        value_parser = layered::parse_switch,
        default_value = "off",
        num_args = 0..=1,
        default_missing_value = "on",
        action = clap::ArgAction::Set
    )]
    pub disable_password_login: bool,

    /// 32-byte hex key sealing every stored secret.
    #[arg(long, env = "TURNOUT_SECRET_KEY", hide_env_values = true)]
    pub secret_key: String,

    /// The github.com account, unless one is configured in Settings → Hub → Git hosts.
    #[arg(long, env = "TURNOUT_GITHUB_TOKEN", hide_env_values = true)]
    pub github_token: Option<String>,

    /// How often origins, pull requests and CI are checked (Settings can override it).
    #[arg(long, env = "TURNOUT_ORIGIN_POLL_SECS", default_value_t = 45)]
    pub origin_poll_secs: u64,

    /// Built web UI (`apps/web/dist`) served as the PWA at `/`.
    #[arg(long, env = "TURNOUT_WEB_DIST")]
    pub web_dist: Option<PathBuf>,

    /// Web preview host suffix: `<branch>.<project>.<preview_domain>` (Settings can override it).
    #[arg(long, env = "TURNOUT_PREVIEW_DOMAIN", default_value = "localhost")]
    pub preview_domain: String,

    /// Comma-separated extra CORS origins; the desktop app's origins are always allowed.
    #[arg(long, env = "TURNOUT_CORS_ORIGINS", value_delimiter = ',')]
    pub cors_origins: Vec<String>,

    /// Fixed iroh UDP bind port (0 = random).
    #[arg(long, env = "TURNOUT_HUB_IROH_PORT", default_value_t = 0)]
    pub hub_iroh_port: u16,

    /// Extra `IP:port` UDP addresses advertised in `GET /api/v1/health` ahead of bound sockets
    /// (useful when the Hub runs inside a NATted container so LAN nodes dial the host directly).
    #[arg(long, env = "TURNOUT_HUB_IROH_ADVERTISE_ADDRS", value_delimiter = ',')]
    pub hub_iroh_advertise_addrs: Vec<String>,

    /// The Hub's HTTP address as sandboxes reach it (they fetch `turnoutd` from it). A sandbox
    /// backend's own `hub_url` setting wins. Unset: `http://<hub_http_addr>` unless that is a
    /// loopback address.
    #[arg(long, env = "TURNOUT_HUB_GUEST_URL")]
    pub hub_guest_url: Option<String>,

    /// `turnoutd` binaries for sandboxes: `<dir>/<arch>/turnoutd` or `<dir>/turnoutd-<arch>`
    /// (`x86_64`, `aarch64`). Without one for an arch: the `turnoutd` next to the Hub's binary,
    /// for the Hub's own arch.
    #[arg(long, env = "TURNOUT_GUEST_DAEMON_DIR")]
    pub guest_daemon_dir: Option<PathBuf>,

    /// Allow editing global Hub settings from the web/desktop UI (`PATCH /api/v1/settings`).
    /// Set to `off` (`false`) in `hub.toml` or `TURNOUT_ALLOW_UI_CONFIG_EDIT=off` to make Hub
    /// settings read-only from the UI.
    #[arg(
        long,
        env = "TURNOUT_ALLOW_UI_CONFIG_EDIT",
        value_parser = layered::parse_switch,
        default_value = "on",
        num_args = 0..=1,
        default_missing_value = "on",
        action = clap::ArgAction::Set
    )]
    pub allow_ui_config_edit: bool,

    /// Default branch for new projects when neither the request nor origin specifies one.
    #[arg(long, env = "TURNOUT_DEFAULT_BRANCH", default_value = "main")]
    pub default_branch: String,

    /// When nodes sync folders to the Hub (`automatic` or `manual`).
    #[arg(
        long,
        env = "TURNOUT_SYNC_MODE",
        default_value = "automatic",
        value_parser = parse_sync_mode
    )]
    pub sync_mode: SyncMode,

    /// Max subagent nesting depth (user chat = 0; 1..=10000).
    #[arg(long, env = "TURNOUT_AGENT_MAX_DEPTH", default_value_t = 3)]
    pub agent_max_depth: u32,

    /// Max concurrent running subagents per parent chat (1..=10000).
    #[arg(long, env = "TURNOUT_AGENT_MAX_RUNNING_PER_CHAT", default_value_t = 10)]
    pub agent_max_running_per_chat: u32,

    /// Max total non-stopped chats in one agent family (1..=10000).
    #[arg(long, env = "TURNOUT_AGENT_MAX_PER_FAMILY", default_value_t = 40)]
    pub agent_max_per_family: u32,

    /// Max agent-initiated turns in a family before pausing for user Continue (1..=10000).
    #[arg(long, env = "TURNOUT_AGENT_MAX_AGENT_TURNS", default_value_t = 200)]
    pub agent_max_agent_turns: u32,

    /// Agent harness used for small Hub helper jobs (commit messages, chat titles). Unset = automatic.
    #[arg(long, env = "TURNOUT_HELPER_AGENT_HARNESS", value_parser = parse_harness)]
    pub helper_agent_harness: Option<HarnessKind>,

    /// Model ID used by the helper agent (only applies when `helper_agent_harness` is set).
    #[arg(long, env = "TURNOUT_HELPER_AGENT_MODEL")]
    pub helper_agent_model: Option<String>,

    /// Effort level used by the helper agent (`low`, `medium`, `high`, `xhigh`, `max`).
    #[arg(long, env = "TURNOUT_HELPER_AGENT_EFFORT", value_parser = parse_effort)]
    pub helper_agent_effort: Option<Effort>,

    /// Git `user.name` configured in newly provisioned sandboxes.
    #[arg(long, env = "TURNOUT_SANDBOX_GIT_NAME")]
    pub sandbox_git_name: Option<String>,

    /// Git `user.email` configured in newly provisioned sandboxes.
    #[arg(long, env = "TURNOUT_SANDBOX_GIT_EMAIL")]
    pub sandbox_git_email: Option<String>,

    /// Auto-stop idle sandboxes after this many minutes (`0` = disabled).
    #[arg(long, env = "TURNOUT_SANDBOX_IDLE_STOP_MINS", default_value_t = 0)]
    pub sandbox_idle_stop_mins: u32,

    /// Global default OCI image (Docker / Podman / krun / kata) when `.turnout.toml` and backend
    /// settings don't override it.
    #[arg(long, env = "TURNOUT_SANDBOX_DEFAULT_OCI_IMAGE")]
    pub sandbox_default_oci_image: Option<String>,

    /// Global default Incus VM image (`images:fedora/45/cloud` when unset).
    #[arg(long, env = "TURNOUT_SANDBOX_DEFAULT_INCUS_VM_IMAGE")]
    pub sandbox_default_incus_vm_image: Option<String>,

    /// Global default Incus container image (`images:fedora/45/cloud` when unset).
    #[arg(long, env = "TURNOUT_SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE")]
    pub sandbox_default_incus_container_image: Option<String>,

    /// Global default `cloud-init.user-data` for Incus instances.
    #[arg(long, env = "TURNOUT_SANDBOX_DEFAULT_INCUS_CLOUD_INIT")]
    pub sandbox_default_incus_cloud_init: Option<String>,

    /// Global default Tart VM image (`ghcr.io/cirruslabs/macos-sequoia-base:latest` when unset).
    #[arg(long, env = "TURNOUT_SANDBOX_DEFAULT_TART_IMAGE")]
    pub sandbox_default_tart_image: Option<String>,

    /// Resolved path to `hub.toml` (not a CLI flag).
    #[arg(skip)]
    pub config_path: PathBuf,

    /// Option names set by `TURNOUT_*` env vars or CLI flags (strictly supersede TOML & DB UI).
    #[arg(skip)]
    pub env_overrides: Vec<String>,
}

fn parse_sync_mode(s: &str) -> Result<SyncMode, String> {
    s.trim().to_ascii_lowercase().parse()
}

fn parse_harness(s: &str) -> Result<HarnessKind, String> {
    s.trim()
        .to_ascii_lowercase()
        .parse()
        .map_err(|e: turnout_protocol::model::ParseEnumError| e.to_string())
}

fn parse_effort(s: &str) -> Result<Effort, String> {
    s.trim()
        .to_ascii_lowercase()
        .parse()
        .map_err(|e: turnout_protocol::model::ParseEnumError| e.to_string())
}

/// Hub option keys that correspond to fields shown in Settings → Hub.
pub const UI_SETTING_KEYS: &[&str] = &[
    "preview_domain",
    "origin_poll_secs",
    "default_branch",
    "sync_mode",
    "agent_max_depth",
    "agent_max_running_per_chat",
    "agent_max_per_family",
    "agent_max_agent_turns",
    "helper_agent_harness",
    "helper_agent_model",
    "helper_agent_effort",
    "hub_guest_url",
    "sandbox_git_name",
    "sandbox_git_email",
    "sandbox_idle_stop_mins",
    "sandbox_default_oci_image",
    "sandbox_default_incus_vm_image",
    "sandbox_default_incus_container_image",
    "sandbox_default_incus_cloud_init",
    "sandbox_default_tart_image",
];

fn default_data_dir() -> PathBuf {
    layered::data_home().join("hub")
}

impl HubConfig {
    /// Command line, environment and config file; exits with clap's message on an error.
    pub fn load() -> Self {
        Self::load_from(std::env::args_os()).unwrap_or_else(|e| e.exit())
    }

    pub fn load_from(
        args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Result<Self, clap::Error> {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        let named = layered::pre_scan(Self::command(), &args, "hub_config");
        let path = named
            .clone()
            .unwrap_or_else(|| layered::config_home().join(FILE));
        let bad = |m: String| Self::command().error(clap::error::ErrorKind::InvalidValue, m);
        let file = layered::read_file(&path, named.is_some()).map_err(bad)?;
        let cmd = layered::apply_file(Self::command(), &file, &[], &["hub_config"])
            .map_err(|e| bad(format!("{}: {e}", path.display())))?;
        let matches = cmd.clone().try_get_matches_from(args)?;
        let env_overrides = layered::env_overrides(&cmd, &matches, &[]);
        let mut cfg = Self::from_arg_matches(&matches)?;
        cfg.config_path = path;
        cfg.env_overrides = env_overrides;
        Ok(cfg)
    }

    /// True when `key` was supplied by a `TURNOUT_*` environment variable or CLI flag
    /// (and therefore strictly supersedes `hub.toml` and UI / `hub_settings` DB edits).
    pub fn is_env_locked(&self, key: &str) -> bool {
        self.env_overrides.iter().any(|k| k == key)
    }

    /// Subset of [`Self::env_overrides`] that correspond to editable Hub UI settings.
    pub fn ui_env_overrides(&self) -> Vec<String> {
        self.env_overrides
            .iter()
            .filter(|k| UI_SETTING_KEYS.contains(&k.as_str()))
            .cloned()
            .collect()
    }

    /// Subagent limits from `hub.toml` / env / defaults.
    pub fn agent_limits(&self) -> AgentLimits {
        let d = AgentLimits::default();
        let clamp = |v: u32, fallback: u32| {
            if (1..=AgentLimits::MAX).contains(&v) {
                v
            } else {
                fallback
            }
        };
        AgentLimits {
            max_depth: clamp(self.agent_max_depth, d.max_depth),
            max_running_per_chat: clamp(self.agent_max_running_per_chat, d.max_running_per_chat),
            max_per_family: clamp(self.agent_max_per_family, d.max_per_family),
            max_agent_turns: clamp(self.agent_max_agent_turns, d.max_agent_turns),
        }
    }

    /// Helper agent choice from `hub.toml` / env / defaults.
    pub fn helper_agent(&self) -> HelperAgent {
        let model = self
            .helper_agent_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|_| self.helper_agent_harness.is_some())
            .map(str::to_owned);
        HelperAgent {
            harness: self.helper_agent_harness,
            model,
            effort: self.helper_agent_effort,
        }
    }

    /// `database_url`, else `hub.db` in the data dir.
    pub fn database_url(&self) -> String {
        self.database_url
            .clone()
            .unwrap_or_else(|| format!("sqlite:{}", self.hub_data_dir.join("hub.db").display()))
    }

    pub fn oidc_issuer(&self) -> Option<&str> {
        self.oidc_issuer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn oidc_client_id(&self) -> Option<&str> {
        self.oidc_client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn oidc_enabled(&self) -> bool {
        self.oidc_issuer().is_some()
    }

    /// Validate auth configuration invariants before starting the Hub.
    pub fn validate_auth(&self) -> anyhow::Result<()> {
        if let Some(issuer) = self.oidc_issuer() {
            let parsed = reqwest::Url::parse(issuer)
                .map_err(|e| anyhow::anyhow!("TURNOUT_OIDC_ISSUER is not a valid URL: {e}"))?;
            anyhow::ensure!(
                matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
                "TURNOUT_OIDC_ISSUER must be an http:// or https:// URL"
            );
            anyhow::ensure!(
                self.oidc_client_id().is_some(),
                "TURNOUT_OIDC_CLIENT_ID is required when TURNOUT_OIDC_ISSUER is set"
            );
            if let Some(redir) = self
                .oidc_redirect_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let u = reqwest::Url::parse(redir).map_err(|e| {
                    anyhow::anyhow!("TURNOUT_OIDC_REDIRECT_URL is not a valid URL: {e}")
                })?;
                anyhow::ensure!(
                    matches!(u.scheme(), "http" | "https") && u.host_str().is_some(),
                    "TURNOUT_OIDC_REDIRECT_URL must be an http:// or https:// URL"
                );
            }
        }
        if self.disable_password_login && !self.oidc_enabled() {
            anyhow::bail!(
                "TURNOUT_DISABLE_PASSWORD_LOGIN is enabled, but TURNOUT_OIDC_ISSUER is not configured"
            );
        }
        Ok(())
    }

    /// Sensible defaults for tests (override fields as needed).
    pub fn for_test(hub_data_dir: PathBuf) -> Self {
        Self {
            hub_config: None,
            hub_http_addr: "127.0.0.1:0".into(),
            hub_data_dir,
            database_url: Some("sqlite::memory:".into()),
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            api_token: None,
            oidc_issuer: None,
            oidc_client_id: None,
            oidc_client_secret: None,
            oidc_redirect_url: None,
            oidc_scopes: "openid profile email".into(),
            oidc_provider_name: "SSO".into(),
            oidc_auto_provision: true,
            oidc_admin_emails: vec![],
            oidc_admin_groups: vec![],
            oidc_allowed_emails: vec![],
            oidc_allowed_domains: vec![],
            oidc_allowed_groups: vec![],
            disable_password_login: false,
            secret_key: "ab".repeat(32),
            github_token: None,
            origin_poll_secs: 45,
            web_dist: None,
            preview_domain: "turnout.local".into(),
            cors_origins: vec![],
            hub_iroh_port: 0,
            hub_iroh_advertise_addrs: vec![],
            hub_guest_url: None,
            guest_daemon_dir: None,
            allow_ui_config_edit: true,
            default_branch: "main".into(),
            sync_mode: SyncMode::Automatic,
            agent_max_depth: AgentLimits::default().max_depth,
            agent_max_running_per_chat: AgentLimits::default().max_running_per_chat,
            agent_max_per_family: AgentLimits::default().max_per_family,
            agent_max_agent_turns: AgentLimits::default().max_agent_turns,
            helper_agent_harness: None,
            helper_agent_model: None,
            helper_agent_effort: None,
            sandbox_git_name: None,
            sandbox_git_email: None,
            sandbox_idle_stop_mins: 0,
            sandbox_default_oci_image: None,
            sandbox_default_incus_vm_image: None,
            sandbox_default_incus_container_image: None,
            sandbox_default_incus_cloud_init: None,
            sandbox_default_tart_image: None,
            config_path: layered::config_home().join(FILE),
            env_overrides: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_rule() {
        assert_eq!(
            layered::misnamed(&HubConfig::command()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn file_then_env_then_flags() {
        // nextest runs each test in its own process; `make` exports `.env`.
        for (k, _) in std::env::vars_os() {
            if k.to_str()
                .is_some_and(|k| k.starts_with(layered::ENV_PREFIX))
            {
                unsafe { std::env::remove_var(k) };
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.toml");
        std::fs::write(
            &path,
            "admin_password = \"pw\"\nsecret_key = \"k\"\norigin_poll_secs = 60\n\
             preview_domain = \"file.example\"\ncors_origins = [\"https://a\", \"https://b\"]\n",
        )
        .unwrap();
        let p = path.to_str().unwrap();
        let cfg = HubConfig::load_from(["hub", "--hub-config", p]).unwrap();
        assert_eq!(cfg.origin_poll_secs, 60);
        assert_eq!(cfg.preview_domain, "file.example");
        assert_eq!(cfg.cors_origins, ["https://a", "https://b"]);
        let cfg =
            HubConfig::load_from(["hub", "--hub-config", p, "--origin-poll-secs", "90"]).unwrap();
        assert_eq!(cfg.origin_poll_secs, 90);

        std::fs::write(&path, "hub_config = \"/x\"\n").unwrap();
        assert!(HubConfig::load_from(["hub", "--hub-config", p]).is_err());
        std::fs::write(&path, "http_addr = \"0.0.0.0:1\"\n").unwrap();
        let e = HubConfig::load_from(["hub", "--hub-config", p]).unwrap_err();
        assert!(e.to_string().contains("unknown option `http_addr`"), "{e}");
        let missing = dir.path().join("nope.toml");
        assert!(HubConfig::load_from(["hub", "--hub-config", missing.to_str().unwrap()]).is_err());
    }
}
