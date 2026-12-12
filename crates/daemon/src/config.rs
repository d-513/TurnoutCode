//! `turnoutd` configuration. OWNER: W4. Keep in sync with `.env.example` / AGENTS.md.

use std::path::PathBuf;
use turnout_protocol::model::IsolationTier;

#[derive(Clone, Debug, clap::Parser)]
#[command(
    name = "turnoutd",
    version,
    about = "Turnout Code node daemon (runner + provider)"
)]
pub struct DaemonConfig {
    /// State dir: node.key, daemon.sock, local_cache.db, blobs/.
    #[arg(long, env = "TURNOUT_HOME", default_value_os_t = default_home())]
    pub home: PathBuf,

    /// Hub iroh EndpointId to dial.
    #[arg(long, env = "TURNOUT_HUB_ENDPOINT_ID")]
    pub hub: Option<String>,

    /// Read the Hub EndpointId from a file (dev: `.dev/hub/hub.endpoint`).
    #[arg(long, env = "TURNOUT_HUB_ENDPOINT_FILE")]
    pub hub_endpoint_file: Option<PathBuf>,

    /// One-time join token (first connection only; injected via MMDS/cloud-init on VMs).
    #[arg(long, env = "TURNOUT_JOIN_TOKEN", hide_env_values = true)]
    pub join_token: Option<String>,

    /// Display name (default: hostname).
    #[arg(long, env = "TURNOUT_NODE_NAME")]
    pub name: Option<String>,

    /// `host` for persistent machines, `sandboxed` inside provider-spawned VMs.
    #[arg(long, env = "TURNOUT_ISOLATION_TIER", default_value = "host", value_parser = parse_tier)]
    pub isolation_tier: IsolationTier,

    /// Provider-only (hypervisor hosts).
    #[arg(long)]
    pub no_runner: bool,

    /// Runner-only (spawned VMs / containers / MicroVMs).
    #[arg(long)]
    pub no_provider: bool,

    /// Anchor repos root on persistent hosts: anchors `~/code/<repo>`, agent worktrees in
    /// sibling `~/code/<repo>-turnout/<branch-slug>`.
    #[arg(long, env = "TURNOUT_CODE_ROOT", default_value_os_t = default_code_root())]
    pub code_root: PathBuf,

    /// PTY scrollback ring buffer size in bytes (replayed when a terminal re-attaches).
    #[arg(long, env = "TURNOUT_PTY_RING_BYTES", default_value_t = 64 * 1024)]
    pub pty_ring_bytes: usize,

    /// Debounce window for filesystem-triggered CAS snapshots, in milliseconds.
    #[arg(long, env = "TURNOUT_CAS_DEBOUNCE_MS", default_value_t = 2000)]
    pub cas_debounce_ms: u64,

    /// Control-channel heartbeat interval, in seconds.
    #[arg(long, env = "TURNOUT_HEARTBEAT_SECS", default_value_t = 15)]
    pub heartbeat_secs: u64,

    /// Max reconnect backoff, in seconds (exponential from 1s).
    #[arg(long, env = "TURNOUT_RECONNECT_MAX_SECS", default_value_t = 60)]
    pub reconnect_max_secs: u64,
}

fn parse_tier(s: &str) -> Result<IsolationTier, String> {
    s.parse()
        .map_err(|e: turnout_protocol::model::ParseEnumError| e.to_string())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}
fn default_home() -> PathBuf {
    home_dir().join(".turnout")
}
fn default_code_root() -> PathBuf {
    home_dir().join("code")
}

impl DaemonConfig {
    pub fn node_key_path(&self) -> PathBuf {
        self.home.join("node.key")
    }
    pub fn socket_path(&self) -> PathBuf {
        self.home.join("daemon.sock")
    }
    pub fn local_cache_path(&self) -> PathBuf {
        self.home.join("local_cache.db")
    }
    pub fn blob_dir(&self) -> PathBuf {
        self.home.join("blobs")
    }
    /// Root for materialized harness profiles when no RAM-backed tmpfs is available.
    pub fn profiles_dir(&self) -> PathBuf {
        self.home.join("profiles")
    }

    /// Hub EndpointId: `--hub` wins, else the contents of `--hub-endpoint-file`.
    pub async fn resolve_hub_endpoint(&self) -> anyhow::Result<Option<String>> {
        if let Some(h) = self.hub.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(Some(h.to_owned()));
        }
        if let Some(path) = &self.hub_endpoint_file {
            match tokio::fs::read_to_string(path).await {
                Ok(s) if !s.trim().is_empty() => return Ok(Some(s.trim().to_owned())),
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(None)
    }

    /// Display name: `--name` or the hostname.
    pub fn display_name(&self) -> String {
        if let Some(n) = self.name.as_deref().filter(|s| !s.is_empty()) {
            return n.to_owned();
        }
        std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::process::Command::new("hostname")
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "turnout-node".to_owned())
    }

    /// Config rooted at `home` with defaults (tests, embedding).
    pub fn for_home(home: impl Into<PathBuf>) -> Self {
        use clap::Parser;
        let mut cfg = Self::parse_from(["turnoutd"]);
        cfg.home = home.into();
        cfg
    }
}
