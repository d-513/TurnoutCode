//! `turnoutd` configuration: built-in default < `node.toml` < `TURNOUT_*` < flags < `settings.json`
//! (what the app and `turnoutd join` saved). Each field's name is its file key; env and flag are
//! derived from it (`turnout_protocol::layered`). Options without a flag ([`EXTRA`]) are read with
//! [`var`]. Keep in sync with `docs/CONFIG.md`, `.env.example` and `nix/daemon-options.nix`.

use clap::{CommandFactory, FromArgMatches};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use turnout_protocol::layered::{self, Lookup, parse_switch};
use turnout_protocol::model::IsolationTier;

/// File name of the node's config file in its config dir.
pub const FILE: &str = "node.toml";

/// Options read where they are used ([`var`]), from `TURNOUT_<NAME>` or `node.toml`, without a
/// flag. A name ending in `_` is a family (`harness_cmd_codex`, `lsp_cmd_rust`).
pub const EXTRA: &[&str] = &[
    "fc_kernel",
    "fc_rootfs",
    "fc_bin",
    "fc_jailer",
    "fc_use_jailer",
    "fc_uid",
    "fc_gid",
    "fc_chroot_base",
    "fc_vcpus",
    "fc_mem_mib",
    "oci_runtime",
    "oci_image",
    "oci_cpus",
    "oci_mem_mib",
    "oci_network",
    "lsp_idle_secs",
    "lsp_path",
    "desktop",
    "desktop_tools",
    "tart_bin",
    "tart_image",
    "tart_cpus",
    "tart_mem_mib",
    "tart_ssh_user",
    "tart_ssh_password",
    "tart_ssh_key",
    "hub_ca_cert",
    "harness_cmd_",
    "lsp_cmd_",
];

/// Only the environment or a flag can set these (they say where the file is).
const NOT_IN_FILE: &[&str] = &["home", "node_config"];

static FILE_VALUES: OnceLock<Lookup> = OnceLock::new();

/// Option `name` of [`EXTRA`]: a non-empty `TURNOUT_<NAME>`, else `node.toml`'s value.
pub fn var(name: &str) -> Option<String> {
    match FILE_VALUES.get() {
        Some(l) => l.get(name),
        None => Lookup::default().get(name),
    }
}

/// [`var`] by the variable's name (`TURNOUT_FC_KERNEL` -> `fc_kernel`).
pub fn var_by_env(env: &str) -> Option<String> {
    var(&env.strip_prefix(layered::ENV_PREFIX)?.to_ascii_lowercase())
}

#[derive(Clone, Debug, clap::Parser)]
#[command(
    name = "turnoutd",
    version,
    about = "Turnout Code node daemon (runner + sandbox executor + route)"
)]
pub struct DaemonConfig {
    /// Keep settings, state and socket together in this one directory. Unset = the XDG base
    /// directories, see `config_dir`, `state_dir` and `runtime_dir`.
    #[arg(long, env = "TURNOUT_HOME")]
    pub home: Option<PathBuf>,

    /// The config file (TOML, keys = these options' names). Default `<config_dir>/node.toml`,
    /// which may be missing; a file named here must exist.
    #[arg(long, env = "TURNOUT_NODE_CONFIG")]
    pub node_config: Option<PathBuf>,

    /// Directory of `daemon.sock`. System services set `/run/turnout` (FHS).
    #[arg(long, env = "TURNOUT_RUNTIME_DIR")]
    pub runtime_dir: Option<PathBuf>,

    /// Hub iroh EndpointId to dial.
    #[arg(long, env = "TURNOUT_HUB_ENDPOINT_ID")]
    pub hub_endpoint_id: Option<String>,

    /// Read the Hub EndpointId from a file (dev: `.dev/hub/hub.endpoint`).
    #[arg(long, env = "TURNOUT_HUB_ENDPOINT_FILE")]
    pub hub_endpoint_file: Option<PathBuf>,

    /// One-time join token (first connection only; injected via MMDS/cloud-init on VMs).
    #[arg(long, env = "TURNOUT_JOIN_TOKEN", hide_env_values = true)]
    pub join_token: Option<String>,

    /// Hub HTTP base URL (e.g. `http://127.0.0.1:7878`). Used to discover the Hub
    /// EndpointId (`GET /api/v1/health`) when no id/file is configured, and for auto-enroll.
    #[arg(long, env = "TURNOUT_HUB_URL")]
    pub hub_url: Option<String>,

    /// Hub API token. Only used for **auto-enroll**: when this node has never joined and no
    /// `--join-token` is given, mint a one-time join token via `POST /api/v1/nodes/join-tokens`.
    /// Never sent over iroh, never persisted.
    #[arg(long, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,

    /// Display name (default: hostname).
    #[arg(long, env = "TURNOUT_NODE_NAME")]
    pub node_name: Option<String>,

    /// `host` for persistent machines, `sandboxed` inside sandboxes.
    #[arg(long, env = "TURNOUT_ISOLATION_TIER", default_value = "host", value_parser = parse_tier)]
    pub isolation_tier: IsolationTier,

    /// Run chats on this node (off: it may still run sandboxes or be a route).
    #[arg(long, env = "TURNOUT_RUN_CHATS", value_parser = parse_switch, action = clap::ArgAction::Set,
          default_value = "on", num_args = 0..=1, default_missing_value = "on")]
    pub run_chats: bool,

    /// Run built-in sandboxes here (Firecracker, Podman/Docker). Always off inside sandboxes. A
    /// computer is a route to Incus or Docker/Podman for the Hub either way.
    #[arg(long, env = "TURNOUT_HOST_SANDBOXES", value_parser = parse_switch, action = clap::ArgAction::Set,
          default_value = "on", num_args = 0..=1, default_missing_value = "on")]
    pub host_sandboxes: bool,

    /// Anchor repos root on persistent hosts: anchors `~/code/<repo>`, agent worktrees in
    /// sibling `~/code/<repo>-turnout/<branch-slug>`.
    #[arg(long, env = "TURNOUT_CODE_ROOT", default_value_os_t = default_code_root())]
    pub code_root: PathBuf,

    /// Optional root for agent worktrees: `<worktree_root>/<repo>/<branch-slug>`. Unset =
    /// sibling `<code_root>/<repo>-turnout/<branch-slug>`.
    #[arg(long, env = "TURNOUT_WORKTREE_ROOT")]
    pub worktree_root: Option<PathBuf>,

    /// The browser for agents' `browser_*` tools. Unset = the first of `chrome-headless-shell`,
    /// `chromium`, `google-chrome-stable` on `PATH`.
    #[arg(long, env = "TURNOUT_BROWSER_PATH")]
    pub browser_path: Option<PathBuf>,

    /// Linux: every chat that starts gets a network of its own (its own loopback, the internet
    /// through pasta), so ports it hard-codes don't collide with other chats'. Needs bwrap,
    /// pasta and nsenter on `PATH` (`runner/netns.rs`).
    #[arg(long, env = "TURNOUT_ISOLATE_NETWORK", value_parser = parse_switch, action = clap::ArgAction::Set,
          default_value = "off", num_args = 0..=1, default_missing_value = "on")]
    pub isolate_network: bool,

    /// PTY scrollback ring buffer size in bytes (replayed when a terminal re-attaches).
    #[arg(long, env = "TURNOUT_PTY_RING_BYTES", default_value_t = 64 * 1024)]
    pub pty_ring_bytes: usize,

    /// Debounce window for filesystem-triggered CAS snapshots, in milliseconds.
    #[arg(long, env = "TURNOUT_CAS_DEBOUNCE_MS", default_value_t = 2000)]
    pub cas_debounce_ms: u64,

    /// Control-channel heartbeat interval, in seconds.
    #[arg(long, env = "TURNOUT_HEARTBEAT_SECS", default_value_t = 15)]
    pub heartbeat_secs: u64,

    /// Max reconnect backoff, in seconds (exponential from 1s).
    #[arg(long, env = "TURNOUT_RECONNECT_MAX_SECS", default_value_t = 60)]
    pub reconnect_max_secs: u64,

    /// Env/CLI values before `<config_dir>/settings.json` was overlaid (see
    /// [`DaemonConfig::with_saved_settings`]); clearing an override restores these.
    #[arg(skip)]
    pub settings_base: Option<SettingsBase>,
}

fn parse_tier(s: &str) -> Result<IsolationTier, String> {
    s.parse()
        .map_err(|e: turnout_protocol::model::ParseEnumError| e.to_string())
}

use layered::home_dir;

/// Our directories under the XDG base directories, on every OS.
#[derive(Debug, PartialEq)]
struct XdgDirs {
    config: PathBuf,
    state: PathBuf,
    /// `None` without a usable `XDG_RUNTIME_DIR` (macOS, cron, some `su` sessions).
    runtime: Option<PathBuf>,
}

impl XdgDirs {
    fn from_env() -> Self {
        let mut dirs = Self::new(&home_dir(), |k| std::env::var_os(k));
        dirs.runtime = dirs
            .runtime
            .filter(|p| p.parent().is_some_and(Path::is_dir));
        dirs
    }

    fn new(home: &Path, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        // The spec says to ignore relative paths; that covers empty values too.
        let base = |k: &str| var(k).map(PathBuf::from).filter(|p| p.is_absolute());
        let or = |k: &str, default: &str| base(k).unwrap_or_else(|| home.join(default));
        Self {
            config: or("XDG_CONFIG_HOME", ".config").join(APP_DIR),
            state: or("XDG_STATE_HOME", ".local/state").join(APP_DIR),
            runtime: base("XDG_RUNTIME_DIR").map(|p| p.join(APP_DIR)),
        }
    }
}

/// Create `dir` and its missing parents, readable only by us.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn default_code_root() -> PathBuf {
    home_dir().join("code")
}

/// Make `p` absolute against `base` and lexically drop `.` / `..` components.
///
/// Every path handed to `git -C <dir>` must be absolute: a relative destination (e.g.
/// `TURNOUT_CODE_ROOT=.dev/code`) would otherwise be resolved against `<dir>` and
/// double-nest (`.dev/code/.dev/code/<repo>`).
pub fn absolutize(base: &Path, p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(c);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The folder relative paths resolve against: the loaded `.env`'s, else the current directory.
pub fn env_base(dotenv_path: Option<&Path>) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    dotenv_path
        .and_then(Path::parent)
        .map(|p| absolutize(&cwd, p))
        .unwrap_or(cwd)
}

impl DaemonConfig {
    /// Resolve relative `home`, `code_root` and `hub_endpoint_file` against `base`
    /// (the directory of the loaded `.env`, else the current directory). Call once
    /// right after parsing.
    pub fn resolve_paths(mut self, base: &Path) -> Self {
        let base = absolutize(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            base,
        );
        self.home = self.home.take().map(|p| absolutize(&base, &p));
        self.runtime_dir = self.runtime_dir.take().map(|p| absolutize(&base, &p));
        self.code_root = absolutize(&base, &self.code_root);
        self.worktree_root = self.worktree_root.take().map(|p| absolutize(&base, &p));
        self.node_config = self.node_config.take().map(|p| absolutize(&base, &p));
        self.browser_path = self.browser_path.take().map(|p| absolutize(&base, &p));
        self.hub_endpoint_file = self.hub_endpoint_file.take().map(|p| absolutize(&base, &p));
        self
    }

    /// `node.toml` (`--node-config`, else in the config dir). `args` (program name first) only say
    /// where it is (`--home`, `--node-config`); relative paths resolve against `base`. Keeps the
    /// file for [`var`].
    pub fn read_file(args: &[OsString], base: &Path) -> Result<toml::Table, clap::Error> {
        let at =
            |id: &str| layered::pre_scan(Self::command(), args, id).map(|p| absolutize(base, &p));
        let named = at("node_config");
        let path = named.clone().unwrap_or_else(|| {
            at("home")
                .unwrap_or_else(|| XdgDirs::from_env().config)
                .join(FILE)
        });
        let file = layered::read_file(&path, named.is_some())
            .map_err(|e| Self::command().error(clap::error::ErrorKind::InvalidValue, e))?;
        // Unknown keys are an error here already, before anything reads the file.
        layered::apply_file(Self::command(), &file, EXTRA, NOT_IN_FILE).map_err(|e| {
            Self::command().error(
                clap::error::ErrorKind::InvalidValue,
                format!("{}: {e}", path.display()),
            )
        })?;
        let _ = FILE_VALUES.set(Lookup::new(file.clone()));
        Ok(file)
    }

    /// `cmd` (`run`'s arguments) with `file`'s values as defaults, so env and flags still win.
    pub fn with_file(cmd: clap::Command, file: &toml::Table) -> clap::Command {
        layered::apply_file(cmd.clone(), file, EXTRA, NOT_IN_FILE).unwrap_or(cmd)
    }

    /// `node.toml`, environment and `args`, relative paths resolved against `base`.
    pub fn load(args: &[OsString], base: &Path) -> Result<Self, clap::Error> {
        let cmd = Self::with_file(Self::command(), &Self::read_file(args, base)?);
        Ok(Self::from_arg_matches(&cmd.try_get_matches_from(args)?)?.resolve_paths(base))
    }

    /// `node.toml` and environment (relative paths against the `.env` dir) with
    /// `<config_dir>/settings.json` overlaid: `join`, `status`, `leave` and the desktop app. A
    /// broken `node.toml` is logged and left out, so they still work.
    pub fn from_env(dotenv_path: Option<&Path>) -> Self {
        use clap::Parser;
        let base = env_base(dotenv_path);
        Self::load(&["turnoutd".into()], &base)
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, "ignoring node.toml");
                eprintln!("turnoutd: ignoring node.toml: {e}");
                Self::parse_from(["turnoutd"]).resolve_paths(&base)
            })
            .with_saved_settings()
    }

    /// Overlay saved in-app settings (`<config_dir>/settings.json`) onto this config. Idempotent:
    /// the pre-overlay env/CLI values are kept in [`Self::settings_base`]. A missing file
    /// is fine; an unreadable one is logged and ignored.
    pub fn with_saved_settings(mut self) -> Self {
        let saved = match SavedSettings::load(&self.config_dir()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, path = %self.settings_path().display(),
                    "ignoring unreadable settings.json");
                SavedSettings::default()
            }
        };
        self.apply_saved(&saved);
        self
    }

    fn apply_saved(&mut self, saved: &SavedSettings) {
        let base = self
            .settings_base
            .get_or_insert_with(|| SettingsBase {
                node_name: self.node_name.clone(),
                code_root: self.code_root.clone(),
                worktree_root: self.worktree_root.clone(),
                hub_url: self.hub_url.clone(),
                browser_path: self.browser_path.clone(),
                isolate_network: self.isolate_network,
                cas_debounce_ms: self.cas_debounce_ms,
                run_chats: self.run_chats,
                host_sandboxes: self.host_sandboxes,
            })
            .clone();
        self.node_name = saved.node_name.clone().or(base.node_name);
        self.code_root = saved
            .code_root
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or(base.code_root);
        self.worktree_root = saved
            .worktree_root
            .as_deref()
            .map(PathBuf::from)
            .or(base.worktree_root);
        self.hub_url = saved.hub_url.clone().or(base.hub_url);
        self.browser_path = saved
            .browser_path
            .as_deref()
            .map(PathBuf::from)
            .or(base.browser_path);
        self.cas_debounce_ms = saved.cas_debounce_ms.unwrap_or(base.cas_debounce_ms);
        self.isolate_network = saved.isolate_network.unwrap_or(base.isolate_network);
        (self.run_chats, self.host_sandboxes) = if self.isolation_tier == IsolationTier::Sandboxed {
            // A sandbox exists to run chats, whatever its flags or settings say.
            (true, false)
        } else {
            (
                saved.run_chats.unwrap_or(base.run_chats),
                saved.host_sandboxes.unwrap_or(base.host_sandboxes),
            )
        };
    }

    /// What the user chose: `settings.json`. `$XDG_CONFIG_HOME/turnout` (`~/.config/turnout`).
    pub fn config_dir(&self) -> PathBuf {
        self.home
            .clone()
            .unwrap_or_else(|| XdgDirs::from_env().config)
    }

    /// What belongs to this computer and must survive restarts: node identity, local
    /// database, blobs not uploaded yet. `$XDG_STATE_HOME/turnout` (`~/.local/state/turnout`).
    pub fn state_dir(&self) -> PathBuf {
        self.home
            .clone()
            .unwrap_or_else(|| XdgDirs::from_env().state)
    }

    /// `daemon.sock`: `TURNOUT_RUNTIME_DIR`, `TURNOUT_HOME`, `$XDG_RUNTIME_DIR/turnout`, else
    /// the state dir.
    pub fn runtime_dir(&self) -> PathBuf {
        self.runtime_dir
            .clone()
            .or_else(|| self.home.clone())
            .or_else(|| XdgDirs::from_env().runtime)
            .unwrap_or_else(|| self.state_dir())
    }

    /// `<config_dir>/settings.json` (in-app Local Daemon settings).
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir().join(SETTINGS_FILE)
    }

    pub fn node_key_path(&self) -> PathBuf {
        self.state_dir().join("node.key")
    }
    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir().join("daemon.sock")
    }
    pub fn local_cache_path(&self) -> PathBuf {
        self.state_dir().join("local_cache.db")
    }
    pub fn blob_dir(&self) -> PathBuf {
        self.state_dir().join("blobs")
    }
    /// Root for materialized harness profiles when no RAM-backed tmpfs is available.
    pub fn profiles_dir(&self) -> PathBuf {
        self.state_dir().join("profiles")
    }

    /// Direct-address hints written by a local Hub next to its endpoint file
    /// (`hub.endpoint` -> `hub.addrs`, one `SocketAddr` per line).
    pub fn hub_addrs_file(&self) -> Option<PathBuf> {
        self.hub_endpoint_file
            .as_ref()
            .map(|p| p.with_file_name("hub.addrs"))
    }

    /// Hub URL + API token, if auto-enroll is possible.
    pub fn auto_enroll(&self) -> Option<(&str, &str)> {
        let url = self
            .hub_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let tok = self
            .api_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((url, tok))
    }

    /// Configured one-time join token (empty string = unset).
    pub fn configured_join_token(&self) -> Option<&str> {
        self.join_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Hub EndpointId: `--hub-endpoint-id` wins, else the contents of `--hub-endpoint-file`.
    pub async fn resolve_hub_endpoint(&self) -> anyhow::Result<Option<String>> {
        if let Some(h) = self
            .hub_endpoint_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(Some(h.to_owned()));
        }
        if let Some(path) = &self.hub_endpoint_file {
            match tokio::fs::read_to_string(path).await {
                Ok(s) if !s.trim().is_empty() => return Ok(Some(s.trim().to_owned())),
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(None)
    }

    /// Display name: `node_name` or the hostname.
    pub fn display_name(&self) -> String {
        if let Some(n) = self.node_name.as_deref().filter(|s| !s.is_empty()) {
            return n.to_owned();
        }
        std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::process::Command::new("hostname")
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "turnout-node".to_owned())
    }

    /// Config with everything in `home` and defaults (tests, embedding).
    pub fn for_home(home: impl Into<PathBuf>) -> Self {
        use clap::Parser;
        let mut cfg = Self::parse_from(["turnoutd"]);
        cfg.home = Some(home.into());
        cfg.runtime_dir = None;
        cfg
    }
}

// ---------------------------------------------------------------------------------------
// In-app Local Daemon settings (`<config_dir>/settings.json`)
// ---------------------------------------------------------------------------------------

use layered::APP_DIR;

/// File name of the persisted in-app settings inside the config dir.
pub const SETTINGS_FILE: &str = "settings.json";

const MIN_DEBOUNCE_MS: u64 = 50;
const MAX_DEBOUNCE_MS: u64 = 600_000;

/// Env/CLI values captured before the `settings.json` overlay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsBase {
    pub node_name: Option<String>,
    pub code_root: PathBuf,
    pub worktree_root: Option<PathBuf>,
    pub hub_url: Option<String>,
    pub browser_path: Option<PathBuf>,
    pub isolate_network: bool,
    pub cas_debounce_ms: u64,
    pub run_chats: bool,
    pub host_sandboxes: bool,
}

/// Overrides persisted in `<config_dir>/settings.json`. `None` = use env/CLI/default.
/// Paths are stored absolute (`~` already expanded).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cas_debounce_ms: Option<u64>,
    /// The browser for agents (overrides `TURNOUT_BROWSER_PATH`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_path: Option<String>,
    /// Runner role: chats run on this node (overrides `TURNOUT_RUN_CHATS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_chats: Option<bool>,
    /// Executor role: this node runs sandboxes (overrides `TURNOUT_HOST_SANDBOXES`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_sandboxes: Option<bool>,
    /// Each chat gets a network of its own (overrides `TURNOUT_ISOLATE_NETWORK`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolate_network: Option<bool>,
}

impl SavedSettings {
    /// Load `<config_dir>/settings.json`; a missing file yields the default (no overrides).
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join(SETTINGS_FILE);
        match std::fs::read_to_string(&path) {
            Ok(s) if s.trim().is_empty() => Ok(Self::default()),
            Ok(s) => {
                Ok(serde_json::from_str(&s)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(anyhow::anyhow!("{}: {e}", path.display())),
        }
    }

    /// Atomically write `<config_dir>/settings.json` (mode `0600`).
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        create_private_dir(dir)?;
        let path = dir.join(SETTINGS_FILE);
        let tmp = dir.join(format!(".{SETTINGS_FILE}.tmp"));
        let mut body = serde_json::to_string_pretty(self)?;
        body.push('\n');
        std::fs::write(&tmp, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// Effective Local Daemon settings as shown in the in-app Settings page
/// (IPC `get_settings` / `update_settings`, Tauri `get_local_settings`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalSettings {
    /// Display name sent to the Hub (override, `TURNOUT_NODE_NAME`, or hostname).
    pub node_name: String,
    /// Absolute anchor-checkout root (`<code_root>/<repo>`).
    pub code_root: String,
    /// Absolute custom worktree root, `None` = sibling `<code_root>/<repo>-turnout/`.
    pub worktree_root: Option<String>,
    /// Human-readable worktree path pattern, e.g. `/Users/me/code/<repo>-turnout/<branch>`.
    pub worktree_pattern: String,
    pub hub_url: Option<String>,
    pub cas_debounce_ms: u64,
    /// The configured browser for agents (settings or `TURNOUT_BROWSER_PATH`), `None` = look on `PATH`.
    pub browser_path: Option<String>,
    /// The browser agents get, as found now (`None`: no browser tools on this node).
    pub browser: Option<String>,
    /// Isolated virtual screen availability on this computer (Linux Sway, macOS Tart VM, or why
    /// unavailable).
    pub desktop: crate::runner::desktop::DesktopStatusInfo,
    /// Runner role: chats run on this node.
    pub run_chats: bool,
    /// Executor role: this node runs sandboxes (Firecracker).
    pub host_sandboxes: bool,
    /// Chats that start from now on get a network of their own (Linux).
    pub isolate_network: bool,
    /// Why chats can't get a network of their own here (not Linux, a tool missing), `None`
    /// when they can.
    pub isolate_network_unavailable: Option<String>,
    /// Node identity, local database and blobs (read-only).
    pub state_dir: String,
    /// `<config_dir>/settings.json` (read-only).
    pub settings_path: String,
    /// Raw overrides stored in `settings.json` (which fields the user changed).
    pub saved: SavedSettings,
    /// Saved values differ from what the running daemon booted with for fields that only
    /// apply on restart (`node_name`, `hub_url`, `cas_debounce_ms`, the two roles).
    pub restart_required: bool,
}

/// Partial update for [`LocalSettings`]. Omitted / `null` fields are unchanged; an empty
/// string clears the override (back to env / default). Paths accept `~`, `~/…` and must
/// otherwise be absolute; missing directories are created.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    /// `0` clears the override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cas_debounce_ms: Option<u64>,
    /// A Chrome or Chromium executable; empty clears the override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_path: Option<String>,
    /// Both may be off: the computer is then only a route for the Hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_chats: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_sandboxes: Option<bool>,
    /// Turning it on is refused where it can't work (see [`LocalSettings::isolate_network_unavailable`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolate_network: Option<bool>,
}

/// Expand a leading `~` / `~/` to `$HOME`. Other inputs are returned unchanged.
pub fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        return home_dir();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home_dir().join(rest.trim_start_matches('/'));
    }
    PathBuf::from(input)
}

/// Normalize a user-entered directory path: trim, expand `~`, require an absolute path,
/// drop `.` / `..` lexically and trailing slashes.
pub fn normalize_user_path(input: &str) -> anyhow::Result<PathBuf> {
    let s = input.trim();
    anyhow::ensure!(!s.is_empty(), "path is empty");
    let p = expand_tilde(s);
    anyhow::ensure!(
        p.is_absolute(),
        "path must be absolute or start with ~ (got {s:?})"
    );
    Ok(absolutize(Path::new("/"), &p))
}

/// Validate (and create if missing) a directory setting.
fn ensure_dir_setting(field: &str, input: &str) -> anyhow::Result<PathBuf> {
    let p = normalize_user_path(input).map_err(|e| anyhow::anyhow!("{field}: {e}"))?;
    if p.exists() {
        anyhow::ensure!(p.is_dir(), "{field}: {} is not a directory", p.display());
    } else {
        std::fs::create_dir_all(&p)
            .map_err(|e| anyhow::anyhow!("{field}: cannot create {}: {e}", p.display()))?;
    }
    Ok(p)
}

fn path_string(p: &Path) -> String {
    p.display().to_string()
}

impl LocalSettingsPatch {
    /// Validate this patch and apply it to `saved`.
    pub fn apply_to(&self, saved: &mut SavedSettings) -> anyhow::Result<()> {
        if let Some(name) = &self.node_name {
            let n = name.trim();
            anyhow::ensure!(n.chars().count() <= 64, "node_name: at most 64 characters");
            anyhow::ensure!(
                !n.chars().any(char::is_control),
                "node_name: control characters are not allowed"
            );
            saved.node_name = (!n.is_empty()).then(|| n.to_owned());
        }
        if let Some(root) = &self.code_root {
            saved.code_root = if root.trim().is_empty() {
                None
            } else {
                Some(path_string(&ensure_dir_setting("code_root", root)?))
            };
        }
        if let Some(root) = &self.worktree_root {
            saved.worktree_root = if root.trim().is_empty() {
                None
            } else {
                Some(path_string(&ensure_dir_setting("worktree_root", root)?))
            };
        }
        if let Some(url) = &self.hub_url {
            let u = url.trim().trim_end_matches('/');
            if u.is_empty() {
                saved.hub_url = None;
            } else {
                let parsed = reqwest::Url::parse(u)
                    .map_err(|e| anyhow::anyhow!("hub_url: invalid URL {u:?}: {e}"))?;
                anyhow::ensure!(
                    matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some(),
                    "hub_url: must be an http:// or https:// URL"
                );
                saved.hub_url = Some(u.to_owned());
            }
        }
        if let Some(ms) = self.cas_debounce_ms {
            saved.cas_debounce_ms = if ms == 0 {
                None
            } else {
                anyhow::ensure!(
                    (MIN_DEBOUNCE_MS..=MAX_DEBOUNCE_MS).contains(&ms),
                    "cas_debounce_ms: must be between {MIN_DEBOUNCE_MS} and {MAX_DEBOUNCE_MS}"
                );
                Some(ms)
            };
        }
        if let Some(b) = &self.browser_path {
            saved.browser_path = if b.trim().is_empty() {
                None
            } else {
                let p = normalize_user_path(b).map_err(|e| anyhow::anyhow!("browser_path: {e}"))?;
                anyhow::ensure!(p.is_file(), "browser_path: {} is not a file", p.display());
                Some(path_string(&p))
            };
        }
        saved.run_chats = self.run_chats.or(saved.run_chats);
        saved.host_sandboxes = self.host_sandboxes.or(saved.host_sandboxes);
        if self.isolate_network == Some(true)
            && let Some(why) = crate::runner::netns::unavailable()
        {
            anyhow::bail!("isolate_network: {why}");
        }
        saved.isolate_network = self.isolate_network.or(saved.isolate_network);
        Ok(())
    }
}

/// Fields that only take effect when the daemon restarts.
#[derive(Clone, Debug, PartialEq)]
struct RestartFields {
    name: String,
    hub_url: Option<String>,
    cas_debounce_ms: u64,
    run_chats: bool,
    host_sandboxes: bool,
}

impl RestartFields {
    fn of(cfg: &DaemonConfig, name: String) -> Self {
        Self {
            name,
            hub_url: cfg.hub_url.clone(),
            cas_debounce_ms: cfg.cas_debounce_ms,
            run_chats: cfg.run_chats,
            host_sandboxes: cfg.host_sandboxes,
        }
    }
}

type ApplyHook = Box<dyn Fn(&DaemonConfig) + Send + Sync>;

struct StoreInner {
    cfg: DaemonConfig,
    saved: SavedSettings,
}

/// Reads / validates / persists [`LocalSettings`] for one config dir.
///
/// * In the daemon (`running = true`), `update` also calls the apply hook so safe fields
///   (`code_root`, `worktree_root`) take effect for new workspaces immediately, and
///   `restart_required` compares against the values the daemon booted with.
/// * Without a daemon (Desktop fallback, `running = false`) it only edits the file.
pub struct SettingsStore {
    inner: Mutex<StoreInner>,
    booted: Option<RestartFields>,
    on_apply: Mutex<Option<ApplyHook>>,
}

impl SettingsStore {
    /// `cfg` may or may not already have `settings.json` overlaid (overlay is idempotent).
    pub fn new(cfg: &DaemonConfig, running: bool) -> Self {
        let cfg = cfg.clone().with_saved_settings();
        let saved = SavedSettings::load(&cfg.config_dir()).unwrap_or_default();
        let booted = running.then(|| RestartFields::of(&cfg, cfg.display_name()));
        Self {
            inner: Mutex::new(StoreInner { cfg, saved }),
            booted,
            on_apply: Mutex::new(None),
        }
    }

    /// Called with the new effective config after every successful `update`.
    pub fn set_on_apply(&self, hook: impl Fn(&DaemonConfig) + Send + Sync + 'static) {
        *self.on_apply.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    /// Current effective config.
    pub fn config(&self) -> DaemonConfig {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cfg
            .clone()
    }

    pub fn get(&self) -> LocalSettings {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.view(&g.cfg, &g.saved)
    }

    /// Validate + persist `patch`, update the in-memory config, run the apply hook.
    pub fn update(&self, patch: &LocalSettingsPatch) -> anyhow::Result<LocalSettings> {
        let (cfg, view) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // Start from the file so edits from another process aren't lost.
            let mut saved =
                SavedSettings::load(&g.cfg.config_dir()).unwrap_or_else(|_| g.saved.clone());
            patch.apply_to(&mut saved)?;
            if let Some(base) = &g.cfg.settings_base {
                // A switch has no "clear": putting it back where env/CLI has it drops the override.
                saved.run_chats = saved.run_chats.filter(|on| *on != base.run_chats);
                saved.host_sandboxes = saved.host_sandboxes.filter(|on| *on != base.host_sandboxes);
                saved.isolate_network = saved
                    .isolate_network
                    .filter(|on| *on != base.isolate_network);
            }
            let mut cfg = g.cfg.clone();
            cfg.apply_saved(&saved);
            saved.save(&cfg.config_dir())?;
            g.cfg = cfg;
            g.saved = saved;
            (g.cfg.clone(), self.view(&g.cfg, &g.saved))
        };
        if let Some(hook) = self
            .on_apply
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            hook(&cfg);
        }
        Ok(view)
    }

    fn view(&self, cfg: &DaemonConfig, saved: &SavedSettings) -> LocalSettings {
        let node_name = cfg.display_name();
        let restart_required = self
            .booted
            .as_ref()
            .is_some_and(|b| *b != RestartFields::of(cfg, node_name.clone()));
        let worktree_pattern = match &cfg.worktree_root {
            Some(wt) => format!("{}/<repo>/<branch>", wt.display()),
            None => format!("{}/<repo>-turnout/<branch>", cfg.code_root.display()),
        };
        LocalSettings {
            node_name,
            code_root: path_string(&cfg.code_root),
            worktree_root: cfg.worktree_root.as_deref().map(path_string),
            worktree_pattern,
            hub_url: cfg.hub_url.clone(),
            cas_debounce_ms: cfg.cas_debounce_ms,
            browser_path: cfg.browser_path.as_deref().map(path_string),
            browser: crate::runner::browser::find(cfg.browser_path.as_deref())
                .as_deref()
                .map(path_string),
            desktop: crate::runner::desktop::desktop_status(),
            run_chats: cfg.run_chats,
            host_sandboxes: cfg.host_sandboxes,
            isolate_network: cfg.isolate_network,
            isolate_network_unavailable: crate::runner::netns::unavailable(),
            state_dir: path_string(&cfg.state_dir()),
            settings_path: path_string(&cfg.settings_path()),
            saved: saved.clone(),
            restart_required,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn absolutize_is_lexical_and_idempotent() {
        let base = Path::new("/repo");
        assert_eq!(
            absolutize(base, Path::new(".dev/code")),
            PathBuf::from("/repo/.dev/code")
        );
        assert_eq!(
            absolutize(base, Path::new("./a/../b")),
            PathBuf::from("/repo/b")
        );
        assert_eq!(
            absolutize(base, Path::new("/abs/x")),
            PathBuf::from("/abs/x")
        );
        let once = absolutize(base, Path::new(".dev/code"));
        assert_eq!(absolutize(Path::new("/elsewhere"), &once), once);
    }

    #[test]
    fn relative_env_paths_resolve_against_env_dir() {
        let cfg = DaemonConfig::parse_from([
            "turnoutd",
            "--home",
            ".dev/daemon",
            "--code-root",
            ".dev/code",
            "--hub-endpoint-file",
            ".dev/hub/hub.endpoint",
        ])
        .resolve_paths(Path::new("/repo"));
        assert_eq!(cfg.home, Some(PathBuf::from("/repo/.dev/daemon")));
        assert_eq!(cfg.code_root, PathBuf::from("/repo/.dev/code"));
        assert_eq!(
            cfg.hub_endpoint_file,
            Some(PathBuf::from("/repo/.dev/hub/hub.endpoint"))
        );
    }

    #[test]
    fn xdg_dirs() {
        let home = Path::new("/home/u");
        let dirs = XdgDirs::new(home, |_| None);
        assert_eq!(dirs.config, Path::new("/home/u/.config/turnout"));
        assert_eq!(dirs.state, Path::new("/home/u/.local/state/turnout"));
        assert_eq!(dirs.runtime, None);

        let set = XdgDirs::new(home, |k| Some(format!("/x/{k}").into()));
        assert_eq!(set.config, Path::new("/x/XDG_CONFIG_HOME/turnout"));
        assert_eq!(set.state, Path::new("/x/XDG_STATE_HOME/turnout"));
        assert_eq!(
            set.runtime.as_deref(),
            Some(Path::new("/x/XDG_RUNTIME_DIR/turnout"))
        );
        for ignored in ["", "relative"] {
            assert_eq!(XdgDirs::new(home, |_| Some(ignored.into())), dirs);
        }
    }

    #[test]
    fn home_keeps_everything_together_except_an_explicit_runtime_dir() {
        let mut cfg = DaemonConfig::for_home("/h");
        for p in [cfg.settings_path(), cfg.node_key_path(), cfg.socket_path()] {
            assert_eq!(p.parent(), Some(Path::new("/h")));
        }
        cfg.runtime_dir = Some("/run/turnout".into());
        assert_eq!(cfg.socket_path(), Path::new("/run/turnout/daemon.sock"));
        assert_eq!(cfg.node_key_path(), Path::new("/h/node.key"));
    }

    fn test_cfg(home: &Path) -> DaemonConfig {
        let mut cfg = DaemonConfig::for_home(home);
        cfg.node_name = Some("env-name".into());
        cfg.hub_url = Some("http://env:7878".into());
        cfg.code_root = home.join("env-code");
        cfg.worktree_root = None;
        cfg.cas_debounce_ms = 2000;
        cfg
    }

    #[test]
    fn tilde_expansion_and_path_validation() {
        let home = home_dir();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/code"), home.join("code"));
        assert_eq!(expand_tilde("/abs/~x"), PathBuf::from("/abs/~x"));
        assert_eq!(expand_tilde("~other/x"), PathBuf::from("~other/x"));
        assert_eq!(
            normalize_user_path("  ~/code/./a/../b/ ").unwrap(),
            home.join("code/b")
        );
        assert_eq!(normalize_user_path("/x/y/").unwrap(), PathBuf::from("/x/y"));
        assert!(normalize_user_path("relative/dir").is_err());
        assert!(normalize_user_path("   ").is_err());
    }

    #[test]
    fn settings_json_roundtrip_and_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        // Missing file: no overrides, env values win.
        assert_eq!(
            SavedSettings::load(&home).unwrap(),
            SavedSettings::default()
        );
        let cfg = test_cfg(&home).with_saved_settings();
        assert_eq!(cfg.node_name.as_deref(), Some("env-name"));

        let saved = SavedSettings {
            node_name: Some("laptop".into()),
            code_root: Some(tmp.path().join("c").display().to_string()),
            worktree_root: Some(tmp.path().join("w").display().to_string()),
            hub_url: Some("https://hub.example".into()),
            cas_debounce_ms: Some(500),
            browser_path: Some("/opt/chromium/chrome".into()),
            run_chats: Some(false),
            host_sandboxes: None,
            isolate_network: Some(true),
        };
        saved.save(&home).unwrap();
        assert_eq!(SavedSettings::load(&home).unwrap(), saved);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join(SETTINGS_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let cfg = test_cfg(&home).with_saved_settings();
        assert_eq!(cfg.node_name.as_deref(), Some("laptop"));
        assert_eq!(cfg.code_root, tmp.path().join("c"));
        assert_eq!(cfg.worktree_root, Some(tmp.path().join("w")));
        assert_eq!(cfg.hub_url.as_deref(), Some("https://hub.example"));
        assert_eq!(cfg.cas_debounce_ms, 500);
        assert_eq!(
            cfg.browser_path,
            Some(PathBuf::from("/opt/chromium/chrome"))
        );
        assert!(!cfg.run_chats && cfg.host_sandboxes);
        assert!(cfg.isolate_network);
        // Idempotent; base keeps the env values.
        let again = cfg.clone().with_saved_settings();
        assert_eq!(again.code_root, cfg.code_root);
        assert_eq!(
            again.settings_base.as_ref().unwrap().code_root,
            home.join("env-code")
        );

        // Garbage file is ignored, not fatal.
        std::fs::write(home.join(SETTINGS_FILE), "{not json").unwrap();
        assert!(SavedSettings::load(&home).is_err());
        let cfg = test_cfg(&home).with_saved_settings();
        assert_eq!(cfg.node_name.as_deref(), Some("env-name"));
    }

    #[test]
    fn store_update_validates_persists_and_clears() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let store = SettingsStore::new(&test_cfg(&home), true);
        let applied = std::sync::Arc::new(Mutex::new(None::<(PathBuf, Option<PathBuf>)>));
        {
            let applied = applied.clone();
            store.set_on_apply(move |cfg| {
                *applied.lock().unwrap() = Some((cfg.code_root.clone(), cfg.worktree_root.clone()));
            });
        }
        let before = store.get();
        assert_eq!(before.node_name, "env-name");
        assert!(!before.restart_required);
        assert_eq!(
            before.settings_path,
            home.join(SETTINGS_FILE).display().to_string()
        );
        assert!(
            before
                .worktree_pattern
                .ends_with("env-code/<repo>-turnout/<branch>")
        );

        let wt = tmp.path().join("new/trees");
        let after = store
            .update(&LocalSettingsPatch {
                code_root: Some(format!("{}/./code/", tmp.path().display())),
                worktree_root: Some(wt.display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            after.code_root,
            tmp.path().join("code").display().to_string()
        );
        assert_eq!(after.worktree_root, Some(wt.display().to_string()));
        assert!(wt.is_dir(), "missing worktree root is created");
        // Only live-applied fields changed: no restart needed.
        assert!(!after.restart_required);
        assert_eq!(
            *applied.lock().unwrap(),
            Some((tmp.path().join("code"), Some(wt.clone())))
        );

        let after = store
            .update(&LocalSettingsPatch {
                node_name: Some("  my-mac ".into()),
                hub_url: Some("http://127.0.0.1:7878/".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(after.node_name, "my-mac");
        assert_eq!(after.hub_url.as_deref(), Some("http://127.0.0.1:7878"));
        assert!(after.restart_required);

        // Persisted: a fresh store (e.g. next boot) sees the same values.
        let reloaded = SettingsStore::new(&test_cfg(&home), false).get();
        assert_eq!(reloaded.node_name, "my-mac");
        assert_eq!(reloaded.worktree_root, Some(wt.display().to_string()));
        assert!(!reloaded.restart_required);

        // Invalid input is rejected and nothing is written.
        let file = home.join(SETTINGS_FILE);
        let snapshot = std::fs::read_to_string(&file).unwrap();
        let blocker = tmp.path().join("a-file");
        std::fs::write(&blocker, "x").unwrap();
        for bad in [
            LocalSettingsPatch {
                code_root: Some("rel/path".into()),
                ..Default::default()
            },
            LocalSettingsPatch {
                worktree_root: Some(blocker.display().to_string()),
                ..Default::default()
            },
            LocalSettingsPatch {
                hub_url: Some("ftp://x".into()),
                ..Default::default()
            },
            LocalSettingsPatch {
                cas_debounce_ms: Some(1),
                ..Default::default()
            },
            LocalSettingsPatch {
                node_name: Some("a\nb".into()),
                ..Default::default()
            },
        ] {
            assert!(store.update(&bad).is_err(), "{bad:?}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), snapshot);

        // Empty strings clear overrides back to env values.
        let cleared = store
            .update(&LocalSettingsPatch {
                node_name: Some(String::new()),
                code_root: Some(String::new()),
                worktree_root: Some(String::new()),
                hub_url: Some(String::new()),
                cas_debounce_ms: Some(0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(cleared.node_name, "env-name");
        assert_eq!(
            cleared.code_root,
            home.join("env-code").display().to_string()
        );
        assert_eq!(cleared.worktree_root, None);
        assert_eq!(cleared.hub_url.as_deref(), Some("http://env:7878"));
        assert_eq!(cleared.saved, SavedSettings::default());
        assert!(!cleared.restart_required);
    }

    /// nextest runs each test in its own process; `make` exports `.env`.
    fn without_turnout_env() {
        for (k, _) in std::env::vars_os() {
            if k.to_str()
                .is_some_and(|k| k.starts_with(layered::ENV_PREFIX))
            {
                unsafe { std::env::remove_var(k) };
            }
        }
    }

    #[test]
    fn role_switches() {
        without_turnout_env();
        let cfg = DaemonConfig::parse_from(["turnoutd", "--run-chats", "off"]);
        assert!(!cfg.run_chats && cfg.host_sandboxes);
        let cfg = DaemonConfig::parse_from(["turnoutd", "--host-sandboxes=0"]);
        assert!(cfg.run_chats && !cfg.host_sandboxes);
        let cfg = DaemonConfig::parse_from(["turnoutd", "--isolate-network"]);
        assert!(cfg.isolate_network);
        assert!(!DaemonConfig::parse_from(["turnoutd"]).isolate_network);
    }

    #[test]
    fn names_follow_the_rule() {
        assert_eq!(
            layered::misnamed(&DaemonConfig::command()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn node_toml_sits_below_env_and_flags() {
        without_turnout_env();
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(FILE),
            "node_name = \"from-file\"\ncas_debounce_ms = 300\nrun_chats = false\n\
             code_root = \"code\"\noci_cpus = 3\nharness_cmd_codex = \"x\"\n",
        )
        .unwrap();
        let home = tmp.path().display().to_string();
        let args = |extra: &[&str]| -> Vec<OsString> {
            ["turnoutd", "--home", home.as_str()]
                .iter()
                .chain(extra)
                .map(OsString::from)
                .collect()
        };
        let cfg = DaemonConfig::load(&args(&[]), Path::new("/base")).unwrap();
        assert_eq!(cfg.node_name.as_deref(), Some("from-file"));
        assert_eq!(cfg.cas_debounce_ms, 300);
        assert!(!cfg.run_chats);
        assert_eq!(cfg.code_root, Path::new("/base/code"));
        assert_eq!(var("oci_cpus").as_deref(), Some("3"));
        assert_eq!(
            var_by_env("TURNOUT_HARNESS_CMD_CODEX").as_deref(),
            Some("x")
        );
        let cfg = DaemonConfig::load(
            &args(&["--node-name", "flag", "--run-chats"]),
            Path::new("/b"),
        )
        .unwrap();
        assert_eq!(cfg.node_name.as_deref(), Some("flag"));
        assert!(cfg.run_chats);

        for bad in ["home = \"/x\"", "nope = 1"] {
            std::fs::write(tmp.path().join(FILE), bad).unwrap();
            assert!(
                DaemonConfig::load(&args(&[]), Path::new("/b")).is_err(),
                "{bad}"
            );
        }
        let named: Vec<OsString> = ["turnoutd", "--node-config", "/nonexistent/node.toml"]
            .map(OsString::from)
            .to_vec();
        assert!(DaemonConfig::load(&named, Path::new("/b")).is_err());
    }

    #[test]
    fn isolate_network_is_saved_without_a_restart_where_it_works() {
        use clap::CommandFactory;
        let cmd = DaemonConfig::command();
        let arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "isolate_network")
            .unwrap();
        assert_eq!(
            arg.get_env().and_then(|e| e.to_str()),
            Some("TURNOUT_ISOLATE_NETWORK")
        );
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(&test_cfg(tmp.path()), true);
        let s = store.get();
        assert!(!s.isolate_network);
        assert_eq!(
            s.isolate_network_unavailable,
            crate::runner::netns::unavailable()
        );
        let on = store.update(&LocalSettingsPatch {
            isolate_network: Some(true),
            ..Default::default()
        });
        match crate::runner::netns::unavailable() {
            // Refused, with the reason.
            Some(why) => assert!(on.unwrap_err().to_string().contains(&why)),
            None => {
                let s = on.unwrap();
                assert!(s.isolate_network && !s.restart_required);
                assert_eq!(s.saved.isolate_network, Some(true));
            }
        }
        // Off is always allowed; back where env has it, the override goes.
        let s = store
            .update(&LocalSettingsPatch {
                isolate_network: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(!s.isolate_network);
        assert_eq!(s.saved.isolate_network, None);
    }

    #[test]
    fn roles_are_saved_and_need_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(&test_cfg(tmp.path()), true);
        let set = |run_chats, host_sandboxes| {
            store.update(&LocalSettingsPatch {
                run_chats,
                host_sandboxes,
                ..Default::default()
            })
        };
        let s = store.get();
        assert!(s.run_chats && s.host_sandboxes && !s.restart_required);

        let s = set(Some(false), None).unwrap();
        assert!(!s.run_chats && s.host_sandboxes && s.restart_required);
        assert_eq!(s.saved.run_chats, Some(false));
        let next_boot = test_cfg(tmp.path()).with_saved_settings();
        assert!(!next_boot.run_chats && next_boot.host_sandboxes);

        // Both off: only a route.
        let s = set(None, Some(false)).unwrap();
        assert!(!s.run_chats && !s.host_sandboxes);
        assert_eq!(
            SavedSettings::load(tmp.path()).unwrap().host_sandboxes,
            Some(false)
        );

        // Swapping roles works; going back to the env value drops the override.
        let s = set(Some(true), Some(false)).unwrap();
        assert!(s.run_chats && !s.host_sandboxes);
        let s = set(None, Some(true)).unwrap();
        assert_eq!(s.saved, SavedSettings::default());
        assert!(!s.restart_required);
    }

    #[test]
    fn saved_roles_override_flags_except_in_sandboxes() {
        let tmp = tempfile::tempdir().unwrap();
        SavedSettings {
            run_chats: Some(false),
            host_sandboxes: Some(true),
            ..Default::default()
        }
        .save(tmp.path())
        .unwrap();
        let mut host = test_cfg(tmp.path());
        host.host_sandboxes = false;
        let mut guest = host.clone();
        guest.isolation_tier = IsolationTier::Sandboxed;
        let host = host.with_saved_settings();
        assert!(!host.run_chats && host.host_sandboxes);
        let guest = guest.with_saved_settings();
        assert!(guest.run_chats && !guest.host_sandboxes);
    }

    #[test]
    fn patch_json_shape() {
        let p: LocalSettingsPatch =
            serde_json::from_str(r#"{"worktree_root":"~/trees","hub_url":null}"#).unwrap();
        assert_eq!(p.worktree_root.as_deref(), Some("~/trees"));
        assert_eq!(p.hub_url, None);
        assert_eq!(p.code_root, None);
    }

    #[test]
    fn browser_path_must_be_a_file_and_empty_clears_it() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("chrome");
        std::fs::write(&exe, "").unwrap();
        let mut saved = SavedSettings::default();
        let patch = |p: &str| LocalSettingsPatch {
            browser_path: Some(p.into()),
            ..Default::default()
        };
        patch(&exe.display().to_string())
            .apply_to(&mut saved)
            .unwrap();
        assert_eq!(saved.browser_path, Some(exe.display().to_string()));
        let missing = tmp.path().join("nope").display().to_string();
        assert!(patch(&missing).apply_to(&mut saved).is_err());
        assert!(
            patch(&tmp.path().display().to_string())
                .apply_to(&mut saved)
                .is_err()
        );
        patch("").apply_to(&mut saved).unwrap();
        assert_eq!(saved.browser_path, None);
    }
}
