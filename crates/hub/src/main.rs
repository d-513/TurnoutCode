//! `turnout-hub` binary. Loads `.env`, parses config, runs the Hub.
//! OWNER: W2 (hub core).

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,turnout_hub=debug".into()),
        )
        .init();
    let cfg = turnout_hub::config::HubConfig::parse();
    turnout_hub::run(cfg).await
}
