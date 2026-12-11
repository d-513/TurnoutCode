//! `.turnout.toml` repo config (blueprint §7). Lives at the repo root of each project.

use serde::{Deserialize, Serialize};

pub const REPO_CONFIG_FILE: &str = ".turnout.toml";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct RepoConfig {
    /// Run on cold VM / fresh worktree, e.g. `pnpm install --frozen-lockfile`.
    pub setup_cmd: Option<String>,
    /// Run by Agent-Managed Merge Blocks, e.g. `cargo test`.
    pub check_cmd: Option<String>,
    /// Gitignored files included in BLAKE3 CAS snapshots, e.g. `[".env.local"]`.
    pub include_ignored: Vec<String>,
}

impl RepoConfig {
    pub fn from_toml_str(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blueprint_example() {
        let c = RepoConfig::from_toml_str(
            r#"
setup_cmd = "pnpm install --frozen-lockfile"
check_cmd = "cargo test"
include_ignored = [".env.local", ".env.test"]
"#,
        )
        .unwrap();
        assert_eq!(c.check_cmd.as_deref(), Some("cargo test"));
        assert_eq!(c.include_ignored.len(), 2);
        assert_eq!(
            RepoConfig::from_toml_str("").unwrap(),
            RepoConfig::default()
        );
    }
}
