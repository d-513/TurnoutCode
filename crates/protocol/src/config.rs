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
    /// The tools a chat runs with (`[env]`); see [`EnvConfig`].
    pub env: EnvConfig,
}

/// `[env]`: where a chat's tools (compilers, Node, …) come from. Everything is optional: a repo
/// with a `flake.nix` (or an `.envrc` with `use flake`) gets its dev shell without any of this.
/// Turnout only ever *uses* Nix; it never installs anything on the computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct EnvConfig {
    /// A flake to take the dev shell from: `"."`, `".#ci"` or `"path/to/dir#attr"`. Without it
    /// the worktree's `flake.nix` is used when there is one.
    pub flake: Option<String>,
    /// No flake: a shell with these nixpkgs attributes (`["nodejs_22", "nodePackages.pnpm"]`).
    /// Ignored when `flake` is set.
    pub packages: Vec<String>,
    /// Which nixpkgs `packages` come from: a flake reference such as `"github:NixOS/nixpkgs/nixos-25.05"`.
    /// Default: the `nixpkgs` of the user's flake registry.
    pub nixpkgs: Option<String>,
    /// `false`: never use Nix for this repo.
    pub nix: Option<bool>,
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

    #[test]
    fn parses_the_env_table() {
        let c = RepoConfig::from_toml_str(
            "[env]\nflake = \".#ci\"\npackages = [\"nodejs_22\"]\nnixpkgs = \"nixpkgs\"\nnix = false\n",
        )
        .unwrap();
        assert_eq!(c.env.flake.as_deref(), Some(".#ci"));
        assert_eq!(c.env.packages, ["nodejs_22"]);
        assert_eq!(c.env.nix, Some(false));
        assert!(RepoConfig::from_toml_str("[env]\nflak = \".\"").is_err());
    }
}
