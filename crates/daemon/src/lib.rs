//! # turnout-daemon (`turnoutd`) — unified node daemon (blueprint §3).
//!
//! One binary, two composable roles over one outbound iroh connection:
//! * **runner** (`runner::*`): workspaces, Git/CAS sync, ACP harnesses, PTYs, tunnels.
//! * **provider** (`provider::*`): `ComputeProvider` for Incus / Proxmox / Firecracker.
//!
//! Also a library: the Tauri desktop app calls [`smart_attach`] (Desktop Smart Attach).
//!
//! | Module         | Owner | Responsibility                                               |
//! |----------------|-------|--------------------------------------------------------------|
//! | `config`       | W4    | `DaemonConfig` (clap + env), `~/.turnout` paths              |
//! | `identity`     | W4    | `~/.turnout/node.key` iroh identity (shared with Desktop)    |
//! | `local_cache`  | W4    | `~/.turnout/local_cache.db` (sqlx, `migrations/daemon`)      |
//! | `hub_client`   | W4    | iroh dial, Hello/Welcome, control loop, reconnect, outbox    |
//! | `ipc`          | W4    | `~/.turnout/daemon.sock` local control socket (Smart Attach) |
//! | `capabilities` | W4    | detect harness CLIs, git, GUI stack                          |
//! | `runner::*`    | W4    | workspace, acp, pty, git_proxy, cas_sync, tunnels            |
//! | `provider::*`  | W1    | `ComputeProvider` trait + incus / proxmox / firecracker      |

pub mod capabilities;
pub mod config;
pub mod hub_client;
pub mod identity;
pub mod ipc;
pub mod local_cache;
pub mod provider;
pub mod runner;

use config::DaemonConfig;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// Run the daemon until `shutdown` is cancelled.
pub async fn run(cfg: DaemonConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
    tokio::fs::create_dir_all(&cfg.home).await?;
    let _cache = local_cache::open(&cfg.local_cache_path()).await?;
    tracing::info!(home = %cfg.home.display(), runner = !cfg.no_runner, provider = !cfg.no_provider, "turnoutd starting");
    // TODO(W4): identity, capabilities, provider::detect, ipc::serve, hub_client::run loop.
    shutdown.cancelled().await;
    Ok(())
}

/// Result of [`smart_attach`].
pub enum Attach {
    /// A standalone `turnoutd` is already running; talk to it via `socket`.
    External { socket: PathBuf },
    /// No standalone daemon: one was started inside this process.
    InProcess(DaemonHandle),
}

/// Handle to an in-process daemon (Desktop keeps it alive while minimized to tray).
pub struct DaemonHandle {
    pub shutdown: CancellationToken,
    pub join: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl DaemonHandle {
    pub async fn stop(self) -> anyhow::Result<()> {
        self.shutdown.cancel();
        self.join.await?
    }
}

/// Desktop Smart Attach (blueprint §3): if `~/.turnout/daemon.sock` answers, attach to it;
/// otherwise start the daemon in-process. Both use the same `~/.turnout/node.key`.
pub async fn smart_attach(cfg: DaemonConfig) -> anyhow::Result<Attach> {
    let socket = cfg.socket_path();
    if ipc::probe(&socket).await {
        return Ok(Attach::External { socket });
    }
    let shutdown = CancellationToken::new();
    let join = tokio::spawn(run(cfg, shutdown.clone()));
    Ok(Attach::InProcess(DaemonHandle { shutdown, join }))
}
