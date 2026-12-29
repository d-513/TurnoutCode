//! # turnout-daemon (`turnoutd`) — unified node daemon (blueprint §3).
//!
//! One binary, two composable roles over one outbound iroh connection:
//! * **runner** (`runner::*`): workspaces, Git/CAS sync, ACP harnesses, PTYs, tunnels.
//! * **executor** (`executor::*`): sandboxes this computer runs itself (Podman/Docker, Tart), and
//!   forwarding to Incus / Docker / Podman APIs the Hub drives through this computer (`forward`).
//!
//! Also a library: the Tauri desktop app decides with [`attach`] whether to use a running
//! `turnoutd` or run one in-process (Desktop Smart Attach).
//!
//! | Module         | Owner | Responsibility                                               |
//! |----------------|-------|--------------------------------------------------------------|
//! | `config`       | W4    | `DaemonConfig` (clap + env + `node.toml`), XDG paths,       |
//! |                |       | `SettingsStore` (`node.toml` live updates & UI lock)         |
//! | `enroll`       | W4    | Hub discovery (`/health`) + auto-enroll join-token minting   |
//! | `identity`     | W4    | `node.key` iroh identity (shared with Desktop)               |
//! | `local_cache`  | W4    | `local_cache.db` (sqlx, `migrations/daemon`)                 |
//! | `hub_client`   | W4    | iroh dial, Hello/Welcome, control loop, reconnect, outbox    |
//! | `ipc`          | W4    | `daemon.sock` local control socket (Smart Attach)            |
//! | `cli`          |       | the command line: `join`, `status`, `leave`, `run`           |
//! | `join`         |       | `turnoutd join` / `status` / `leave`                         |
//! | `service`      |       | systemd user unit / LaunchAgent that runs `turnoutd run`     |
//! | `capabilities` | W4    | detect harness CLIs, git, GUI stack                          |
//! | `agent_config` | W4    | find/read known agent dotfiles for import into Hub profiles  |
//! | `node`         | W4    | routes HubRequests/streams to runner + executor; IPC status  |
//! | `runner::*`    | W4    | workspace, acp, pty, git_proxy, cas_sync, tunnels, profile   |
//! | `executor::*`  | W1    | `Executor` trait + oci, tart, `forward` (route to APIs)      |

pub mod agent_config;
pub mod attach;
pub mod capabilities;
pub mod child_env;
pub mod cli;
pub mod config;
pub mod enroll;
pub mod executor;
pub mod hub_client;
pub mod identity;
pub mod ipc;
pub mod join;
pub mod link;
pub mod local_cache;
pub mod local_view;
pub mod logins;
pub mod mask;
pub mod node;
pub mod runner;
pub mod service;
pub mod tls;
pub mod usage;

use config::DaemonConfig;
use tokio_util::sync::CancellationToken;

/// What this was built from: the version and commit (`build.rs`). The desktop app warns when the
/// `turnoutd` it uses says something else (`attach::decide`).
pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("TURNOUT_COMMIT"));

/// `<state_dir>/daemon.lock`: held while a daemon runs, with an [`attach::LockInfo`] inside.
pub const LOCK_FILE: &str = "daemon.lock";

/// Run the daemon until `shutdown` is cancelled (or an IPC `shutdown` request).
///
/// Boot order: state dir + lock -> IPC socket (fails fast if another daemon owns it) -> local cache
/// -> `node.key` -> executor detection -> capabilities -> runner (git proxy, CAS, ACP,
/// PTY) -> hub client reconnect loop.
pub async fn run(cfg: DaemonConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
    use std::sync::Arc;
    // Apply `node.toml` below any ENV/CLI overrides (strict ENV > TOML > defaults).
    let cfg = cfg.with_node_toml();
    let _lock = lock_state(
        &cfg.state_dir(),
        &attach::LockInfo {
            pid: std::process::id(),
            socket: cfg.socket_path(),
            build: BUILD.into(),
        },
    )
    .await?;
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
        config = %cfg.config_path().display(),
        socket = %cfg.socket_path().display(),
        %endpoint_id,
        runner = cfg.run_chats,
        executors = executors.len(),
        harnesses = ?capabilities.runner.as_ref().map(|r| &r.harnesses),
        cpus = host.cpus,
        "turnoutd starting"
    );

    let link = hub_client::HubLink::new(cache.clone());
    let runner = if !cfg.run_chats {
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
                r.browsers.set_configured(c.browser_path.clone());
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
        settings,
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
/// two sessions may disagree on `XDG_RUNTIME_DIR` and still share one node identity. The file
/// says who holds it and where it answers, so the desktop app finds this daemon either way.
pub(crate) async fn lock_state(
    dir: &std::path::Path,
    me: &attach::LockInfo,
) -> anyhow::Result<std::fs::File> {
    use std::io::Write;
    config::create_private_dir(dir)
        .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", dir.display()))?;
    // Not truncated before it is ours: what the holder wrote stays readable.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    // Someone may be looking at it for a moment (`attach::lock_state`), or be a process just
    // starting that inherited it until its `exec`.
    let mut tries = 0;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if tries < 20 => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                let who = match attach::lock_state(dir) {
                    attach::Lock::Held(Some(h)) => {
                        format!(" (pid {}, {})", h.pid, h.socket.display())
                    }
                    _ => String::new(),
                };
                anyhow::bail!("another turnoutd{who} is already using {}", dir.display())
            }
            Err(std::fs::TryLockError::Error(e)) => {
                tracing::warn!(error = %e, dir = %dir.display(), "cannot lock the state directory");
                break;
            }
        }
    }
    file.set_len(0)?;
    file.write_all(format!("{}\n", serde_json::to_string(me)?).as_bytes())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_process_daemon_serves_status_and_settings() {
        let home = tempfile::tempdir().unwrap();
        let mut cfg = DaemonConfig::for_home(home.path());
        cfg.hub_endpoint_id = None;
        cfg.hub_endpoint_file = None;
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.host_sandboxes = false;
        cfg.code_root = home.path().join("code");

        let handle = attach::start_in_process(cfg.clone()).await.unwrap();
        assert!(ipc::probe(&cfg.socket_path()).await);
        assert!(cfg.node_key_path().exists());
        let st = ipc::request(&cfg.socket_path(), &ipc::IpcRequest::Status)
            .await
            .unwrap();
        assert_eq!(st.result["hub_online"], false);
        assert!(st.result["runner"]["git_proxy"].is_string());

        // In-app settings over the socket: worktree root applies live, persists to node.toml.
        let wt = home.path().join("trees");
        let upd = ipc::request(
            &cfg.socket_path(),
            &ipc::IpcRequest::UpdateSettings {
                patch: turnout_protocol::api::UpdateNodeConfigRequest {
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
                .with_node_toml()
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
        let me = attach::LockInfo {
            pid: 1,
            socket: home.path().join("daemon.sock"),
            build: BUILD.into(),
        };
        let held = lock_state(home.path(), &me).await.unwrap();
        assert_eq!(
            attach::lock_state(home.path()),
            attach::Lock::Held(Some(me.clone()))
        );
        // Another session: same state, different socket.
        let mut cfg = DaemonConfig::for_home(home.path());
        cfg.runtime_dir = Some(home.path().join("run"));
        let err = run(cfg, CancellationToken::new()).await.unwrap_err();
        assert!(err.to_string().contains("already using"), "{err}");
        // It says who has it, and didn't overwrite that.
        assert!(err.to_string().contains("pid 1"), "{err}");
        drop(held);
        // A process that another test is just starting has the lock file too, until its `exec`.
        let mut again = lock_state(home.path(), &me).await;
        for _ in 0..100 {
            if again.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            again = lock_state(home.path(), &me).await;
        }
        again.unwrap();
    }
}
