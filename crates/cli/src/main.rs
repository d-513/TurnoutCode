//! `turnout` CLI — thin client of the Hub API (`turnout_protocol::api`). OWNER: W1.
//! Reads `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` (from `.env` in dev).
//! Planned commands: `status`, `projects`, `nodes`, `block new|list|show|prompt|approve`,
//! `join-token`, `ssh <block>` (PTY WebSocket), `forward <branch> <port>`.

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "turnout", version, about = "Turnout Code CLI")]
struct Cli {
    #[arg(long, env = "TURNOUT_HUB_URL", default_value = "http://127.0.0.1:7878")]
    hub_url: String,
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check Hub health.
    Status,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Status => {
            let url = format!(
                "{}{}{}",
                cli.hub_url,
                turnout_protocol::api::API_PREFIX,
                turnout_protocol::api::routes::HEALTH
            );
            let h: turnout_protocol::api::HealthResponse =
                reqwest::get(url).await?.error_for_status()?.json().await?;
            println!("{}", serde_json::to_string_pretty(&h)?);
        }
    }
    let _ = cli.token;
    Ok(())
}
