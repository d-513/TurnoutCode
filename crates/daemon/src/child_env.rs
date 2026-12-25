//! Keeps Turnout's own configuration out of the processes it starts.
//!
//! The daemon loads `.env`, which in a dev checkout also holds the Hub's secrets. Agents,
//! terminals and `setup_cmd` inherit our environment, so every `TURNOUT_*` name is removed for
//! them (all of Turnout's own options are named so, `docs/CONFIG.md`), and the generic names our
//! `.env` sets.
//! Variables meant for agents come from Settings → Agents and are added afterwards.

use std::path::Path;
use std::sync::OnceLock;

/// Generic names that are only ours when our `.env` defines them; otherwise they are the
/// user's own and agents may need them.
const GENERIC: &[&str] = &["RUST_LOG"];

static FROM_DOTENV: OnceLock<Vec<String>> = OnceLock::new();

/// Call once at startup with the `.env` that was loaded.
pub fn init(dotenv: Option<&Path>) {
    let names = dotenv
        .and_then(|p| dotenvy::from_path_iter(p).ok())
        .map(|it| generic(it.flatten().map(|(k, _)| k)))
        .unwrap_or_default();
    let _ = FROM_DOTENV.set(names);
}

fn generic(names: impl Iterator<Item = String>) -> Vec<String> {
    names.filter(|k| GENERIC.contains(&k.as_str())).collect()
}

/// Names to remove from a child process before adding its own variables.
pub fn private_names() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("TURNOUT_"))
        .chain(FROM_DOTENV.get().into_iter().flatten().cloned())
        .collect()
}

/// The user's display and desktop session. Never in a chat's processes: an app an agent starts
/// must not open on the user's screen. A chat with a screen gets its own (`runner/desktop/`).
/// `DBUS_SESSION_BUS_ADDRESS` is intentionally kept so agents (`agy`, `copilot`) and host CLIs
/// (`gh`, `docker`) can reach the user's system keyring (`org.freedesktop.secrets`).
const DISPLAY: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "WAYLAND_SOCKET",
    "XAUTHORITY",
    "AT_SPI_BUS_ADDRESS",
    "SWAYSOCK",
    "I3SOCK",
];

pub fn display_names() -> &'static [&'static str] {
    DISPLAY
}

/// Names to remove from a chat's processes (agents, terminals, commands, language servers):
/// Turnout's own and the user's display.
pub fn chat_private_names() -> Vec<String> {
    let mut names = private_names();
    names.extend(DISPLAY.iter().map(|s| (*s).to_owned()));
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_generic_names_are_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join(".env");
        std::fs::write(&p, "RUST_LOG=x\nANTHROPIC_API_KEY=y\nTURNOUT_HOME=z\n").unwrap();
        let names = dotenvy::from_path_iter(&p)
            .unwrap()
            .flatten()
            .map(|(k, _)| k);
        assert_eq!(generic(names), ["RUST_LOG"]);
    }
}
