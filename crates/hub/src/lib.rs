//! # turnout-hub — the self-hosted control plane (blueprint §1, §4–§9).
//!
//! Module ownership (Phase 2 workstreams, see AGENTS.md):
//!
//! | Module        | Owner | Responsibility                                                  |
//! |---------------|-------|-----------------------------------------------------------------|
//! | `config`      | W2    | `HubConfig` (clap + env, see `.env.example`)                    |
//! | `state`       | frozen| `AppState`, `DaemonHandler` trait (W2 <-> W3 seam)              |
//! | `error`       | W2    | `ApiErr` -> `ApiError` JSON responses                           |
//! | `db`          | W2    | sqlx pool, migrations, typed repositories                       |
//! | `auth`        | W2    | admin login, session tokens, bearer middleware                  |
//! | `api`         | W2    | axum router for `/api/v1` (see `turnout_protocol::api`)         |
//! | `artifacts`   | W2    | the shared folder of each project: changes, conflicts, followers|
//! | `branches`    | W2    | branch graph, background fetches, branches coming from nodes    |
//! | `code`        | W2    | code browser: files/commits/diffs incl. uncommitted work        |
//! | `edit`        | W2    | editing a branch by hand: what no node has checked out          |
//! | `ws`          | W2    | `/api/v1/ws` ServerEvent fan-out                                |
//! | `scheduler`   | W2    | DAG + branch leases + `DaemonHandler` impl                      |
//! | `crypto`      | W2    | harness profile encryption (ChaCha20-Poly1305)                  |
//! | `gc`          | W2    | deletes unused blobs, tidies the mirrors                        |
//! | `history`     | W2    | undo points, what origin had, push with lease                   |
//! | `settings`    | W2    | effective global settings (config + `hub_settings` overrides)   |
//! | `voice`       | W2    | cloud transcription through the Hub (Settings → Voice)          |
//! | `transport`   | W3    | iroh endpoint, handshake, `NodeRegistry`, blob/git streams      |
//! | `git`         | W3    | `RepoStore`: bare repos, fetch/push origin, stateless-rpc       |
//! | `forge`       | W3    | Git hosts (GitHub, GitLab, Gitea): PR/CI/review sync, PR actions |
//! | `proxy`       | W3    | web preview reverse proxy, PTY/VNC WebSocket bridges            |
//! | `sandboxes`   | W2    | sandbox backends: Incus & Docker/Podman driven here, routes, guest boot |

pub mod api;
pub mod apps;
pub mod artifacts;
pub mod auth;
pub mod bg;
pub mod branches;
pub mod browser;
pub mod code;
pub mod codegraph;
pub mod collab;
pub mod config;
pub mod credentials;
pub mod crypto;
pub mod dashboards;
pub mod db;
pub mod desktop;
pub mod edit;
pub mod error;
pub mod forge;
pub mod gc;
pub mod git;
pub mod history;
pub mod live;
pub mod mcp;
pub mod oauth;
pub mod observe;
pub mod oidc;
pub mod ports;
pub mod proxy;
pub mod sandboxes;
pub mod scheduler;
pub mod settings;
pub mod state;
pub mod terminals;
pub mod tls;
pub mod transport;
pub mod usage;
pub mod voice;
pub mod ws;

use std::{future::IntoFuture, sync::Arc};

/// Boot the Hub: DB + migrations, vault, repos, iroh transport, origin sync, HTTP server.
pub async fn run(cfg: config::HubConfig) -> anyhow::Result<()> {
    let key = crypto::SecretKey::from_hex(&cfg.secret_key)
        .map_err(|e| anyhow::anyhow!("TURNOUT_SECRET_KEY: {e}"))?;
    let allow_insecure =
        turnout_protocol::layered::env_switch("allow_insecure_key").unwrap_or(false);
    if key.is_placeholder() {
        if !allow_insecure {
            anyhow::bail!(
                "TURNOUT_SECRET_KEY is the all-zero placeholder; generate a real key with \
                 `openssl rand -hex 32` (or set TURNOUT_ALLOW_INSECURE_KEY=1 for throwaway dev)"
            );
        }
        tracing::warn!(
            "TURNOUT_SECRET_KEY is the all-zero placeholder (allowed by TURNOUT_ALLOW_INSECURE_KEY)"
        );
    }
    if !allow_insecure {
        let is_placeholder = |v: &str| {
            let s = v.trim().to_ascii_lowercase();
            s.starts_with("change-me") || s.starts_with("replace-with-")
        };
        if is_placeholder(&cfg.admin_password) {
            anyhow::bail!(
                "TURNOUT_ADMIN_PASSWORD is still a template placeholder; set a real password \
                 (or set TURNOUT_ALLOW_INSECURE_KEY=1 for throwaway dev)"
            );
        }
        if cfg.api_token.as_deref().is_some_and(is_placeholder) {
            anyhow::bail!(
                "TURNOUT_API_TOKEN is still a template placeholder; generate a real token \
                 with `openssl rand -hex 24` (or set TURNOUT_ALLOW_INSECURE_KEY=1 for throwaway dev)"
            );
        }
    }
    cfg.validate_auth()?;
    if cfg.admin_password.is_empty() && !cfg.oidc_enabled() {
        tracing::warn!(
            "TURNOUT_ADMIN_PASSWORD is empty and OIDC is not configured; interactive sign-in is unavailable"
        );
    }
    let cfg = Arc::new(cfg);
    tokio::fs::create_dir_all(&cfg.hub_data_dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ =
            tokio::fs::set_permissions(&cfg.hub_data_dir, std::fs::Permissions::from_mode(0o700))
                .await;
    }

    let db = db::connect(&cfg.database_url()).await?;
    db::migrate(&db).await?;
    let bootstrap_admin = auth::ensure_bootstrap_admin(&db, &cfg).await?;

    let vault = turnout_cas::BlobStore::open(cfg.hub_data_dir.join("vault")).await?;
    let repos = git::RepoStore::new(cfg.hub_data_dir.join("repos"));
    if let Some(admin_id) = bootstrap_admin
        && let Err(e) = repos.migrate_legacy_ssh_key(admin_id).await
    {
        tracing::warn!(error = %e, "migrating legacy git SSH key failed");
    }
    let (events, _) = tokio::sync::broadcast::channel(8192);

    let endpoint = transport::bind_endpoint(&cfg).await?;
    let nodes = transport::NodeRegistry::new(endpoint.id().to_string());

    let state = state::AppState::new(
        cfg.clone(),
        db,
        events,
        nodes,
        repos,
        vault,
        dashboards::Dashboards::new(cfg.hub_data_dir.join("dashboards")),
    );
    forge::hosts::apply_all_credentials(&state).await;

    if let Err(e) = credentials::adopt_agent_logins(&state).await {
        tracing::warn!(error = %e, "agents' logins were not moved into the credentials");
    }
    let sched = Arc::new(scheduler::Scheduler::new(state.clone()));
    let handler: Arc<dyn state::DaemonHandler> = sched.clone();
    tokio::spawn(transport::serve(state.clone(), endpoint.clone(), handler));
    tokio::spawn(forge::spawn_sync(state.clone()));
    tokio::spawn(scheduler::run_background(sched.clone()));
    tokio::spawn(sched.clone().run_dashboards());
    tokio::spawn(gc::run_background(state.clone()));

    let app = api::router_with(state.clone(), sched);
    let listener = tokio::net::TcpListener::bind(&cfg.hub_http_addr).await?;
    tracing::info!(addr = %cfg.hub_http_addr, "turnout-hub HTTP listening");

    // Graceful shutdown on SIGINT/SIGTERM: stop accepting HTTP, give in-flight requests
    // (and long-lived WebSockets) a short grace period, then close iroh + the DB pool.
    let stop = Arc::new(tokio::sync::Notify::new());
    let mut server = {
        let stop = stop.clone();
        tokio::spawn(
            axum::serve(listener, app)
                .with_graceful_shutdown(async move { stop.notified().await })
                .into_future(),
        )
    };
    tokio::select! {
        r = &mut server => {
            r??;
            return Ok(());
        }
        sig = shutdown_signal() => tracing::info!(signal = sig, "shutting down"),
    }
    stop.notify_one();
    if tokio::time::timeout(SHUTDOWN_GRACE, &mut server)
        .await
        .is_err()
    {
        tracing::warn!("HTTP connections still open after grace period; closing them");
        server.abort();
    }
    endpoint.close().await;
    state.db.close().await;
    tracing::info!("turnout-hub stopped");
    Ok(())
}

/// How long open HTTP/WebSocket connections may drain after a shutdown signal.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Resolves on Ctrl-C (SIGINT) or, on Unix, SIGTERM. Installing the handlers also overrides
/// an inherited "ignore SIGINT" disposition (e.g. when started as a background job).
async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = tokio::signal::ctrl_c() => "SIGINT",
                _ = term.recv() => "SIGTERM",
            },
            Err(e) => {
                tracing::warn!(error = %e, "cannot install SIGTERM handler");
                let _ = tokio::signal::ctrl_c().await;
                "SIGINT"
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "Ctrl-C"
    }
}
