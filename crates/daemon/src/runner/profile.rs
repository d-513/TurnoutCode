//! Harness profile injection (blueprint §7). OWNER: W4.
//!
//! * `inherit` (persistent hosts): never write to `$HOME` dotfiles. Only the profile's env
//!   vars are injected; MCP servers and instructions travel over ACP session config.
//! * `materialize` (ephemeral VMs): write profile files into a private RAM-backed dir
//!   (`/dev/shm` or `$XDG_RUNTIME_DIR` when available, else `<TURNOUT_HOME>/profiles`),
//!   mode `0700`/`0600`, and point `CLAUDE_CONFIG_DIR` / `XDG_CONFIG_HOME` / `CODEX_HOME` /
//!   `GEMINI_CLI_HOME` at it (`agy` has no such variable: `acp.rs` passes `--gemini_dir`).
//!   The instructions are added to each agent's own file. The dir is deleted when the
//!   [`MaterializedProfile`] drops.

use std::path::{Component, Path, PathBuf};
use turnout_protocol::{
    agent_setup,
    model::{HarnessKind, HarnessProfileSecret, IsolationTier},
};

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
    /// Instructions to hand over with the session, because no file holds them.
    pub session_instructions: Option<String>,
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

/// Where agents read the user's instructions (Gemini CLI and Antigravity share one).
const INSTRUCTION_FILES: &[&str] = &[
    ".claude/CLAUDE.md",
    ".codex/AGENTS.md",
    ".gemini/GEMINI.md",
    ".config/opencode/AGENTS.md",
];

/// `files[path]` (a JSON object) with `value` at `keys`, unless the user's file says
/// something there already or isn't JSON.
fn default_setting(
    files: &mut std::collections::BTreeMap<String, String>,
    path: &str,
    keys: &[&str],
    value: &str,
) {
    let current = files.get(path).map_or("{}", String::as_str);
    let Some(mut root) = agent_setup::parse_jsonc(current).filter(|v| v.is_object()) else {
        return;
    };
    let mut at = &mut root;
    for k in keys {
        if at.is_null() {
            *at = serde_json::json!({});
        }
        let Some(m) = at.as_object_mut() else { return };
        at = m.entry(*k).or_insert(serde_json::Value::Null);
    }
    if at.is_null() {
        *at = value.into();
        files.insert(path.to_owned(), format!("{root:#}"));
    }
}

/// Variables that make `harness` use what the profile gives it.
fn adapter_env(
    secret: &HarnessProfileSecret,
    harness: HarnessKind,
    mode: ProfileMode,
    home: Option<&Path>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let has = |k: &str| secret.env.get(k).is_some_and(|v| !v.is_empty());
    if harness != HarnessKind::Codex {
        return out;
    }
    // codex-acp doesn't look at an API key until told to.
    let Some(key) = ["CODEX_API_KEY", "OPENAI_API_KEY"]
        .into_iter()
        .find(|k| has(k))
    else {
        return out;
    };
    match mode {
        ProfileMode::Materialize => {
            if !secret.files.contains_key(".codex/auth.json")
                && !secret.env.contains_key("DEFAULT_AUTH_REQUEST")
            {
                let req = serde_json::json!({ "methodId": "api-key" });
                out.push(("DEFAULT_AUTH_REQUEST".to_owned(), req.to_string()));
            }
        }
        // Logging in would store the key in the user's `~/.codex/auth.json`, so on
        // their own computer use it through a provider instead.
        ProfileMode::Inherit => {
            let own_provider = home
                .and_then(|h| std::fs::read_to_string(h.join(".codex/config.toml")).ok())
                .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
                .is_some_and(|t| t.contains_key("model_provider"));
            if own_provider
                || secret.env.contains_key("CODEX_CONFIG")
                || secret.env.contains_key("MODEL_PROVIDER")
            {
                return out;
            }
            let base = secret
                .env
                .get("OPENAI_BASE_URL")
                .filter(|u| !u.is_empty())
                .map_or("https://api.openai.com/v1", String::as_str);
            let cfg = serde_json::json!({
                "model_provider": "turnout",
                "model_providers": { "turnout": {
                    "name": "OpenAI",
                    "base_url": base,
                    "env_key": key,
                    "wire_api": "responses",
                }},
            });
            out.push(("CODEX_CONFIG".to_owned(), cfg.to_string()));
        }
    }
    out
}

/// Materialize `secret` for `harness` according to `mode`. `fallback_base` is used for `materialize`
/// when no tmpfs is available (and always when `force_base` is set, for tests).
pub fn materialize(
    secret: &HarnessProfileSecret,
    harness: HarnessKind,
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
        session_instructions: secret
            .global_instructions
            .clone()
            .filter(|t| !t.trim().is_empty()),
    };
    let home = crate::agent_config::home();
    out.env
        .extend(adapter_env(secret, harness, mode, home.as_deref()));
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

    let mut files = secret.files.clone();
    if let Some(instr) = out.session_instructions.take() {
        for rel in INSTRUCTION_FILES {
            let text = files.entry((*rel).to_owned()).or_default();
            if !text.contains(instr.trim()) {
                if !text.trim().is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&instr);
            }
        }
    }
    if harness == HarnessKind::Gemini && files.contains_key(".gemini/oauth_creds.json") {
        default_setting(
            &mut files,
            ".gemini/settings.json",
            &["security", "auth", "selectedType"],
            "oauth-personal",
        );
    }
    if harness == HarnessKind::Antigravity
        && secret.env.contains_key("GEMINI_API_KEY")
        && !files.contains_key(".gemini/antigravity-cli/antigravity-oauth-token")
    {
        default_setting(
            &mut files,
            ".gemini/antigravity-cli/settings.json",
            &["modelProvider"],
            "gemini",
        );
    }
    for (rel, contents) in &files {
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
    let d = |s: &str| dir.join(s).display().to_string();
    out.env.extend([
        ("CLAUDE_CONFIG_DIR".to_owned(), d(".claude")),
        ("XDG_CONFIG_HOME".to_owned(), d(".config")),
        ("CODEX_HOME".to_owned(), d(".codex")),
        ("GEMINI_CLI_HOME".to_owned(), dir.display().to_string()),
        ("TURNOUT_PROFILE_DIR".to_owned(), dir.display().to_string()),
    ]);
    // Only when needed: package managers keep their stores under it.
    if files.contains_key(".local/share/opencode/auth.json") {
        out.env
            .push(("XDG_DATA_HOME".to_owned(), d(".local/share")));
    }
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
        let p = materialize(
            &secret(),
            HarnessKind::ClaudeCode,
            ProfileMode::Inherit,
            tmp.path(),
            true,
        )
        .unwrap();
        assert!(p.dir.is_none());
        assert_eq!(p.env, vec![("ANTHROPIC_API_KEY".into(), "sk-test".into())]);
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
        assert_eq!(p.session_instructions.as_deref(), Some("be nice"));
    }

    #[test]
    fn instructions_join_an_imported_file() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = secret();
        s.files.insert(".codex/AGENTS.md".into(), "mine\n".into());
        let p = materialize(
            &s,
            HarnessKind::Codex,
            ProfileMode::Materialize,
            tmp.path(),
            true,
        )
        .unwrap();
        let dir = p.dir.as_ref().unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!(read(".codex/AGENTS.md"), "mine\n\n\nbe nice");
        assert_eq!(read(".config/opencode/AGENTS.md"), "be nice");
        assert_eq!(p.session_instructions, None);
    }

    #[test]
    fn keys_and_logins_are_switched_on() {
        let tmp = tempfile::tempdir().unwrap();
        let run = |h, env: &[(&str, &str)], files: &[(&str, &str)]| {
            let own = |l: &[(&str, &str)]| {
                l.iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect()
            };
            let s = HarnessProfileSecret {
                env: own(env),
                files: own(files),
                ..Default::default()
            };
            materialize(&s, h, ProfileMode::Materialize, tmp.path(), true).unwrap()
        };
        let has = |p: &MaterializedProfile, k: &str| p.env.iter().any(|(n, _)| n == k);
        let json = |p: &MaterializedProfile, f: &str| -> serde_json::Value {
            let text = std::fs::read_to_string(p.dir.as_ref().unwrap().join(f)).unwrap();
            serde_json::from_str(&text).unwrap()
        };
        let p = run(HarnessKind::Codex, &[("OPENAI_API_KEY", "k")], &[]);
        assert!(has(&p, "DEFAULT_AUTH_REQUEST") && !has(&p, "CODEX_CONFIG"));
        let p = run(
            HarnessKind::Codex,
            &[("OPENAI_API_KEY", "k")],
            &[(".codex/auth.json", "{}")],
        );
        assert!(!has(&p, "DEFAULT_AUTH_REQUEST"));
        let p = run(HarnessKind::Antigravity, &[("GEMINI_API_KEY", "k")], &[]);
        assert_eq!(
            json(&p, ".gemini/antigravity-cli/settings.json")["modelProvider"],
            "gemini"
        );
        let login = (".gemini/oauth_creds.json", "{}");
        let p = run(
            HarnessKind::Gemini,
            &[],
            &[
                login,
                (
                    ".gemini/settings.json",
                    "{\"ui\":{\"a\":1}, \"security\":{},}",
                ),
            ],
        );
        let s = json(&p, ".gemini/settings.json");
        assert_eq!(s["security"]["auth"]["selectedType"], "oauth-personal");
        assert_eq!(s["ui"]["a"], 1);
        let p = run(
            HarnessKind::Ollama,
            &[],
            &[(".local/share/opencode/auth.json", "{}")],
        );
        assert!(has(&p, "XDG_DATA_HOME"));
    }

    #[test]
    fn codex_key_on_a_computer_never_becomes_a_login() {
        let home = tempfile::tempdir().unwrap();
        let s = HarnessProfileSecret {
            env: [("OPENAI_API_KEY".to_owned(), "sk-1".to_owned())].into(),
            ..Default::default()
        };
        let env = |h: &Path| adapter_env(&s, HarnessKind::Codex, ProfileMode::Inherit, Some(h));
        let got = env(home.path());
        assert_eq!(got.len(), 1);
        assert!(got[0].0 == "CODEX_CONFIG" && got[0].1.contains("\"env_key\":\"OPENAI_API_KEY\""));
        assert!(!got[0].1.contains("sk-1"));
        // The user's own provider stays.
        std::fs::create_dir(home.path().join(".codex")).unwrap();
        std::fs::write(
            home.path().join(".codex/config.toml"),
            "model_provider = \"corp\"",
        )
        .unwrap();
        assert!(env(home.path()).is_empty());
    }

    #[test]
    fn materialize_private_and_cleaned_up() {
        let tmp = tempfile::tempdir().unwrap();
        let p = materialize(
            &secret(),
            HarnessKind::ClaudeCode,
            ProfileMode::Materialize,
            tmp.path(),
            true,
        )
        .unwrap();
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
        assert!(
            materialize(
                &s,
                HarnessKind::Codex,
                ProfileMode::Materialize,
                tmp.path(),
                true
            )
            .is_err()
        );
        // Partially-created dir was cleaned up.
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
