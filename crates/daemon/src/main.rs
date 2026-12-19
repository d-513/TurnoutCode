//! `turnoutd` binary. OWNER: W4.

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Started as a chat network's helper (`runner/netns.rs`)?
    turnout_daemon::runner::netns::helper_if_asked();
    let dotenv_path = dotenvy::dotenv().ok();
    turnout_daemon::child_env::init(dotenv_path.as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,turnout_daemon=debug".into()),
        )
        .init();
    let cfg = turnout_daemon::config::DaemonConfig::parse()
        .resolve_paths_from_env_file(dotenv_path.as_deref());
    let shutdown = tokio_util::sync::CancellationToken::new();
    {
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            wait_for_signal().await;
            shutdown.cancel();
        });
    }
    turnout_daemon::run(cfg, shutdown).await
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
