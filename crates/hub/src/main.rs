//! `turnout-hub` binary. Loads `.env`, parses config, runs the Hub.
//! OWNER: W2 (hub core).

fn main() -> anyhow::Result<()> {
    // Started to run a dashboard's backend: that and nothing else, so before `.env`, logs and threads.
    turnout_hub::dashboards::engine::helper_if_asked();
    hub()
}

#[tokio::main]
async fn hub() -> anyhow::Result<()> {
    if !dotenv_disabled() {
        let _ = dotenvy::dotenv();
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cfg = turnout_hub::config::HubConfig::load();
    turnout_hub::run(cfg).await
}

fn dotenv_disabled() -> bool {
    std::env::var("TURNOUT_NO_DOTENV").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}
