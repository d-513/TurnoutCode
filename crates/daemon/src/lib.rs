//! # turnout-daemon (`turnoutd`) — unified node daemon (blueprint §3).
//!
//! One binary, two composable roles over one outbound iroh connection:
//! * **runner** (`runner::*`): workspaces, Git/CAS sync, ACP harnesses, PTYs, tunnels.
//! * **executor** (`executor::*`): sandboxes this computer runs itself (Firecracker), and
//!   forwarding to Incus / Proxmox APIs the Hub drives through this computer (`forward`).
//!
//! Also a library: the Tauri desktop app calls [`smart_attach`] (Desktop Smart Attach).
//!
//! | Module         | Owner | Responsibility                                               |
//! |----------------|-------|--------------------------------------------------------------|
//! | `config`       | W4    | `DaemonConfig` (clap + env), paths (XDG), in-app            |
//! |                |       | `LocalSettings` (`settings.json` overlay, `SettingsStore`) |
//! | `enroll`       | W4    | Hub discovery (`/health`) + auto-enroll join-token minting   |
//! | `identity`     | W4    | `node.key` iroh identity (shared with Desktop)               |
//! | `local_cache`  | W4    | `local_cache.db` (sqlx, `migrations/daemon`)                 |
//! | `hub_client`   | W4    | iroh dial, Hello/Welcome, control loop, reconnect, outbox    |
//! | `ipc`          | W4    | `daemon.sock` local control socket (Smart Attach)            |
//! | `capabilities` | W4    | detect harness CLIs, git, GUI stack                          |
//! | `agent_config` | W4    | find/read known agent dotfiles for import into Hub profiles  |
//! | `node`         | W4    | routes HubRequests/streams to runner + executor; IPC status  |
//! | `runner::*`    | W4    | workspace, acp, pty, git_proxy, cas_sync, tunnels, profile   |
//! | `executor::*`  | W1    | `Executor` trait + firecracker, `forward` (route to APIs)    |

pub mod agent_config;
pub mod capabilities;
pub mod child_env;
pub mod config;
pub mod enroll;
pub mod executor;
pub mod hub_client;
pub mod identity;
pub mod ipc;
pub mod link;
pub mod local_cache;
pub mod local_view;
pub mod logins;
pub mod mask;
pub mod node;
pub mod runner;
pub mod tls;

use config::DaemonConfig;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// Run the daemon until `shutdown` is cancelled (or an IPC `shutdown` request).
///
/// Boot order: state dir + lock -> IPC socket (fails fast if another daemon owns it) -> local cache
/// -> `node.key` -> executor detection -> capabilities -> runner (git proxy, CAS, ACP,
/// PTY) -> hub client reconnect loop.
pub async fn run(cfg: DaemonConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
    use std::sync::Arc;
    // In-app settings (`settings.json`) override env/CLI values.
    let cfg = cfg.with_saved_settings();
    let _lock = lock_state(&cfg.state_dir())?;
    let settings = Arc::new(config::SettingsStore::new(&cfg, true));
    let ipc_server = ipc::IpcServer::bind(&cfg.socket_path())
        .await?
        .with_settings(settings.clone());
    let cache = local_cache::LocalCache::open(&cfg.local_cache_path()).await?;
    let secret_key = identity::load_or_create(&cfg.node_key_path()).await?;
    let endpoint_id = secret_key.public().to_string();
    let executor::Detected {
        executors,
        capabilities: executor_caps,
    } = executor::detect(&cfg).await;
    let capabilities = capabilities::detect(&cfg, executor_caps).await;
    let host = capabilities::host_info();
    let name = cfg.display_name();
    tracing::info!(
        state = %cfg.state_dir().display(),
        settings = %cfg.settings_path().display(),
        socket = %cfg.socket_path().display(),
        %endpoint_id,
        runner = !cfg.no_runner,
        executors = executors.len(),
        harnesses = ?capabilities.runner.as_ref().map(|r| &r.harnesses),
        cpus = host.cpus,
        "turnoutd starting"
    );

    let link = hub_client::HubLink::new(cache.clone());
    let runner = if cfg.no_runner {
        None
    } else {
        Some(runner::Runner::start(&cfg, link.clone(), cache.clone(), shutdown.clone()).await?)
    };
    if let Some(r) = &runner {
        r.workspaces
            .set_roots(cfg.code_root.clone(), cfg.worktree_root.clone());
        // Saved code_root / worktree_root (new workspaces), browser_path and isolate_network (chats
        // that start from now on) apply without a restart.
        let weak = Arc::downgrade(r);
        settings.set_on_apply(move |c| {
            if let Some(r) = weak.upgrade() {
                r.workspaces
                    .set_roots(c.code_root.clone(), c.worktree_root.clone());
                r.browsers.set_configured(c.browser.clone());
                r.ports.isolate(c.isolate_network);
                tracing::info!(code_root = %c.code_root.display(),
                    worktree_root = ?c.worktree_root, "workspace roots updated from settings");
            }
        });
    }
    let node = Arc::new(node::Node {
        link: link.clone(),
        cache,
        runner,
        executors,
        forward: executor::forward::ForwardTargets::new(
            cfg.isolation_tier == turnout_protocol::model::IsolationTier::Sandboxed,
        ),
        endpoint_id,
        name: name.clone(),
        capabilities: capabilities.clone(),
        host,
    });

    let ipc_task = tokio::spawn(ipc_server.serve(node.clone(), cfg.state_dir(), shutdown.clone()));
    let params = hub_client::ClientParams {
        cfg: cfg.clone(),
        secret_key,
        name,
        capabilities,
    };
    let hub_task = tokio::spawn(hub_client::run(params, link, node, shutdown.clone()));

    shutdown.cancelled().await;
    tracing::info!("turnoutd shutting down");
    let _ = ipc_task.await;
    match tokio::time::timeout(std::time::Duration::from_secs(5), hub_task).await {
        Ok(Ok(Err(e))) => tracing::warn!(error = %e, "hub client exited with error"),
        Err(_) => tracing::warn!("hub client did not stop in time"),
        _ => {}
    }
    Ok(())
}

/// Hold the state dir for as long as the returned file is open. The socket alone can't tell:
/// two sessions may disagree on `XDG_RUNTIME_DIR` and still share one node identity.
fn lock_state(dir: &std::path::Path) -> anyhow::Result<std::fs::File> {
    config::create_private_dir(dir)
        .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", dir.display()))?;
    let file = std::fs::File::create(dir.join("daemon.lock"))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            anyhow::bail!("another turnoutd is already using {}", dir.display())
        }
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::warn!(error = %e, dir = %dir.display(), "cannot lock the state directory");
        }
    }
    Ok(file)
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

/// Desktop Smart Attach (blueprint §3): if `daemon.sock` answers, attach to it;
/// otherwise start the daemon in-process. Both use the same `node.key`.
///
/// The in-process daemon binds `daemon.sock` itself, so a second Desktop instance (or a
/// later standalone `turnoutd`) sees it as running.
pub async fn smart_attach(cfg: DaemonConfig) -> anyhow::Result<Attach> {
    let socket = cfg.socket_path();
    if ipc::probe(&socket).await {
        return Ok(Attach::External { socket });
    }
    let shutdown = CancellationToken::new();
    let join = tokio::spawn(run(cfg, shutdown.clone()));
    // Wait until the embedded daemon answers (or fails to boot).
    for _ in 0..100 {
        if join.is_finished() || ipc::probe(&socket).await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    if join.is_finished() {
        return match join.await? {
            Ok(()) => anyhow::bail!("embedded daemon exited immediately"),
            Err(e) => Err(e),
        };
    }
    Ok(Attach::InProcess(DaemonHandle { shutdown, join }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn smart_attach_embeds_then_attaches() {
        let home = tempfile::tempdir().unwrap();
        let mut cfg = DaemonConfig::for_home(home.path());
        cfg.hub = None;
        cfg.hub_endpoint_file = None;
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.no_executor = true;
        cfg.code_root = home.path().join("code");

        let first = smart_attach(cfg.clone()).await.unwrap();
        let handle = match first {
            Attach::InProcess(h) => h,
            Attach::External { .. } => panic!("nothing was running"),
        };
        assert!(ipc::probe(&cfg.socket_path()).await);
        assert!(cfg.node_key_path().exists());

        // Second caller attaches to the running one.
        match smart_attach(cfg.clone()).await.unwrap() {
            Attach::External { socket } => assert_eq!(socket, cfg.socket_path()),
            Attach::InProcess(_) => panic!("should attach"),
        }
        let st = ipc::request(&cfg.socket_path(), &ipc::IpcRequest::Status)
            .await
            .unwrap();
        assert_eq!(st.result["hub_online"], false);
        assert!(st.result["runner"]["git_proxy"].is_string());

        // In-app settings over the socket: worktree root applies live, persists to disk.
        let wt = home.path().join("trees");
        let upd = ipc::request(
            &cfg.socket_path(),
            &ipc::IpcRequest::UpdateSettings {
                patch: config::LocalSettingsPatch {
                    worktree_root: Some(wt.display().to_string()),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
        assert!(upd.ok, "{upd:?}");
        assert_eq!(upd.result["restart_required"], false);
        let got = ipc::request(&cfg.socket_path(), &ipc::IpcRequest::GetSettings)
            .await
            .unwrap();
        assert_eq!(got.result["worktree_root"], wt.display().to_string());
        assert_eq!(
            DaemonConfig::for_home(home.path())
                .with_saved_settings()
                .worktree_root,
            Some(wt)
        );

        handle.stop().await.unwrap();
        assert!(!ipc::probe(&cfg.socket_path()).await);
        assert!(!cfg.socket_path().exists());
    }

    #[tokio::test]
    async fn one_daemon_per_state_dir() {
        let home = tempfile::tempdir().unwrap();
        let held = lock_state(home.path()).unwrap();
        // Another session: same state, different socket.
        let mut cfg = DaemonConfig::for_home(home.path());
        cfg.runtime_dir = Some(home.path().join("run"));
        let err = run(cfg, CancellationToken::new()).await.unwrap_err();
        assert!(err.to_string().contains("already using"), "{err}");
        drop(held);
        // A process that another test is just starting has the lock file too, until its `exec`.
        let mut again = lock_state(home.path());
        for _ in 0..100 {
            if again.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            again = lock_state(home.path());
        }
        again.unwrap();
    }
}
