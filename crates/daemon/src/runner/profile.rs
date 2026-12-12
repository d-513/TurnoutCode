//! Harness profile injection (blueprint §7). OWNER: W4.
//!
//! * `inherit` (persistent hosts): never write to `$HOME` dotfiles. Only the profile's env
//!   vars are injected; MCP servers travel over ACP session config.
//! * `materialize` (ephemeral VMs): write profile files into a private RAM-backed dir
//!   (`/dev/shm` or `$XDG_RUNTIME_DIR` when available, else `<TURNOUT_HOME>/profiles`),
//!   mode `0700`/`0600`, and point `CLAUDE_CONFIG_DIR` / `XDG_CONFIG_HOME` / `CODEX_HOME` /
//!   `GEMINI_CLI_HOME` at it. The dir is deleted when the [`MaterializedProfile`] drops.

use std::path::{Component, Path, PathBuf};
use turnout_protocol::model::{HarnessProfileSecret, IsolationTier};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileMode {
    Inherit,
    Materialize,
}

impl ProfileMode {
    pub fn for_tier(tier: IsolationTier) -> Self {
        match tier {
            IsolationTier::Host => ProfileMode::Inherit,
            IsolationTier::Sandboxed => ProfileMode::Materialize,
        }
    }
}

/// Profile ready to inject into a harness process. Cleans up its directory on drop.
#[derive(Debug, Default)]
pub struct MaterializedProfile {
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
    /// `{"mcpServers": {...}}` as stored in the profile.
    pub mcp_servers: serde_json::Value,
    pub global_instructions: Option<String>,
}

impl Drop for MaterializedProfile {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Preferred RAM-backed base dir, if any.
pub fn tmpfs_base() -> Option<PathBuf> {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        return Some(shm.to_path_buf());
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

fn safe_rel(rel: &str) -> anyhow::Result<PathBuf> {
    let p = Path::new(rel);
    anyhow::ensure!(
        !rel.is_empty()
            && p.components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "invalid profile file path {rel:?}"
    );
    Ok(p.to_path_buf())
}

fn create_private_dir(p: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(p)
}

fn write_private_file(p: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(p)?.write_all(contents.as_bytes())
}

/// Materialize `secret` according to `mode`. `fallback_base` is used for `materialize`
/// when no tmpfs is available (and always when `force_base` is set, for tests).
pub fn materialize(
    secret: &HarnessProfileSecret,
    mode: ProfileMode,
    fallback_base: &Path,
    force_base: bool,
) -> anyhow::Result<MaterializedProfile> {
    let mut out = MaterializedProfile {
        env: secret
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        dir: None,
        mcp_servers: secret.mcp_servers.clone(),
        global_instructions: secret.global_instructions.clone(),
    };
    if mode == ProfileMode::Inherit {
        return Ok(out);
    }
    let base = if force_base {
        fallback_base.to_path_buf()
    } else {
        tmpfs_base().unwrap_or_else(|| fallback_base.to_path_buf())
    };
    let dir = base.join(format!("turnout-profile-{}", uuid::Uuid::now_v7()));
    create_private_dir(&dir)?;
    out.dir = Some(dir.clone()); // from here on, drop cleans up

    for (rel, contents) in &secret.files {
        let rel = safe_rel(rel)?;
        let target = dir.join(&rel);
        if let Some(parent) = target.parent() {
            create_private_dir(parent)?;
        }
        write_private_file(&target, contents)?;
    }
    for sub in [".claude", ".config", ".codex", ".gemini"] {
        create_private_dir(&dir.join(sub))?;
    }
    if let Some(instr) = &secret.global_instructions {
        for rel in [".claude/CLAUDE.md", ".codex/AGENTS.md", ".gemini/GEMINI.md"] {
            let target = dir.join(rel);
            if !target.exists() {
                write_private_file(&target, instr)?;
            }
        }
    }
    if !secret.mcp_servers.is_null() {
        write_private_file(
            &dir.join("mcp.json"),
            &serde_json::to_string_pretty(&secret.mcp_servers)?,
        )?;
    }
    let d = |s: &str| dir.join(s).display().to_string();
    out.env.extend([
        ("CLAUDE_CONFIG_DIR".to_owned(), d(".claude")),
        ("XDG_CONFIG_HOME".to_owned(), d(".config")),
        ("CODEX_HOME".to_owned(), d(".codex")),
        ("GEMINI_CLI_HOME".to_owned(), dir.display().to_string()),
        ("TURNOUT_PROFILE_DIR".to_owned(), dir.display().to_string()),
    ]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> HarnessProfileSecret {
        HarnessProfileSecret {
            env: [("ANTHROPIC_API_KEY".to_string(), "sk-test".to_string())].into(),
            files: [(".claude/.credentials.json".to_string(), "{}".to_string())].into(),
            mcp_servers: serde_json::json!({"mcpServers": {}}),
            global_instructions: Some("be nice".into()),
        }
    }

    #[test]
    fn inherit_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let p = materialize(&secret(), ProfileMode::Inherit, tmp.path(), true).unwrap();
        assert!(p.dir.is_none());
        assert_eq!(p.env, vec![("ANTHROPIC_API_KEY".into(), "sk-test".into())]);
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn materialize_private_and_cleaned_up() {
        let tmp = tempfile::tempdir().unwrap();
        let p = materialize(&secret(), ProfileMode::Materialize, tmp.path(), true).unwrap();
        let dir = p.dir.clone().unwrap();
        let cred = dir.join(".claude/.credentials.json");
        assert_eq!(std::fs::read_to_string(&cred).unwrap(), "{}");
        assert_eq!(
            std::fs::read_to_string(dir.join(".claude/CLAUDE.md")).unwrap(),
            "be nice"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&cred).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(
            p.env
                .iter()
                .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v.ends_with(".claude"))
        );
        drop(p);
        assert!(!dir.exists());
    }

    #[test]
    fn rejects_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = secret();
        s.files.insert("../evil".into(), "x".into());
        assert!(materialize(&s, ProfileMode::Materialize, tmp.path(), true).is_err());
        // Partially-created dir was cleaned up.
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
