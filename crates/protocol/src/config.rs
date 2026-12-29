//! `.turnout.toml` repo config (blueprint §7). Lives at the repo root of each project.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    /// How commit messages are written (`[commit]`); see [`CommitConfig`].
    pub commit: CommitConfig,
    /// Optional repo-level capability defaults (`[capabilities]`); see [`CapabilitiesConfig`].
    pub capabilities: CapabilitiesConfig,
    /// `[[commands]]`: what can be started in the background from the Application page or by an
    /// agent (a dev server, a database, a watcher, a one-off task); see [`AppCommand`].
    pub commands: Vec<AppCommand>,
    /// `[codegraph]`: optional repo-level defaults for Turnout's native Code Graph.
    pub codegraph: CodeGraphRepoConfig,
    /// `[sandbox]`: optional per-project sandbox image, sizing, and backend overrides.
    pub sandbox: SandboxRepoConfig,
}

/// `[sandbox]` in `.turnout.toml`: per-project sandbox image, sizing, and runtime overrides.
///
/// ```toml
/// [sandbox]
/// image = "ghcr.io/myorg/app-dev:latest"
/// cpus = 4
/// memory = "8GiB"
///
/// [sandbox.incus]
/// image = "images:fedora/45/cloud"
/// disk_size = "40GiB"
/// storage_pool = "zfs-fast"
/// cloud_init = "#cloud-config\npackages: [ripgrep]\n"
/// config = { "security.nesting" = "true" }
///
/// [sandbox.tart]
/// image = "ghcr.io/cirruslabs/macos-sequoia-xcode:latest"
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxRepoConfig {
    /// Default OCI image (used by Docker, Podman, krun/kata microVMs, and Incus OCI containers).
    pub image: Option<String>,
    /// Prefer a VM (`true`) or container (`false`) when the backend supports both.
    pub vm: Option<bool>,
    /// vCPU limit hint across backends.
    pub cpus: Option<u32>,
    /// Memory hint (e.g. `"8GiB"`, `"4096MiB"`): passed verbatim to Incus and parsed as MiB for
    /// OCI and Tart.
    pub memory: Option<String>,
    /// Incus-specific overrides (`[sandbox.incus]`).
    pub incus: IncusRepoConfig,
    /// OCI (Docker / Podman / krun / kata) overrides (`[sandbox.oci]`).
    pub oci: OciRepoConfig,
    /// Tart (macOS VM) overrides (`[sandbox.tart]`).
    pub tart: TartRepoConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct IncusRepoConfig {
    /// Incus image ref (`images:fedora/45/cloud`, `oci:ghcr.io/...`, `copy:...`, local alias).
    pub image: Option<String>,
    /// Virtual machine (`true`) or container (`false`).
    pub vm: Option<bool>,
    pub cpus: Option<u32>,
    pub memory: Option<String>,
    pub disk_size: Option<String>,
    pub storage_pool: Option<String>,
    pub profile: Option<String>,
    pub project: Option<String>,
    /// User `cloud-init.user-data` (Turnout's own daemon bootstrap uses exec/files, never cloud-init).
    pub cloud_init: Option<String>,
    /// Optional `security.secureboot` toggle for VMs.
    pub secure_boot: Option<bool>,
    /// Extra raw Incus instance config keys (`user.turnout.*` is refused).
    pub config: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct OciRepoConfig {
    pub image: Option<String>,
    /// Request a microVM (`krun`/`kata`) when supported by the host.
    pub vm: Option<bool>,
    pub cpus: Option<u32>,
    pub mem_mib: Option<u32>,
    pub network: Option<String>,
    /// Explicit OCI runtime override (e.g. `"krun"`, `"kata"`).
    pub runtime: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct TartRepoConfig {
    pub image: Option<String>,
    pub cpus: Option<u32>,
    pub mem_mib: Option<u32>,
}

/// `[codegraph]` in `.turnout.toml`: optional repository defaults for the native Code Graph.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct CodeGraphRepoConfig {
    /// Hint whether Code Graph should be enabled for this repository (opt-in; Hub settings override).
    pub enabled: Option<bool>,
    /// Hint whether compiler-accurate SCIP indexing should run automatically on nodes.
    pub scip_enabled: Option<bool>,
    /// Extra path prefixes / globs to skip while indexing (e.g. `["generated/", "fixtures/"]`).
    pub exclude: Vec<String>,
    /// Maximum file size in bytes to parse (default 1 MiB).
    #[specta(optional, type = Option<specta_typescript::Number>)]
    pub max_file_bytes: Option<u64>,
}

/// One `[[commands]]` entry: a named command that runs in a branch's folder, in the folder's Nix
/// environment, with a port block of its own (`$TURNOUT_PORT_RANGE_START`–`$TURNOUT_PORT_RANGE_END`).
/// Only `name` and `run` are needed.
///
/// ```toml
/// [[commands]]
/// name = "dev"
/// run = "pnpm dev --port $TURNOUT_PORT_RANGE_START"
/// cwd = "apps/web"
/// description = "The web app"
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub struct AppCommand {
    /// What it is called here, in the CLI and for agents: letters, digits, `.`, `_`, `-`. Unique.
    pub name: String,
    /// The command line, run by `sh -c`. It may use `$TURNOUT_PORT_RANGE_START` /
    /// `$TURNOUT_PORT_RANGE_END` (`protocol::ports::block_env`) and the `env` below.
    pub run: String,
    /// A long-running application that is stopped by hand (default), or a task that is over when
    /// the command ends.
    #[serde(default)]
    pub kind: CommandKind,
    /// Where it runs, relative to the branch's folder. Default: the folder itself.
    #[serde(default)]
    pub cwd: Option<String>,
    /// More variables of its process. Not Turnout's own (`TURNOUT_*`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The port its page is served on, when it is not `$TURNOUT_PORT_RANGE_START` (a tool that insists on 5173):
    /// the one the Application page opens first.
    #[serde(default)]
    pub port: Option<u16>,
    /// The node it runs on when its branch has no node yet: a node's name. A branch that is
    /// somewhere already stays there unless the user moves it.
    #[serde(default)]
    pub node: Option<String>,
    /// One line for the page.
    #[serde(default)]
    pub description: Option<String>,
    /// Launch this command inside an isolated headless Sway virtual screen so GUI applications
    /// (Electron, Tauri, GTK, Qt, browsers, games, SDL, …) can be viewed and tested interactively
    /// from the Application page.
    #[serde(default)]
    pub gui: bool,
    /// Virtual screen width in pixels when `gui = true` (default 1280, range 320–3840).
    #[serde(default)]
    pub width: Option<u32>,
    /// Virtual screen height in pixels when `gui = true` (default 800, range 240–2160).
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    /// Keeps running: a server, a watcher, a database.
    #[default]
    Service,
    /// Runs and ends: a build, a seed, a migration.
    Task,
}

impl AppCommand {
    /// Longest name.
    pub const NAME_MAX: usize = 40;
    /// Default virtual screen size when `gui = true`.
    pub const DEFAULT_GUI_SIZE: (u32, u32) = (1280, 800);

    /// Virtual screen dimensions for a `gui = true` command.
    pub fn screen_size(&self) -> (u32, u32) {
        (
            self.width.unwrap_or(Self::DEFAULT_GUI_SIZE.0),
            self.height.unwrap_or(Self::DEFAULT_GUI_SIZE.1),
        )
    }

    /// What is wrong with this entry, if anything.
    pub fn problem(&self) -> Option<String> {
        let n = &self.name;
        let name_ok = !n.is_empty()
            && n.len() <= Self::NAME_MAX
            && n.starts_with(|c: char| c.is_ascii_alphanumeric())
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !name_ok {
            return Some(format!(
                "the command name \"{n}\" has to be 1-{} letters, digits, `.`, `_` or `-`, starting with a letter or digit",
                Self::NAME_MAX
            ));
        }
        if self.run.trim().is_empty() {
            return Some(format!("command \"{n}\" has an empty `run`"));
        }
        if let Some(cwd) = &self.cwd {
            let bad = cwd.starts_with('/')
                || cwd.contains('\0')
                || cwd.split('/').any(|part| part == "..");
            if bad {
                return Some(format!(
                    "command \"{n}\": `cwd` is inside the branch's folder (no leading `/`, no `..`)"
                ));
            }
        }
        for k in self.env.keys() {
            let key_ok = k.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !key_ok || k.starts_with("TURNOUT_") {
                return Some(format!(
                    "command \"{n}\": `{k}` can't be set (names are letters, digits and `_`, and `TURNOUT_*` is Turnout's)"
                ));
            }
        }
        if self.port == Some(0) {
            return Some(format!("command \"{n}\": `port` is 1-65535"));
        }
        if !self.gui && (self.width.is_some() || self.height.is_some()) {
            return Some(format!(
                "command \"{n}\": `width` and `height` require `gui = true`"
            ));
        }
        if let Some(w) = self.width
            && !(320..=3840).contains(&w)
        {
            return Some(format!("command \"{n}\": `width` must be 320-3840"));
        }
        if let Some(h) = self.height
            && !(240..=2160).contains(&h)
        {
            return Some(format!("command \"{n}\": `height` must be 240-2160"));
        }
        None
    }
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

/// `[commit]`: how the agent writes the commit messages Turnout suggests. Without it they follow
/// the style of the branch's latest commits. Both may be set; where they disagree `prompt` wins.
///
/// ```toml
/// [commit]
/// style = "conventional"
/// prompt = "Write in German. End the subject with the ticket from the branch's name."
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct CommitConfig {
    /// A ready-made style.
    pub style: Option<CommitStyle>,
    /// The project's own instructions, in plain words.
    pub prompt: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CommitStyle {
    /// Conventional Commits: `feat(ui): add a button`.
    Conventional,
}

/// `[capabilities]`: optional repo-level defaults for per-chat agent capabilities.
///
/// ```toml
/// [capabilities]
/// browser = true
/// desktop = "isolated" # "off" | "isolated" | "host"
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct CapabilitiesConfig {
    /// Whether chats in this repo use Turnout's headless browser by default.
    pub browser: Option<bool>,
    /// Default desktop CUA mode (`"off"`, `"isolated"`, or `"host"`).
    pub desktop: Option<crate::desktop::DesktopMode>,
}

impl RepoConfig {
    /// Parse and check. `Err` says what is wrong, in words for the user.
    pub fn from_toml_str(s: &str) -> Result<Self, String> {
        let c: Self = toml::from_str(s).map_err(|e| e.to_string())?;
        let mut seen = std::collections::HashSet::new();
        for cmd in &c.commands {
            if let Some(p) = cmd.problem() {
                return Err(p);
            }
            if !seen.insert(cmd.name.as_str()) {
                return Err(format!("two commands are called \"{}\"", cmd.name));
            }
        }
        crate::sandboxes::validate_incus_extra_config(&c.sandbox.incus.config)?;
        if let Some(net) = c
            .sandbox
            .oci
            .network
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            && (net == "host" || net == "none" || net.contains(':'))
        {
            return Err(format!(
                "sandbox.oci.network `{net}` is not allowed: sandboxes need their own network"
            ));
        }
        if let Some(mem) = c
            .sandbox
            .memory
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            && crate::sandboxes::parse_memory_mib(mem).is_none()
        {
            return Err(format!(
                "sandbox.memory `{mem}` is invalid (expected e.g. \"8GiB\" or \"4096MiB\")"
            ));
        }
        Ok(c)
    }

    pub fn command(&self, name: &str) -> Option<&AppCommand> {
        self.commands.iter().find(|c| c.name == name)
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

    #[test]
    fn parses_the_commit_table() {
        let c = RepoConfig::from_toml_str(
            "[commit]\nstyle = \"conventional\"\nprompt = \"Write in German.\"\n",
        )
        .unwrap();
        assert_eq!(c.commit.style, Some(CommitStyle::Conventional));
        assert_eq!(c.commit.prompt.as_deref(), Some("Write in German."));
        assert!(RepoConfig::from_toml_str("[commit]\nstyle = \"fancy\"").is_err());
    }

    #[test]
    fn parses_the_capabilities_table() {
        let c =
            RepoConfig::from_toml_str("[capabilities]\nbrowser = false\ndesktop = \"isolated\"\n")
                .unwrap();
        assert_eq!(c.capabilities.browser, Some(false));
        assert_eq!(
            c.capabilities.desktop,
            Some(crate::desktop::DesktopMode::Isolated)
        );
        let h = RepoConfig::from_toml_str("[capabilities]\ndesktop = \"host\"\n").unwrap();
        assert_eq!(
            h.capabilities.desktop,
            Some(crate::desktop::DesktopMode::Host)
        );
        assert!(RepoConfig::from_toml_str("[capabilities]\nunknown = true\n").is_err());
    }

    #[test]
    fn parses_commands() {
        let c = RepoConfig::from_toml_str(
            r#"
[[commands]]
name = "dev"
run = "pnpm dev --port $TURNOUT_PORT_RANGE_START"
cwd = "apps/web"
env = { VITE_API = "http://localhost:$TURNOUT_PORT_RANGE_END" }
port = 5173
node = "laptop"

[[commands]]
name = "seed"
run = "make seed"
kind = "task"
"#,
        )
        .unwrap();
        let dev = c.command("dev").unwrap();
        assert_eq!(dev.kind, CommandKind::Service);
        assert_eq!(dev.cwd.as_deref(), Some("apps/web"));
        assert_eq!(
            dev.env["VITE_API"],
            "http://localhost:$TURNOUT_PORT_RANGE_END"
        );
        assert_eq!(
            (dev.port, dev.node.as_deref()),
            (Some(5173), Some("laptop"))
        );
        assert_eq!(c.command("seed").unwrap().kind, CommandKind::Task);
        assert!(!c.command("dev").unwrap().gui);
        assert!(c.command("nope").is_none());
    }

    #[test]
    fn parses_and_validates_gui_commands() {
        let c = RepoConfig::from_toml_str(
            r#"
[[commands]]
name = "desktop"
run = "cargo run --bin app"
gui = true
width = 1600
height = 900

[[commands]]
name = "default_gui"
run = "./demo"
gui = true
"#,
        )
        .unwrap();
        let desktop = c.command("desktop").unwrap();
        assert!(desktop.gui);
        assert_eq!(desktop.screen_size(), (1600, 900));
        let def = c.command("default_gui").unwrap();
        assert!(def.gui);
        assert_eq!(def.screen_size(), AppCommand::DEFAULT_GUI_SIZE);

        let bad = |t: &str| RepoConfig::from_toml_str(t).unwrap_err();
        let one = |extra: &str| format!("[[commands]]\nname = \"a\"\nrun = \"x\"\n{extra}");
        assert!(bad(&one("width = 1280")).contains("gui = true"));
        assert!(bad(&one("height = 800")).contains("gui = true"));
        assert!(bad(&one("gui = true\nwidth = 100")).contains("width"));
        assert!(bad(&one("gui = true\nwidth = 5000")).contains("width"));
        assert!(bad(&one("gui = true\nheight = 100")).contains("height"));
        assert!(bad(&one("gui = true\nheight = 3000")).contains("height"));
    }

    #[test]
    fn refuses_bad_commands() {
        let bad = |t: &str| RepoConfig::from_toml_str(t).unwrap_err();
        let one = |extra: &str| format!("[[commands]]\nname = \"a\"\nrun = \"x\"\n{extra}");
        assert!(bad(&one("kind = \"daemon\"")).contains("kind"));
        assert!(bad(&one("cwd = \"../x\"")).contains("cwd"));
        assert!(bad(&one("cwd = \"/etc\"")).contains("cwd"));
        assert!(bad(&one("env = { TURNOUT_X = \"1\" }")).contains("TURNOUT_X"));
        assert!(bad(&one("env = { \"A-B\" = \"1\" }")).contains("A-B"));
        assert!(bad(&one("port = 0")).contains("port"));
        assert!(bad(&one("color = 1")).contains("color"));
        assert!(bad("[[commands]]\nname = \"a b\"\nrun = \"x\"").contains("a b"));
        assert!(bad("[[commands]]\nname = \"a\"\nrun = \" \"").contains("empty"));
        let twice = format!("{0}\n{0}", one(""));
        assert!(bad(&twice).contains("two commands"));
    }

    #[test]
    fn parses_sandbox_config_and_validates() {
        let c = RepoConfig::from_toml_str(
            r##"
[sandbox]
image = "ghcr.io/acme/dev:latest"
vm = true
cpus = 4
memory = "8GiB"

[sandbox.incus]
image = "images:fedora/45/cloud"
disk_size = "40GiB"
storage_pool = "zfs-fast"
cloud_init = "#cloud-config\npackages: [ripgrep]\n"
config = { "security.nesting" = "true" }

[sandbox.oci]
runtime = "krun"
network = "dev-net"

[sandbox.tart]
image = "ghcr.io/cirruslabs/macos-sequoia-xcode:latest"
cpus = 6
mem_mib = 8192
"##,
        )
        .unwrap();
        assert_eq!(c.sandbox.image.as_deref(), Some("ghcr.io/acme/dev:latest"));
        assert_eq!(c.sandbox.cpus, Some(4));
        assert_eq!(c.sandbox.incus.disk_size.as_deref(), Some("40GiB"));
        assert_eq!(c.sandbox.incus.storage_pool.as_deref(), Some("zfs-fast"));
        assert_eq!(c.sandbox.oci.runtime.as_deref(), Some("krun"));
        assert_eq!(c.sandbox.tart.cpus, Some(6));
        assert!(
            RepoConfig::from_toml_str(
                "[sandbox.incus]\nconfig = { \"user.turnout.node_id\" = \"x\" }"
            )
            .is_err()
        );
        assert!(RepoConfig::from_toml_str("[sandbox.oci]\nnetwork = \"host\"").is_err());
        assert!(RepoConfig::from_toml_str("[sandbox]\nmemory = \"nope\"").is_err());
    }
}
