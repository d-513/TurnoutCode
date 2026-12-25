//! Hub configuration: built-in default < `hub.toml` < `TURNOUT_*` (`.env` is loaded by `main`) <
//! flags; Settings → Hub (`hub_settings`, see `settings.rs`) overrides a few on top. Each field's
//! name is its file key; env and flag are derived from it (`turnout_protocol::layered`).
//! Keep in sync with `docs/CONFIG.md`, `.env.example` and `nix/hub-module.nix`.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches};
use turnout_protocol::layered;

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

    /// Single-user admin login (blueprint §10: V1 is single-user).
    #[arg(long, env = "TURNOUT_ADMIN_USER", default_value = "admin")]
    pub admin_user: String,
    #[arg(long, env = "TURNOUT_ADMIN_PASSWORD", hide_env_values = true)]
    pub admin_password: String,

    /// Static bearer token accepted by the API (CLI / scripts / dev).
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,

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
}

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
        Self::from_arg_matches(&cmd.try_get_matches_from(args)?)
    }

    /// `database_url`, else `hub.db` in the data dir.
    pub fn database_url(&self) -> String {
        self.database_url
            .clone()
            .unwrap_or_else(|| format!("sqlite:{}", self.hub_data_dir.join("hub.db").display()))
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
