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
//! | `ws`          | W2    | `/api/v1/ws` ServerEvent fan-out                                |
//! | `scheduler`   | W2    | DAG + branch leases + `DaemonHandler` impl                      |
//! | `crypto`      | W2    | harness profile encryption (ChaCha20-Poly1305)                  |
//! | `transport`   | W3    | iroh endpoint, handshake, `NodeRegistry`, blob/git streams      |
//! | `git`         | W3    | `RepoStore`: bare repos, fetch/push origin, stateless-rpc       |
//! | `github`      | W3    | octocrab ETag polling, PR/CI/review sync, PR actions            |
//! | `proxy`       | W3    | web preview reverse proxy, PTY/VNC WebSocket bridges            |

pub mod api;
pub mod auth;
pub mod config;
pub mod crypto;
pub mod db;
pub mod error;
pub mod git;
pub mod github;
pub mod proxy;
pub mod scheduler;
pub mod state;
pub mod transport;
pub mod ws;

use std::sync::Arc;

/// Boot the Hub: DB + migrations, vault, repos, iroh transport, GitHub sync, HTTP server.
pub async fn run(cfg: config::HubConfig) -> anyhow::Result<()> {
    let cfg = Arc::new(cfg);
    tokio::fs::create_dir_all(&cfg.data_dir).await?;

    let db = db::connect(&cfg.database_url).await?;
    db::migrate(&db).await?;

    let vault = turnout_cas::BlobStore::open(cfg.data_dir.join("vault")).await?;
    let repos = git::RepoStore::new(cfg.data_dir.join("repos"));
    let (events, _) = tokio::sync::broadcast::channel(1024);

    let endpoint = transport::bind_endpoint(&cfg).await?;
    let nodes = transport::NodeRegistry::new(endpoint.id().to_string());

    let state = state::AppState {
        config: cfg.clone(),
        db,
        events,
        nodes,
        repos,
        vault,
    };

    let handler: Arc<dyn state::DaemonHandler> = Arc::new(scheduler::Scheduler::new(state.clone()));
    tokio::spawn(transport::serve(state.clone(), endpoint, handler));
    tokio::spawn(github::spawn_sync(state.clone()));
    tokio::spawn(scheduler::spawn_background(state.clone()));

    let app = api::router(state.clone());
    let listener = tokio::net::TcpListener::bind(&cfg.http_addr).await?;
    tracing::info!(addr = %cfg.http_addr, "turnout-hub HTTP listening");
    axum::serve(listener, app).await?;
    Ok(())
}
