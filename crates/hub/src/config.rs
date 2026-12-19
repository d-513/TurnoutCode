//! Hub configuration from CLI flags / env vars (`.env` is loaded by `main`).
//! OWNER: W2. Keep in sync with `.env.example` and AGENTS.md.

use std::path::PathBuf;

#[derive(Clone, Debug, clap::Parser)]
#[command(
    name = "turnout-hub",
    version,
    about = "Turnout Code Hub control plane"
)]
pub struct HubConfig {
    /// HTTP/WS listen address for the UI API (`/api/v1`) and PWA.
    #[arg(long, env = "TURNOUT_HUB_HTTP_ADDR", default_value = "127.0.0.1:7878")]
    pub http_addr: String,

    /// Data dir: `repos/<project-id>.git`, `vault/`, `hub.key`, `hub.endpoint`.
    /// Production: `/var/lib/turnout`.
    #[arg(long, env = "TURNOUT_HUB_DATA_DIR", default_value = "/var/lib/turnout")]
    pub data_dir: PathBuf,

    /// sqlx SQLite URL; default `sqlite:<data_dir>/hub.db`.
    #[arg(long, env = "DATABASE_URL")]
    pub database_url: Option<String>,

    /// Single-user admin login (blueprint §10: V1 is single-user).
    #[arg(long, env = "TURNOUT_ADMIN_USER", default_value = "admin")]
    pub admin_user: String,
    #[arg(long, env = "TURNOUT_ADMIN_PASSWORD", hide_env_values = true)]
    pub admin_password: String,

    /// Static bearer token accepted by the API (CLI / scripts / dev).
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,

    /// 32-byte hex key encrypting `harness_profiles.encrypted_blob`.
    #[arg(long, env = "TURNOUT_SECRET_KEY", hide_env_values = true)]
    pub secret_key: String,

    /// The github.com account, unless one is configured in Settings → Hub → Git hosts.
    #[arg(long, env = "GITHUB_TOKEN", hide_env_values = true)]
    pub github_token: Option<String>,

    /// How often origins, pull requests and CI are checked (Settings can override it).
    #[arg(long, env = "TURNOUT_ORIGIN_POLL_SECS", default_value_t = 45)]
    pub origin_poll_secs: u64,

    /// Built web UI (`apps/web/dist`) served as the PWA at `/`.
    #[arg(long, env = "TURNOUT_WEB_DIST")]
    pub web_dist: Option<PathBuf>,

    /// Web preview host suffix: `<branch>.<project>.<preview_domain>`.
    #[arg(long, env = "TURNOUT_PREVIEW_DOMAIN", default_value = "turnout.local")]
    pub preview_domain: String,

    /// Comma-separated CORS origins (Vite dev server, Tauri).
    #[arg(
        long,
        env = "TURNOUT_CORS_ORIGINS",
        value_delimiter = ',',
        default_value = "http://localhost:5173"
    )]
    pub cors_origins: Vec<String>,

    /// Optional fixed iroh UDP bind port (0 = random).
    #[arg(long, env = "TURNOUT_HUB_IROH_PORT", default_value_t = 0)]
    pub iroh_port: u16,

    /// The Hub's HTTP address as sandboxes reach it (they fetch `turnoutd` from it). A sandbox
    /// backend's own `hub_url` setting wins. Unset: `http://<TURNOUT_HUB_HTTP_ADDR>` unless that is
    /// a loopback address.
    #[arg(long, env = "TURNOUT_HUB_GUEST_URL")]
    pub guest_url: Option<String>,

    /// `turnoutd` binaries for sandboxes: `<dir>/<arch>/turnoutd` or `<dir>/turnoutd-<arch>`
    /// (`x86_64`, `aarch64`). Without one for an arch: the `turnoutd` next to the Hub's binary,
    /// for the Hub's own arch.
    #[arg(long, env = "TURNOUT_GUEST_DAEMON_DIR")]
    pub guest_daemon_dir: Option<std::path::PathBuf>,
}

impl HubConfig {
    /// `DATABASE_URL`, else `hub.db` in the data dir.
    pub fn database_url(&self) -> String {
        self.database_url
            .clone()
            .unwrap_or_else(|| format!("sqlite:{}", self.data_dir.join("hub.db").display()))
    }
}
