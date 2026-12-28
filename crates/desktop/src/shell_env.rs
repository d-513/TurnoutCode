//! Hydrate `PATH` from the user's login shell when launched as a macOS GUI app.
//!
//! Apps launched from Finder, Spotlight, the Dock, or a LaunchAgent inherit macOS's minimal
//! `/usr/bin:/bin:/usr/sbin:/sbin` `PATH`, which hides Homebrew, Nix, Cargo, agent CLIs, and
//! language servers. Must run once at process startup before spawning threads.

#[cfg(any(target_os = "macos", test))]
use std::collections::HashSet;
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", test))]
const START_MARK: &str = "__TURNOUT_PATH__=";
#[cfg(any(target_os = "macos", test))]
const END_MARK: &str = "__TURNOUT_END__";
#[cfg(target_os = "macos")]
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(any(target_os = "macos", test))]
const SYSTEM_MINIMAL_DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// Call once at the start of `main`, while the process is still single-threaded.
#[cfg(target_os = "macos")]
pub fn hydrate_macos_path() {
    if turnout_protocol::layered::env_switch("no_shell_path").unwrap_or(false) {
        return;
    }
    let current = std::env::var_os("PATH")
        .map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_default();
    let in_terminal = std::env::var_os("TERM").is_some() || std::env::var_os("SHLVL").is_some();
    if !needs_login_path(in_terminal, &current) {
        return;
    }

    let probed = probe_login_shell_path();
    let home = std::env::home_dir();
    let user = std::env::var("USER").ok();
    let fallbacks: Vec<PathBuf> = fallback_dirs(home.as_deref(), user.as_deref())
        .into_iter()
        .filter(|p| p.is_dir())
        .collect();
    let merged = merge_paths(&probed, &fallbacks, &current);
    if let Ok(joined) = std::env::join_paths(&merged) {
        // SAFETY: called at the top of `main` before any threads or Tokio runtimes are started.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

#[cfg(not(target_os = "macos"))]
pub fn hydrate_macos_path() {}

/// Only probe when launched outside a shell (`!in_terminal`) or when `PATH` has nothing beyond
/// Apple's bare system directories. Keeps `nix develop` / `just app` / terminal launches intact.
#[cfg(any(target_os = "macos", test))]
fn needs_login_path(in_terminal: bool, current: &[PathBuf]) -> bool {
    if !in_terminal {
        return true;
    }
    current.is_empty()
        || current
            .iter()
            .all(|p| SYSTEM_MINIMAL_DIRS.iter().any(|s| p == Path::new(s)))
}

#[cfg(any(target_os = "macos", test))]
fn parse_probed_path(stdout: &str) -> Vec<PathBuf> {
    let Some(rest) = stdout.split(START_MARK).nth(1) else {
        return Vec::new();
    };
    let Some(raw) = rest.split(END_MARK).next() else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    std::env::split_paths(raw)
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

#[cfg(target_os = "macos")]
fn fallback_dirs(home: Option<&Path>, user: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(h) = home {
        out.push(h.join(".nix-profile/bin"));
    }
    if let Some(u) = user.filter(|u| !u.is_empty()) {
        out.push(PathBuf::from(format!("/etc/profiles/per-user/{u}/bin")));
    }
    out.push(PathBuf::from("/run/current-system/sw/bin"));
    out.push(PathBuf::from("/nix/var/nix/profiles/default/bin"));
    out.push(PathBuf::from("/opt/homebrew/bin"));
    out.push(PathBuf::from("/opt/homebrew/sbin"));
    out.push(PathBuf::from("/usr/local/bin"));
    if let Some(h) = home {
        out.push(h.join(".local/bin"));
        out.push(h.join(".cargo/bin"));
    }
    out
}

/// Merge login-shell entries, existing standard macOS tool dirs, and the inherited `PATH`,
/// preserving order and removing duplicates.
#[cfg(any(target_os = "macos", test))]
fn merge_paths(probed: &[PathBuf], fallbacks: &[PathBuf], current: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in probed.iter().chain(fallbacks).chain(current) {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            out.push(dir.clone());
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn probe_login_shell_path() -> Vec<PathBuf> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).is_file())
        .unwrap_or_else(|| "/bin/zsh".to_owned());
    let script = format!("printf '{START_MARK}%s{END_MARK}' \"$PATH\"");
    let Ok(mut child) = Command::new(&shell)
        .args(["-lc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("TURNOUT_SHELL_PROBE", "1")
        .spawn()
    else {
        return Vec::new();
    };

    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Vec::new();
                }
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stdout);
                }
                return parse_probed_path(&stdout);
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_login_path_respects_terminal_env() {
        let minimal = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
        let rich = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/bin"),
        ];

        assert!(needs_login_path(false, &rich));
        assert!(needs_login_path(false, &minimal));
        assert!(needs_login_path(true, &minimal));
        assert!(needs_login_path(true, &[]));
        assert!(!needs_login_path(true, &rich));
    }

    #[test]
    fn parses_probed_path_ignoring_shell_motd() {
        let noisy =
            "Welcome to zsh!\n__TURNOUT_PATH__=/opt/homebrew/bin:/usr/bin__TURNOUT_END__\nbye\n";
        assert_eq!(
            parse_probed_path(noisy),
            vec![
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/bin")
            ]
        );
        assert!(parse_probed_path("no markers here").is_empty());
    }

    #[test]
    fn merges_paths_with_dedup_and_precedence() {
        let probed = vec![
            PathBuf::from("/Users/a/.nix-profile/bin"),
            PathBuf::from("/usr/bin"),
        ];
        let fallbacks = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/Users/a/.nix-profile/bin"),
        ];
        let current = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
        assert_eq!(
            merge_paths(&probed, &fallbacks, &current),
            vec![
                PathBuf::from("/Users/a/.nix-profile/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/bin"),
            ]
        );
    }
}
