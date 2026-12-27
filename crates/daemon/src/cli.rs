//! `turnoutd`'s command line: one verb to add this computer to a Hub, one to run it.
//!
//! ```text
//! turnoutd join <hub-url> --join-token <token>   add this computer, run turnoutd in the background
//! turnoutd status                                what is registered, what runs, which Hub
//! turnoutd leave [--forget]                      stop the background service and remove it
//! turnoutd run                                   run in the foreground (what the service runs)
//! ```
//!
//! Without a verb, `turnoutd [flags]` is `turnoutd run [flags]`. `run`'s options also come from
//! `node.toml` and the environment (`config.rs`).

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use std::ffi::OsString;
use std::path::Path;

use crate::config::DaemonConfig;
use crate::join::JoinOptions;

const ABOUT: &str = "Turnout Code node daemon: runs agents, terminals and sandboxes for the Hub on \
                     this computer";

const EXAMPLES: &str = "\
Add this computer to a Hub (in Nodes -> Add computer, the Hub shows this command with a token):
  turnoutd join https://turnout.example.com --join-token <token>
Look at it, or take it off:
  turnoutd status
  turnoutd leave

`join` saves the Hub's address in node.toml, keeps this computer's identity in node.key and
registers turnoutd as a background service of your user (a systemd user unit, a LaunchAgent on
macOS). The Turnout desktop app attaches to that service. With no verb, `turnoutd` is `turnoutd run`.";

#[derive(Parser, Debug)]
#[command(name = "turnoutd", version, about = ABOUT, after_help = EXAMPLES)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Add this computer to a Hub and run turnoutd in the background.
    Join(JoinArgs),
    /// Show what is registered, what runs and whether it is connected to the Hub.
    Status,
    /// Stop the background service and remove it.
    Leave(LeaveArgs),
    /// Run the node in the foreground. This is what the service runs; plain `turnoutd` does the same.
    Run(Box<DaemonConfig>),
}

#[derive(clap::Args, Debug, Clone)]
pub struct JoinArgs {
    /// The Hub's address, the one you open in a browser (https://turnout.example.com).
    #[arg(value_name = "HUB_URL", env = "TURNOUT_HUB_URL")]
    pub hub_url: String,

    /// One-time join token (Nodes -> Add computer in the Hub, or `turnout join-token create`).
    /// Used once, never saved. Not needed to join again from a computer the Hub knows.
    #[arg(long, env = "TURNOUT_JOIN_TOKEN", hide_env_values = true)]
    pub join_token: Option<String>,

    /// The Hub's API token, to make the join token itself. Never saved.
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,

    /// The name the Hub shows (default: the host name).
    #[arg(long, env = "TURNOUT_NODE_NAME")]
    pub node_name: Option<String>,

    /// `off`: don't run chats on this computer (it may still host sandboxes or be a route).
    #[arg(long, value_name = "on|off", value_parser = turnout_protocol::layered::parse_switch)]
    pub run_chats: Option<bool>,

    /// `off`: don't host built-in sandboxes (Firecracker, Podman/Docker) on this computer.
    #[arg(long, value_name = "on|off", value_parser = turnout_protocol::layered::parse_switch)]
    pub host_sandboxes: Option<bool>,

    /// Join and save the settings, but register no background service: start it with `turnoutd run`.
    #[arg(long)]
    pub no_service: bool,
}

impl JoinArgs {
    pub fn options(&self) -> JoinOptions {
        JoinOptions {
            hub_url: self.hub_url.clone(),
            join_token: self.join_token.clone(),
            api_token: self.api_token.clone(),
            node_name: self.node_name.clone(),
            run_chats: self.run_chats,
            host_sandboxes: self.host_sandboxes,
        }
    }
}

#[derive(clap::Args, Debug, Clone)]
pub struct LeaveArgs {
    /// Also forget the Hub, the name and roles `join` saved, and this computer's identity (it joins as
    /// a new node next time; remove the old one under Nodes).
    #[arg(long)]
    pub forget: bool,
}

/// Parse `args` (the program name first). No verb means `run`, whose options also come from
/// `node.toml`; relative paths resolve against `base` (the `.env`'s folder).
pub fn parse_from<I, T>(args: I, base: &Path) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let verbs: Vec<String> = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .chain([
            "help".into(),
            "-h".into(),
            "--help".into(),
            "-V".into(),
            "--version".into(),
        ])
        .collect();
    let has_verb = args
        .get(1)
        .and_then(|a| a.to_str())
        .is_some_and(|a| verbs.iter().any(|v| v == a));
    if !has_verb {
        args.insert(1, "run".into());
    }
    let mut cli = Cli::command();
    if args.get(1).and_then(|a| a.to_str()) == Some("run") {
        // `run`'s own arguments (program name first) say where node.toml is.
        let run_args: Vec<OsString> = args[..1].iter().chain(&args[2..]).cloned().collect();
        let file = DaemonConfig::read_file(&run_args, base)?;
        cli = cli.mut_subcommand("run", |run| DaemonConfig::with_file(run, &file));
    }
    let matches = cli.clone().try_get_matches_from(args)?;
    let mut parsed = Cli::from_arg_matches(&matches)?;
    if let Command::Run(cfg) = &mut parsed.command
        && let Some(run_cmd) = cli.find_subcommand("run")
        && let Some((_, run_matches)) = matches.subcommand()
    {
        **cfg = (**cfg).clone().finalize_loaded(base, run_cmd, run_matches);
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        parse_from(args.iter().copied(), Path::new("/nonexistent"))
            .unwrap()
            .command
    }

    #[test]
    fn no_verb_runs() {
        assert!(matches!(parse(&["turnoutd"]), Command::Run(_)));
        let Command::Run(cfg) = parse(&["turnoutd", "--host-sandboxes", "off", "--node-name", "x"])
        else {
            panic!()
        };
        assert!(!cfg.host_sandboxes);
        assert_eq!(cfg.node_name.as_deref(), Some("x"));
        let Command::Run(cfg) = parse(&["turnoutd", "run", "--run-chats=off"]) else {
            panic!()
        };
        assert!(!cfg.run_chats);
    }

    #[test]
    fn join_takes_the_hub_and_a_token() {
        let Command::Join(a) = parse(&[
            "turnoutd",
            "join",
            "https://hub.example.com",
            "--join-token",
            "t0k",
            "--node-name",
            "my box",
            "--run-chats",
            "off",
        ]) else {
            panic!()
        };
        assert_eq!(a.hub_url, "https://hub.example.com");
        assert_eq!(a.join_token.as_deref(), Some("t0k"));
        assert_eq!(a.node_name.as_deref(), Some("my box"));
        assert!(a.run_chats == Some(false) && a.host_sandboxes.is_none() && !a.no_service);
        let o = a.options();
        assert_eq!(o.hub_url, "https://hub.example.com");
        assert_eq!(o.run_chats, Some(false));
    }

    #[test]
    fn join_needs_an_address() {
        // `make test` exports the checkout's .env, which may name a Hub; nextest runs each test in its own process.
        // SAFETY: no other thread of this test process reads the environment.
        unsafe { std::env::remove_var("TURNOUT_HUB_URL") };
        let e = parse_from(["turnoutd", "join", "--join-token", "x"], Path::new("/")).unwrap_err();
        assert!(e.to_string().contains("HUB_URL"), "{e}");
    }

    #[test]
    fn status_and_leave() {
        assert!(matches!(parse(&["turnoutd", "status"]), Command::Status));
        let Command::Leave(l) = parse(&["turnoutd", "leave", "--forget"]) else {
            panic!()
        };
        assert!(l.forget);
        let Command::Leave(l) = parse(&["turnoutd", "leave"]) else {
            panic!()
        };
        assert!(!l.forget);
    }

    #[test]
    fn help_names_every_verb() {
        let help = Cli::command().render_help().to_string();
        for verb in ["join", "status", "leave", "run"] {
            assert!(help.contains(verb), "{help}");
        }
        let e = parse_from(["turnoutd", "--help"], Path::new("/")).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::DisplayHelp);
        let e = parse_from(["turnoutd", "--version"], Path::new("/")).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::DisplayVersion);
        assert_eq!(
            turnout_protocol::layered::misnamed(&Cli::command()),
            Vec::<String>::new()
        );
        let e = parse_from(["turnoutd", "--version"], Path::new("/")).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::DisplayVersion);
    }
}
