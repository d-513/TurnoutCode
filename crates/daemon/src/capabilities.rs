//! Detect `NodeCapabilities` advertised on handshake (harness CLIs on PATH: `claude`,
//! `codex`, `agy`, `ollama`, ...; git version; Xvfb/Weston + WayVNC) plus local host
//! facts (CPU / RAM / extra agent CLIs) exposed over the IPC socket. OWNER: W4.

use crate::config::DaemonConfig;
use serde::Serialize;
use std::path::{Path, PathBuf};
use turnout_protocol::{
    model::{HarnessKind, NodeCapabilities, RunnerCapabilities},
    sandboxes::BuiltInCapability,
};

/// Executables that indicate a harness is usable (ACP adapter or native CLI).
pub fn harness_binaries(kind: HarnessKind) -> &'static [&'static str] {
    match kind {
        HarnessKind::ClaudeCode => &["claude-code-acp", "claude-agent-acp", "claude"],
        HarnessKind::Codex => &["codex-acp", "codex"],
        HarnessKind::Antigravity => &["agy"],
        HarnessKind::Opencode => &["opencode"],
        HarnessKind::Kimi => &["kimi"],
        HarnessKind::Copilot => &["copilot"],
        HarnessKind::Grok => &["grok"],
        HarnessKind::Qwen => &["qwen"],
    }
}

/// Other agent CLIs we report (informational; not a `HarnessKind` yet).
pub const EXTRA_AGENT_CLIS: &[&str] = &["goose", "aider", "amp"];

/// Host facts not part of the wire `NodeCapabilities` (protocol is frozen); surfaced via IPC
/// `status` and logs.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct HostInfo {
    pub os: String,
    pub arch: String,
    pub cpus: usize,
    pub memory_bytes: Option<u64>,
    pub agent_clis: Vec<String>,
}

/// Search `$PATH` for an executable.
pub fn which(bin: &str) -> Option<PathBuf> {
    which_in(bin, std::env::var_os("PATH")?.as_os_str())
}

pub fn which_in(bin: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        return is_executable(&p).then_some(p);
    }
    std::env::split_paths(path)
        .map(|d| d.join(bin))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// Harnesses with at least one binary on `$PATH`.
pub fn detect_harnesses() -> Vec<HarnessKind> {
    HarnessKind::ALL
        .iter()
        .copied()
        .filter(|k| {
            crate::runner::acp::configured_command(*k).is_some()
                || harness_binaries(*k).iter().any(|b| which(b).is_some())
        })
        .collect()
}

pub async fn git_version() -> Option<String> {
    let out = tokio::process::Command::new("git")
        .arg("--version")
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    Some(
        s.trim()
            .strip_prefix("git version ")
            .unwrap_or(s.trim())
            .to_owned(),
    )
}

/// A screen agents can open apps on (`runner/desktop/`): Sway on Linux or Tart VM on macOS,
/// and not turned off.
pub fn detect_gui() -> bool {
    !crate::runner::desktop::turned_off() && crate::runner::desktop::programs().is_ok()
}

pub fn memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = s.lines().find(|l| l.starts_with("MemTotal:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    None
}

pub fn host_info() -> HostInfo {
    HostInfo {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        cpus: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        memory_bytes: memory_bytes(),
        agent_clis: HarnessKind::ALL
            .iter()
            .flat_map(|k| harness_binaries(*k).iter())
            .chain(EXTRA_AGENT_CLIS.iter())
            .filter(|b| which(b).is_some())
            .map(|b| b.to_string())
            .collect(),
    }
}

pub async fn runner_capabilities() -> RunnerCapabilities {
    RunnerCapabilities {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        harnesses: detect_harnesses(),
        git_version: git_version().await,
        gui: detect_gui(),
        host_gui: crate::runner::desktop::host_available(),
        host_gui_backend: crate::runner::desktop::host_backend(),
    }
}

/// Full handshake capabilities. `built_in` comes from `executor::detect()`.
pub async fn detect(cfg: &DaemonConfig, built_in: Vec<BuiltInCapability>) -> NodeCapabilities {
    NodeCapabilities {
        runner: if !cfg.run_chats {
            None
        } else {
            Some(runner_capabilities().await)
        },
        built_in,
        build: Some(crate::BUILD.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_finds_executables_only() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("claude");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        let plain = dir.path().join("codex");
        std::fs::write(&plain, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(which_in("claude", &path), Some(exe));
        #[cfg(unix)]
        assert_eq!(which_in("codex", &path), None);
        assert_eq!(which_in("nope", &path), None);
    }

    #[tokio::test]
    async fn detects_host() {
        let caps = runner_capabilities().await;
        assert_eq!(caps.os, std::env::consts::OS);
        assert!(
            caps.git_version.is_some(),
            "git must be installed for tests"
        );
        let info = host_info();
        assert!(info.cpus >= 1);
    }

    #[tokio::test]
    async fn no_runner_omits_runner_caps() {
        let mut cfg = DaemonConfig::for_home("/tmp/x");
        cfg.run_chats = false;
        let caps = detect(&cfg, Vec::new()).await;
        assert!(caps.runner.is_none());
        assert!(caps.built_in.is_empty());
    }
}
