//! `turnoutd` binary: `join`, `status`, `leave` and `run` (see `turnout_daemon::cli`).

use std::process::ExitCode;
use turnout_daemon::cli::{Command, parse_from};
use turnout_daemon::config::DaemonConfig;
use turnout_daemon::join;
use turnout_daemon::service::{self, Service, System};

#[tokio::main]
async fn main() -> ExitCode {
    // Started as a chat network's helper (`runner/netns.rs`)?
    turnout_daemon::runner::netns::helper_if_asked();
    // `.env` first (unless disabled by `TURNOUT_NO_DOTENV=1` in services): its variables are the
    // environment layer of every option.
    let dotenv_path = if std::env::var("TURNOUT_NO_DOTENV").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    }) {
        None
    } else {
        dotenvy::dotenv().ok()
    };
    let base = turnout_daemon::config::env_base(dotenv_path.as_deref());
    let cli = match parse_from(std::env::args_os(), &base) {
        Ok(cli) => cli,
        Err(e) => e.exit(),
    };
    match go(cli.command, dotenv_path).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("turnoutd: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn go(command: Command, dotenv_path: Option<std::path::PathBuf>) -> anyhow::Result<ExitCode> {
    match command {
        Command::Run(cfg) => {
            run(*cfg, dotenv_path).await?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Join(args) => {
            let cfg = DaemonConfig::from_env(dotenv_path.as_deref());
            let ctl = System;
            let svc = if args.no_service {
                None
            } else {
                Some(Service::here(&ctl, service::Spec::here(&cfg))?)
            };
            let joined = join::join(cfg, args.options(), svc.as_ref()).await?;
            print!("{}", joined.render());
            Ok(ExitCode::SUCCESS)
        }
        Command::Status => {
            let cfg = DaemonConfig::from_env(dotenv_path.as_deref());
            let ctl = System;
            let svc = Service::here(&ctl, service::Spec::here(&cfg));
            let status =
                join::status(&cfg, svc.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))).await;
            print!("{}", status.render());
            Ok(if status.healthy() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Command::Leave(args) => {
            let cfg = DaemonConfig::from_env(dotenv_path.as_deref());
            let ctl = System;
            let svc = Service::here(&ctl, service::Spec::here(&cfg)).ok();
            let left = join::leave(&cfg, args.forget, svc.as_ref()).await?;
            print!("{}", left.render());
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The node in the foreground until SIGINT/SIGTERM.
async fn run(cfg: DaemonConfig, dotenv_path: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    turnout_daemon::child_env::init(dotenv_path.as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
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
