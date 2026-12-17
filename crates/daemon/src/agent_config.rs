//! Finds the config files coding agents keep in the home directory, so the user can copy
//! them into the Hub's encrypted profiles (Settings → Agents) instead of pasting them. Their
//! logins are credentials (`crate::logins`).
//!
//! Only files from [`KNOWN`] can ever be listed or read. Contents leave the node solely via
//! `HubRequest::ReadAgentConfig`, which the Hub sends when the user imports them.

//! [`inspect`] (the sync report) sends hashes only, [`read_entry`] masks secrets first.

use crate::capabilities;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use turnout_protocol::{
    agent_setup::{self, MCP_PREFIX, content_hash, mcp_hash},
    api::{AgentConfigItem, AgentEntryContent, AgentEntryKind},
    model::HarnessKind,
    rpc::{AgentSetupEntry, AgentSetupScan},
};

const MAX_SIZE: u64 = 256 * 1024;

struct Known {
    harnesses: &'static [HarnessKind],
    /// Relative to `$HOME`. A trailing `/` means every `*.md` directly inside.
    path: &'static str,
    label: &'static str,
}

const CLAUDE: &[HarnessKind] = &[HarnessKind::ClaudeCode];
const CODEX: &[HarnessKind] = &[HarnessKind::Codex];
const ANTIGRAVITY: &[HarnessKind] = &[HarnessKind::Antigravity];
const OPENCODE: &[HarnessKind] = &[HarnessKind::Opencode];
const KIMI: &[HarnessKind] = &[HarnessKind::Kimi];
const COPILOT: &[HarnessKind] = &[HarnessKind::Copilot];
const GROK: &[HarnessKind] = &[HarnessKind::Grok];
const QWEN: &[HarnessKind] = &[HarnessKind::Qwen];
const CURSOR: &[HarnessKind] = &[HarnessKind::Cursor];

const fn known(
    harnesses: &'static [HarnessKind],
    path: &'static str,
    label: &'static str,
) -> Known {
    Known {
        harnesses,
        path,
        label,
    }
}

const KNOWN: &[Known] = &[
    known(CLAUDE, ".claude/CLAUDE.md", "Instructions"),
    known(CLAUDE, ".claude/settings.json", "Settings"),
    known(CLAUDE, ".claude/agents/", "Subagent"),
    known(CLAUDE, ".claude/commands/", "Command"),
    known(CODEX, ".codex/AGENTS.md", "Instructions"),
    known(CODEX, ".codex/config.toml", "Settings"),
    known(ANTIGRAVITY, ".gemini/GEMINI.md", "Instructions"),
    known(
        ANTIGRAVITY,
        ".gemini/antigravity-cli/settings.json",
        "Settings",
    ),
    known(ANTIGRAVITY, ".gemini/config/mcp_config.json", "MCP servers"),
    known(OPENCODE, ".config/opencode/AGENTS.md", "Instructions"),
    known(OPENCODE, ".config/opencode/opencode.json", "Settings"),
    known(OPENCODE, ".config/opencode/opencode.jsonc", "Settings"),
    known(KIMI, ".kimi-code/AGENTS.md", "Instructions"),
    known(KIMI, ".kimi-code/config.toml", "Settings"),
    known(KIMI, ".kimi-code/mcp.json", "MCP servers"),
    known(COPILOT, ".copilot/copilot-instructions.md", "Instructions"),
    known(COPILOT, ".copilot/mcp-config.json", "MCP servers"),
    known(GROK, ".grok/AGENTS.md", "Instructions"),
    known(GROK, ".grok/config.toml", "Settings"),
    known(QWEN, ".qwen/QWEN.md", "Instructions"),
    known(QWEN, ".qwen/settings.json", "Settings"),
    known(CURSOR, ".cursor/cli-config.json", "Settings"),
    known(CURSOR, ".cursor/mcp.json", "MCP servers"),
];

/// `~/.claude.json` also holds Claude's whole history, so it can be big.
const MAX_MCP_FILE: u64 = 32 * 1024 * 1024;

/// The MCP servers the agent itself is configured with here.
fn mcp_servers(home: &Path, harness: HarnessKind) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for rel in agent_setup::mcp_files(harness) {
        let path = home.join(rel);
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_MCP_FILE) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.extend(agent_setup::mcp_servers(harness, &text));
        }
    }
    out
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Known files that exist under `home` and are small enough to copy, and the MCP servers
/// defined in them one by one (`mcp:<name>`).
pub fn scan(home: &Path) -> Vec<AgentConfigItem> {
    let mut out = scan_files(home);
    for h in HarnessKind::ALL {
        for (name, def) in mcp_servers(home, *h) {
            out.push(AgentConfigItem {
                harness: *h,
                path: format!("{MCP_PREFIX}{name}"),
                label: "MCP server".to_owned(),
                size: def.to_string().len() as u64,
                secret: agent_setup::mask_value(&def).1,
            });
        }
    }
    out
}

fn scan_files(home: &Path) -> Vec<AgentConfigItem> {
    let mut out = Vec::new();
    for k in KNOWN {
        let paths: Vec<String> = match k.path.strip_suffix('/') {
            None => vec![k.path.to_owned()],
            Some(dir) => {
                let mut names: Vec<String> = std::fs::read_dir(home.join(dir))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.ends_with(".md"))
                    .map(|n| format!("{dir}/{n}"))
                    .collect();
                names.sort();
                names
            }
        };
        for path in paths {
            // Follows symlinks on purpose: dotfile managers link these files.
            let Ok(m) = std::fs::metadata(home.join(&path)) else {
                continue;
            };
            if !m.is_file() || m.len() == 0 || m.len() > MAX_SIZE {
                continue;
            }
            out.extend(k.harnesses.iter().map(|h| AgentConfigItem {
                harness: *h,
                path: path.clone(),
                label: k.label.to_owned(),
                size: m.len(),
                secret: false,
            }));
        }
    }
    out
}

/// Contents of `paths`, each of which must be something [`scan`] reports for `harness`.
pub fn read(
    home: &Path,
    harness: HarnessKind,
    paths: &[String],
) -> anyhow::Result<Vec<(String, String)>> {
    let found = scan_files(home);
    let servers = mcp_servers(home, harness);
    paths
        .iter()
        .map(|p| {
            if let Some(name) = p.strip_prefix(MCP_PREFIX) {
                let def = servers
                    .get(name)
                    .ok_or_else(|| anyhow::anyhow!("no MCP server {name:?} on this node"))?;
                return Ok((p.clone(), def.to_string()));
            }
            anyhow::ensure!(
                found.iter().any(|i| i.harness == harness && i.path == *p),
                "{p} is not a known config file on this node"
            );
            let text = std::fs::read_to_string(home.join(p))
                .map_err(|e| anyhow::anyhow!("reading {p}: {e}"))?;
            Ok((p.clone(), text))
        })
        .collect()
}

/// Login variables agents inherit from the daemon.
pub(crate) fn inherited_login_vars(harness: HarnessKind) -> Vec<(String, String)> {
    let private = crate::child_env::private_names();
    agent_setup::login_vars(harness)
        .iter()
        .filter(|k| !private.iter().any(|p| p == *k))
        .filter_map(|k| Some(((*k).to_owned(), std::env::var(k).ok()?)))
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

/// Everything `harness` has on this node, as hashes.
pub async fn inspect(home: PathBuf, harness: HarnessKind, nonce: [u8; 32]) -> AgentSetupScan {
    let vars = inherited_login_vars(harness);
    let scan = tokio::task::spawn_blocking(move || inspect_in(&home, harness, &nonce, vars));
    let mut scan = scan.await.unwrap_or_else(|_| AgentSetupScan {
        installed: false,
        signed_in: false,
        entries: Vec::new(),
    });
    if !scan.signed_in {
        scan.signed_in = keyring_login(harness).await;
    }
    scan
}

fn inspect_in(
    home: &Path,
    harness: HarnessKind,
    nonce: &[u8; 32],
    vars: Vec<(String, String)>,
) -> AgentSetupScan {
    let entry = |kind, name: &str, hash| AgentSetupEntry {
        kind,
        name: name.to_owned(),
        hash,
    };
    let mut entries: Vec<AgentSetupEntry> = scan_files(home)
        .into_iter()
        .filter(|i| i.harness == harness)
        .filter_map(|i| {
            let text = std::fs::read(home.join(&i.path)).ok()?;
            let hash = content_hash(nonce, &String::from_utf8_lossy(&text));
            Some(entry(AgentEntryKind::File, &i.path, hash))
        })
        .collect();
    for (name, value) in &vars {
        entries.push(entry(
            AgentEntryKind::Variable,
            name,
            content_hash(nonce, value),
        ));
    }
    for (name, def) in mcp_servers(home, harness) {
        entries.push(entry(
            AgentEntryKind::McpServer,
            &name,
            mcp_hash(nonce, &def),
        ));
    }
    AgentSetupScan {
        installed: capabilities::harness_binaries(harness)
            .iter()
            .any(|b| capabilities::which(b).is_some()),
        signed_in: !vars.is_empty()
            || agent_setup::login_files(harness)
                .iter()
                .any(|f| home.join(f).is_file()),
        entries,
    }
}

/// Is there a login in the system keyring? Asks whether an item exists, never for its value.
async fn keyring_login(harness: HarnessKind) -> bool {
    let mut cmd = match harness {
        HarnessKind::Antigravity if cfg!(target_os = "linux") => {
            let mut c = tokio::process::Command::new("busctl");
            c.args(["--user", "--json=short", "--timeout=2", "call"])
                .args(["org.freedesktop.secrets", "/org/freedesktop/secrets"])
                .args(["org.freedesktop.Secret.Service", "SearchItems", "a{ss}"])
                .args(["2", "service", "gemini", "username", "antigravity"]);
            c
        }
        HarnessKind::Antigravity if cfg!(target_os = "macos") => {
            let mut c = tokio::process::Command::new("security");
            c.args(["find-generic-password", "-s", "gemini", "-a", "antigravity"]);
            c
        }
        HarnessKind::ClaudeCode if cfg!(target_os = "macos") => {
            let mut c = tokio::process::Command::new("security");
            c.args(["find-generic-password", "-s", "Claude Code-credentials"]);
            c
        }
        _ => return false,
    };
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(2), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            cfg!(target_os = "macos") || found_items(&String::from_utf8_lossy(&out.stdout))
        }
        _ => false,
    }
}

/// `SearchItems` answers with the paths of the unlocked and of the locked matches.
fn found_items(json: &str) -> bool {
    serde_json::from_str::<Value>(json).is_ok_and(|v| {
        v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|list| list.as_array().is_some_and(|l| !l.is_empty()))
    })
}

/// One entry [`inspect`] lists, with its secrets masked.
pub fn read_entry(
    home: &Path,
    harness: HarnessKind,
    kind: AgentEntryKind,
    name: &str,
) -> anyhow::Result<AgentEntryContent> {
    let missing = || anyhow::anyhow!("{name:?} does not exist on this node");
    let (content, masked) = match kind {
        AgentEntryKind::Variable => (None, true),
        AgentEntryKind::McpServer => {
            let servers = mcp_servers(home, harness);
            let (text, masked) = agent_setup::mask_json(servers.get(name).ok_or_else(missing)?);
            (Some(text), masked)
        }
        AgentEntryKind::File => {
            let item = scan_files(home)
                .into_iter()
                .find(|i| i.harness == harness && i.path == name)
                .ok_or_else(missing)?;
            let text = std::fs::read(home.join(item.path))?;
            let (text, masked) = agent_setup::mask_file(name, &String::from_utf8_lossy(&text));
            (Some(text), masked)
        }
        AgentEntryKind::Instructions => {
            anyhow::bail!("a node keeps its instructions in files: ask for the file instead")
        }
    };
    Ok(AgentEntryContent {
        kind,
        name: name.to_owned(),
        content,
        masked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_files_are_listed_and_readable() {
        let tmp = tempfile::tempdir().unwrap();
        let h = tmp.path();
        for (p, c) in [
            (".claude/settings.json", "{}"),
            (".claude/.credentials.json", "{\"t\":1}"),
            (".claude/commands/fix.md", "fix it"),
            (".claude/commands/notes.txt", "no"),
            (".claude/history.jsonl", "private"),
            (".claude/CLAUDE.md", ""),
            (".ssh/id_ed25519", "key"),
        ] {
            std::fs::create_dir_all(h.join(p).parent().unwrap()).unwrap();
            std::fs::write(h.join(p), c).unwrap();
        }
        let items = scan(h);
        let got: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
        // Logins are credentials, not agent config.
        assert_eq!(got, [".claude/settings.json", ".claude/commands/fix.md"]);
        let ok = read(
            h,
            HarnessKind::ClaudeCode,
            &[".claude/commands/fix.md".into()],
        )
        .unwrap();
        assert_eq!(ok[0].1, "fix it");
        for bad in [
            ".ssh/id_ed25519",
            ".claude/.credentials.json",
            ".claude/history.jsonl",
            "../x",
            ".claude/commands/../history.jsonl",
        ] {
            assert!(
                read(h, HarnessKind::ClaudeCode, &[bad.into()]).is_err(),
                "{bad}"
            );
        }
        // Listed for Claude, not for Codex.
        assert!(read(h, HarnessKind::Codex, &[".claude/settings.json".into()]).is_err());
    }

    fn put(h: &Path, p: &str, c: &str) {
        std::fs::create_dir_all(h.join(p).parent().unwrap()).unwrap();
        std::fs::write(h.join(p), c).unwrap();
    }

    #[test]
    fn mcp_servers_are_single_entries_everywhere() {
        let tmp = tempfile::tempdir().unwrap();
        let h = tmp.path();
        put(
            h,
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"me@x.io"},
                "mcpServers":{"gh":{"type":"http","url":"https://x/mcp","headers":{"A":"Bearer hunter2"}}}}"#,
        );
        put(
            h,
            ".codex/config.toml",
            "[mcp_servers.fs]\ncommand = \"fs\"\n",
        );
        let items: Vec<_> = scan(h).into_iter().map(|i| (i.harness, i.path)).collect();
        assert_eq!(
            items,
            [
                (HarnessKind::Codex, ".codex/config.toml".to_owned()),
                (HarnessKind::ClaudeCode, "mcp:gh".to_owned()),
                (HarnessKind::Codex, "mcp:fs".to_owned()),
            ]
        );
        let got = read(h, HarnessKind::ClaudeCode, &["mcp:gh".into()]).unwrap();
        assert!(got[0].1.contains("hunter2"));
        // The file around it can't be had.
        assert!(read(h, HarnessKind::ClaudeCode, &[".claude.json".into()]).is_err());
        assert!(read(h, HarnessKind::Codex, &["mcp:gh".into()]).is_err());

        let shown = |kind, name| read_entry(h, HarnessKind::ClaudeCode, kind, name);
        let e = shown(AgentEntryKind::McpServer, "gh").unwrap();
        assert!(e.masked && !e.content.unwrap().contains("hunter2"));
        assert!(shown(AgentEntryKind::File, ".claude.json").is_err());
        assert!(shown(AgentEntryKind::File, "../x").is_err());
    }

    #[test]
    fn inspection_is_hashes_only() {
        let tmp = tempfile::tempdir().unwrap();
        let h = tmp.path();
        put(h, ".gemini/GEMINI.md", "be nice");
        put(
            h,
            ".gemini/config/mcp_config.json",
            r#"{"mcpServers":{"a":{"command":"x","env":{"K":"hunter2"}}}}"#,
        );
        let nonce = [3; 32];
        let vars = vec![("GEMINI_API_KEY".to_owned(), "hunter2".to_owned())];
        let got = inspect_in(h, HarnessKind::Antigravity, &nonce, vars);
        assert!(!format!("{got:?}").contains("hunter2"));
        let names: Vec<_> = got
            .entries
            .iter()
            .map(|e| (e.kind, e.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (AgentEntryKind::File, ".gemini/GEMINI.md"),
                (AgentEntryKind::File, ".gemini/config/mcp_config.json"),
                (AgentEntryKind::Variable, "GEMINI_API_KEY"),
                (AgentEntryKind::McpServer, "a"),
            ]
        );
        assert_eq!(got.entries[0].hash, content_hash(&nonce, "be nice"));
        assert!(got.signed_in);
        assert!(!inspect_in(h, HarnessKind::Antigravity, &nonce, vec![]).signed_in);
        // Logins are credentials: never read as agent config.
        put(h, ".gemini/antigravity-cli/antigravity-oauth-token", "tok");
        let login = read_entry(
            h,
            HarnessKind::Antigravity,
            AgentEntryKind::File,
            ".gemini/antigravity-cli/antigravity-oauth-token",
        );
        assert!(login.is_err());
    }

    #[test]
    fn keyring_answers() {
        assert!(found_items(r#"{"type":"aoao","data":[["/a/1"],[]]}"#));
        assert!(found_items(r#"{"type":"aoao","data":[[],["/a/1"]]}"#));
        assert!(!found_items(r#"{"type":"aoao","data":[[],[]]}"#));
        assert!(!found_items(""));
    }
}
