//! `turnoutd` binary. OWNER: W4.

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,turnout_daemon=debug".into()),
        )
        .init();
    let cfg = turnout_daemon::config::DaemonConfig::parse();
    turnout_daemon::run(cfg, tokio_util::sync::CancellationToken::new()).await
}
