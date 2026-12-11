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
}
