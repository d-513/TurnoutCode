//! Finds the config files coding agents keep in the home directory, so the user can copy
//! them into the Hub's encrypted profiles (Settings → Agents) instead of pasting them.
//!
//! Only files from [`KNOWN`] can ever be listed or read. Contents leave the node solely via
//! `HubRequest::ReadAgentConfig`, which the Hub sends when the user imports them.

use std::path::{Path, PathBuf};
use turnout_protocol::{api::AgentConfigItem, model::HarnessKind};

const MAX_SIZE: u64 = 256 * 1024;

struct Known {
    harnesses: &'static [HarnessKind],
    /// Relative to `$HOME`. A trailing `/` means every `*.md` directly inside.
    path: &'static str,
    label: &'static str,
    secret: bool,
}

const CLAUDE: &[HarnessKind] = &[HarnessKind::ClaudeCode];
const CODEX: &[HarnessKind] = &[HarnessKind::Codex];
const GEMINI: &[HarnessKind] = &[HarnessKind::Gemini];
/// Local models run through opencode.
const OPENCODE: &[HarnessKind] = &[
    HarnessKind::Ollama,
    HarnessKind::LlamaCpp,
    HarnessKind::LmStudio,
];

const fn known(
    harnesses: &'static [HarnessKind],
    path: &'static str,
    label: &'static str,
    secret: bool,
) -> Known {
    Known {
        harnesses,
        path,
        label,
        secret,
    }
}

const KNOWN: &[Known] = &[
    known(CLAUDE, ".claude/CLAUDE.md", "Instructions", false),
    known(CLAUDE, ".claude/settings.json", "Settings", false),
    known(CLAUDE, ".claude/.credentials.json", "Login", true),
    known(CLAUDE, ".claude/agents/", "Subagent", false),
    known(CLAUDE, ".claude/commands/", "Command", false),
    known(CODEX, ".codex/AGENTS.md", "Instructions", false),
    known(CODEX, ".codex/config.toml", "Settings", false),
    known(CODEX, ".codex/auth.json", "Login", true),
    known(GEMINI, ".gemini/GEMINI.md", "Instructions", false),
    known(GEMINI, ".gemini/settings.json", "Settings", false),
    known(GEMINI, ".gemini/oauth_creds.json", "Login", true),
    known(
        OPENCODE,
        ".config/opencode/AGENTS.md",
        "Instructions",
        false,
    ),
    known(
        OPENCODE,
        ".config/opencode/opencode.json",
        "Settings",
        false,
    ),
    known(
        OPENCODE,
        ".config/opencode/opencode.jsonc",
        "Settings",
        false,
    ),
];

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Known files that exist under `home` and are small enough to copy.
pub fn scan(home: &Path) -> Vec<AgentConfigItem> {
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
                secret: k.secret,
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
    let found = scan(home);
    paths
        .iter()
        .map(|p| {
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
        let got: Vec<(&str, bool)> = items.iter().map(|i| (i.path.as_str(), i.secret)).collect();
        assert_eq!(
            got,
            [
                (".claude/settings.json", false),
                (".claude/.credentials.json", true),
                (".claude/commands/fix.md", false),
            ]
        );
        let ok = read(
            h,
            HarnessKind::ClaudeCode,
            &[".claude/commands/fix.md".into()],
        )
        .unwrap();
        assert_eq!(ok[0].1, "fix it");
        for bad in [
            ".ssh/id_ed25519",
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
}
