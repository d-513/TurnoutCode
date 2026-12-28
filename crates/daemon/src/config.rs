//! `turnoutd` configuration: strict precedence **built-in default < `node.toml` < `TURNOUT_*`
//! env < CLI flags**.
//!
//! One config file (`<config_dir>/node.toml`, or `--node-config` / `TURNOUT_NODE_CONFIG`):
//! read at startup and edited by `turnoutd join`, `turnoutd leave --forget`, `Settings → This
//! computer` (local IPC), and remote node configuration (`GET`/`PATCH /api/v1/nodes/{id}/config`
//! over Hub→Daemon RPC). Any option set by a `TURNOUT_*` env var or CLI flag strictly supersedes
//! `node.toml`. Set `allow_ui_config_edit = false` (`TURNOUT_ALLOW_UI_CONFIG_EDIT=off`) to make
//! this node's config read-only from the UI.
//!
//! Each field's name is its file key; env and flag are derived from it (`turnout_protocol::layered`).
//! Options without a flag ([`EXTRA`]) are read with [`var`]. Keep in sync with `docs/CONFIG.md`,
//! `.env.example` and `nix/daemon-options.nix`.

use clap::{CommandFactory, FromArgMatches};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use turnout_protocol::api::{NodeConfigView, UpdateNodeConfigRequest};
use turnout_protocol::layered::{self, APP_DIR, Lookup, home_dir, parse_switch};
use turnout_protocol::model::IsolationTier;

/// File name of the node's config file in its config dir.
pub const FILE: &str = "node.toml";

/// Options read where they are used ([`var`]), from `TURNOUT_<NAME>` or `node.toml`, without a
/// flag. A name ending in `_` is a family (`harness_cmd_codex`, `lsp_cmd_rust`).
pub const EXTRA: &[&str] = &[
    "oci_runtime",
    "oci_microvm_runtime",
    "oci_cpus",
    "oci_mem_mib",
    "oci_network",
    "lsp_idle_secs",
    "lsp_path",
    "desktop",
    "desktop_tools",
    "tart_bin",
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
pub const NOT_IN_FILE: &[&str] = &["home", "node_config"];

/// Keys that take effect live when edited in `node.toml` (everything else needs a restart).
const LIVE_KEYS: &[&str] = &[
    "code_root",
    "worktree_root",
    "browser_path",
    "isolate_network",
    "allow_ui_config_edit",
];

static FILE_VALUES: OnceLock<RwLock<Lookup>> = OnceLock::new();

fn file_values() -> &'static RwLock<Lookup> {
    FILE_VALUES.get_or_init(|| RwLock::new(Lookup::default()))
}

/// Replace the in-memory `node.toml` table backing [`var`] (called on load and after UI saves).
pub(crate) fn set_file_values(table: toml::Table) {
    *file_values().write().unwrap_or_else(|e| e.into_inner()) = Lookup::new(table);
}

/// Option `name` of [`EXTRA`]: a non-empty `TURNOUT_<NAME>`, else `node.toml`'s value.
pub fn var(name: &str) -> Option<String> {
    file_values()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
}

/// [`var`] by the variable's name (`TURNOUT_OCI_RUNTIME` -> `oci_runtime`).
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

    /// One-time join token (first connection only; injected by the sandbox backend on VMs/containers).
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

    /// Run built-in sandboxes here (Podman/Docker, Tart). Always off inside
    /// sandboxes. A computer is a route to Incus or Docker/Podman for the Hub either way.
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

    /// Allow editing this node's `node.toml` from the desktop/web UI (local IPC and Hub RPC).
    /// Set `allow_ui_config_edit = false` in `node.toml` or `TURNOUT_ALLOW_UI_CONFIG_EDIT=off`
    /// to make node configuration read-only from the UI.
    #[arg(long, env = "TURNOUT_ALLOW_UI_CONFIG_EDIT", value_parser = parse_switch, action = clap::ArgAction::Set,
          default_value = "on", num_args = 0..=1, default_missing_value = "on")]
    pub allow_ui_config_edit: bool,

    /// Option names set by `TURNOUT_*` env vars or CLI flags (strictly supersede `node.toml`).
    #[arg(skip)]
    pub env_overrides: Vec<String>,

    /// Base directory used to resolve relative paths from `node.toml` / `.env`.
    #[arg(skip)]
    pub resolve_base: Option<PathBuf>,

    /// Pre-`node.toml` base values (built-in defaults overlaid with ENV/CLI values), used when
    /// re-applying an edited `node.toml` so ENV/CLI values stay pinned and removed keys fall back
    /// cleanly to built-in defaults.
    #[arg(skip)]
    pub defaults_base: Option<DefaultsBase>,
}

/// Pre-`node.toml` values (built-in default, or ENV/CLI value for keys in `env_overrides`).
#[derive(Clone, Debug, PartialEq)]
pub struct DefaultsBase {
    pub node_name: Option<String>,
    pub code_root: PathBuf,
    pub worktree_root: Option<PathBuf>,
    pub hub_url: Option<String>,
    pub browser_path: Option<PathBuf>,
    pub isolate_network: bool,
    pub cas_debounce_ms: u64,
    pub run_chats: bool,
    pub host_sandboxes: bool,
    pub allow_ui_config_edit: bool,
}

impl DefaultsBase {
    /// Built-in defaults with ENV/CLI values preserved for keys listed in `cfg.env_overrides`.
    fn from_loaded(cfg: &DaemonConfig, base: &Path) -> Self {
        let locked = |k: &str| cfg.is_env_locked(k);
        Self {
            node_name: if locked("node_name") {
                cfg.node_name.clone()
            } else {
                None
            },
            code_root: if locked("code_root") {
                cfg.code_root.clone()
            } else {
                absolutize(base, &default_code_root())
            },
            worktree_root: if locked("worktree_root") {
                cfg.worktree_root.clone()
            } else {
                None
            },
            hub_url: if locked("hub_url") {
                cfg.hub_url.clone()
            } else {
                None
            },
            browser_path: if locked("browser_path") {
                cfg.browser_path.clone()
            } else {
                None
            },
            isolate_network: if locked("isolate_network") {
                cfg.isolate_network
            } else {
                false
            },
            cas_debounce_ms: if locked("cas_debounce_ms") {
                cfg.cas_debounce_ms
            } else {
                2000
            },
            run_chats: if locked("run_chats") {
                cfg.run_chats
            } else {
                true
            },
            host_sandboxes: if locked("host_sandboxes") {
                cfg.host_sandboxes
            } else {
                true
            },
            allow_ui_config_edit: if locked("allow_ui_config_edit") {
                cfg.allow_ui_config_edit
            } else {
                true
            },
        }
    }

    fn capture_current(cfg: &DaemonConfig) -> Self {
        Self {
            node_name: cfg.node_name.clone(),
            code_root: cfg.code_root.clone(),
            worktree_root: cfg.worktree_root.clone(),
            hub_url: cfg.hub_url.clone(),
            browser_path: cfg.browser_path.clone(),
            isolate_network: cfg.isolate_network,
            cas_debounce_ms: cfg.cas_debounce_ms,
            run_chats: cfg.run_chats,
            host_sandboxes: cfg.host_sandboxes,
            allow_ui_config_edit: cfg.allow_ui_config_edit,
        }
    }
}

fn parse_tier(s: &str) -> Result<IsolationTier, String> {
    s.parse()
        .map_err(|e: turnout_protocol::model::ParseEnumError| e.to_string())
}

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
        self.resolve_base = Some(base);
        self
    }

    /// Finish initializing a freshly parsed `DaemonConfig` after `clap::FromArgMatches`.
    pub(crate) fn finalize_loaded(
        mut self,
        base: &Path,
        cmd: &clap::Command,
        matches: &clap::ArgMatches,
    ) -> Self {
        self.env_overrides = layered::env_overrides(cmd, matches, EXTRA);
        self = self.resolve_paths(base);
        let resolved_base = self
            .resolve_base
            .clone()
            .unwrap_or_else(|| PathBuf::from("/"));
        self.defaults_base = Some(DefaultsBase::from_loaded(&self, &resolved_base));
        if self.isolation_tier == IsolationTier::Sandboxed {
            self.run_chats = true;
            self.host_sandboxes = false;
        }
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
        set_file_values(file.clone());
        Ok(file)
    }

    /// `cmd` (`run`'s arguments) with `file`'s values as defaults, so env and flags still win.
    pub fn with_file(cmd: clap::Command, file: &toml::Table) -> clap::Command {
        layered::apply_file(cmd.clone(), file, EXTRA, NOT_IN_FILE).unwrap_or(cmd)
    }

    /// `node.toml`, environment and `args`, relative paths resolved against `base`.
    pub fn load(args: &[OsString], base: &Path) -> Result<Self, clap::Error> {
        let file = Self::read_file(args, base)?;
        let cmd = Self::with_file(Self::command(), &file);
        let matches = cmd.clone().try_get_matches_from(args)?;
        Ok(Self::from_arg_matches(&matches)?.finalize_loaded(base, &cmd, &matches))
    }

    /// `node.toml` and environment (relative paths against the `.env` dir): `join`, `status`,
    /// `leave` and the desktop app. A broken `node.toml` is logged and left out, so they still
    /// work.
    pub fn from_env(dotenv_path: Option<&Path>) -> Self {
        let base = env_base(dotenv_path);
        Self::load(&["turnoutd".into()], &base).unwrap_or_else(|e| {
            tracing::error!(error = %e, "ignoring node.toml");
            eprintln!("turnoutd: ignoring node.toml: {e}");
            let cmd = Self::command();
            let matches = cmd.clone().get_matches_from(["turnoutd"]);
            Self::from_arg_matches(&matches)
                .expect("default turnoutd args")
                .finalize_loaded(&base, &cmd, &matches)
        })
    }

    /// True when `key` was supplied by a `TURNOUT_*` environment variable or CLI flag.
    pub fn is_env_locked(&self, key: &str) -> bool {
        self.env_overrides.iter().any(|k| k == key)
    }

    /// Apply values from `node.toml` onto this config while strictly respecting `env_overrides`
    /// (`ENV / CLI > node.toml > default`). Idempotent.
    pub fn with_node_toml(mut self) -> Self {
        let table = match read_node_toml(&self.config_path()) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %self.config_path().display(),
                    "ignoring unreadable node.toml"
                );
                toml::Table::new()
            }
        };
        self.apply_toml(&table);
        self
    }

    fn apply_toml(&mut self, table: &toml::Table) {
        let base = match &self.defaults_base {
            Some(b) => b.clone(),
            None => {
                let b = DefaultsBase::capture_current(self);
                self.defaults_base = Some(b.clone());
                b
            }
        };
        let resolve_base = self
            .resolve_base
            .clone()
            .unwrap_or_else(|| PathBuf::from("/"));
        let str_val = |k: &str| {
            table
                .get(k)
                .and_then(layered::scalar)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let path_val = |k: &str| {
            str_val(k).map(|s| {
                let p = expand_tilde(&s);
                absolutize(&resolve_base, &p)
            })
        };
        let bool_val = |k: &str| {
            table
                .get(k)
                .and_then(layered::scalar)
                .and_then(|s| parse_switch(&s).ok())
        };
        let u64_val = |k: &str| {
            table
                .get(k)
                .and_then(layered::scalar)
                .and_then(|s| s.parse::<u64>().ok())
        };

        if !self.is_env_locked("node_name") {
            self.node_name = str_val("node_name").or(base.node_name);
        }
        if !self.is_env_locked("code_root") {
            self.code_root = path_val("code_root").unwrap_or(base.code_root);
        }
        if !self.is_env_locked("worktree_root") {
            self.worktree_root = path_val("worktree_root").or(base.worktree_root);
        }
        if !self.is_env_locked("hub_url") {
            self.hub_url = str_val("hub_url").or(base.hub_url);
        }
        if !self.is_env_locked("browser_path") {
            self.browser_path = path_val("browser_path").or(base.browser_path);
        }
        if !self.is_env_locked("cas_debounce_ms") {
            self.cas_debounce_ms = u64_val("cas_debounce_ms").unwrap_or(base.cas_debounce_ms);
        }
        if !self.is_env_locked("isolate_network") {
            self.isolate_network = bool_val("isolate_network").unwrap_or(base.isolate_network);
        }
        if !self.is_env_locked("allow_ui_config_edit") {
            self.allow_ui_config_edit =
                bool_val("allow_ui_config_edit").unwrap_or(base.allow_ui_config_edit);
        }
        (self.run_chats, self.host_sandboxes) = if self.isolation_tier == IsolationTier::Sandboxed {
            // A sandbox exists to run chats, whatever its flags or config file say.
            (true, false)
        } else {
            let rc = if self.is_env_locked("run_chats") {
                self.run_chats
            } else {
                bool_val("run_chats").unwrap_or(base.run_chats)
            };
            let hs = if self.is_env_locked("host_sandboxes") {
                self.host_sandboxes
            } else {
                bool_val("host_sandboxes").unwrap_or(base.host_sandboxes)
            };
            (rc, hs)
        };
    }

    /// Config folder: `$XDG_CONFIG_HOME/turnout` (`~/.config/turnout`) or `TURNOUT_HOME`.
    pub fn config_dir(&self) -> PathBuf {
        self.home
            .clone()
            .unwrap_or_else(|| XdgDirs::from_env().config)
    }

    /// Path to this node's `node.toml` (`TURNOUT_NODE_CONFIG`, else `<config_dir>/node.toml`).
    pub fn config_path(&self) -> PathBuf {
        self.node_config
            .clone()
            .unwrap_or_else(|| self.config_dir().join(FILE))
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
// `node.toml` persistence & UI editing (`SettingsStore`)
// ---------------------------------------------------------------------------------------

const MIN_DEBOUNCE_MS: u64 = 50;
const MAX_DEBOUNCE_MS: u64 = 600_000;

/// Read `node.toml` raw text; a missing file returns `""`.
pub fn read_node_toml_text(path: &Path) -> anyhow::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(anyhow::anyhow!("{}: {e}", path.display())),
    }
}

/// Parse `node.toml` into a table; a missing or empty file returns an empty table.
pub fn read_node_toml(path: &Path) -> anyhow::Result<toml::Table> {
    let text = read_node_toml_text(path)?;
    if text.trim().is_empty() {
        return Ok(toml::Table::new());
    }
    text.parse::<toml::Table>()
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// Atomically write raw TOML text to `path` (mode `0600`).
pub fn write_node_toml_raw(path: &Path, text: &str) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("invalid config path {}", path.display()))?;
    create_private_dir(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(FILE);
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut body = text.to_owned();
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    std::fs::write(&tmp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Serialize `table` and write atomically to `path` (mode `0600`).
pub fn write_node_toml(path: &Path, table: &toml::Table) -> anyhow::Result<()> {
    let text = if table.is_empty() {
        String::new()
    } else {
        toml::to_string_pretty(table)?
    };
    write_node_toml_raw(path, &text)
}

/// Check why `path` cannot be edited from the UI, if any.
fn check_ui_edit_allowed(cfg: &DaemonConfig, path: &Path) -> Option<String> {
    if !cfg.allow_ui_config_edit {
        return Some(
            "UI configuration editing is disabled on this node (allow_ui_config_edit = false)."
                .into(),
        );
    }
    if path.starts_with("/nix/store") {
        return Some(format!(
            "{} is managed in the Nix store (read-only).",
            path.display()
        ));
    }
    if path.exists() {
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().readonly()
        {
            return Some(format!("{} is read-only.", path.display()));
        }
        if let Err(e) = std::fs::OpenOptions::new().append(true).open(path) {
            return Some(format!("{} is not writable: {e}", path.display()));
        }
    } else if let Some(parent) = path.parent() {
        let mut cur = Some(parent);
        while let Some(d) = cur {
            if d.exists() {
                if let Ok(meta) = std::fs::metadata(d)
                    && meta.permissions().readonly()
                {
                    return Some(format!("{} is read-only.", d.display()));
                }
                break;
            }
            cur = d.parent();
        }
    }
    None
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

fn validate_node_name(raw: &str) -> anyhow::Result<String> {
    let n = raw.trim();
    anyhow::ensure!(n.chars().count() <= 64, "node_name: at most 64 characters");
    anyhow::ensure!(
        !n.chars().any(char::is_control),
        "node_name: control characters are not allowed"
    );
    Ok(n.to_owned())
}

fn validate_hub_url(raw: &str) -> anyhow::Result<String> {
    let u = raw.trim().trim_end_matches('/');
    let parsed =
        reqwest::Url::parse(u).map_err(|e| anyhow::anyhow!("hub_url: invalid URL {u:?}: {e}"))?;
    anyhow::ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some(),
        "hub_url: must be an http:// or https:// URL"
    );
    Ok(u.to_owned())
}

fn validate_debounce(ms: u64) -> anyhow::Result<u64> {
    anyhow::ensure!(
        (MIN_DEBOUNCE_MS..=MAX_DEBOUNCE_MS).contains(&ms),
        "cas_debounce_ms: must be between {MIN_DEBOUNCE_MS} and {MAX_DEBOUNCE_MS}"
    );
    Ok(ms)
}

fn validate_browser_path(raw: &str) -> anyhow::Result<String> {
    let p = normalize_user_path(raw).map_err(|e| anyhow::anyhow!("browser_path: {e}"))?;
    anyhow::ensure!(p.is_file(), "browser_path: {} is not a file", p.display());
    Ok(path_string(&p))
}

/// Validate a full `node.toml` table (schema + value invariants).
pub fn validate_node_toml(table: &toml::Table) -> anyhow::Result<()> {
    layered::apply_file(DaemonConfig::command(), table, EXTRA, NOT_IN_FILE)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    // Also verify clap can parse the non-extra keys as valid typed values (e.g. switches, ints,
    // isolation_tier) without reading process env.
    if let Some(v) = table.get("node_name").and_then(layered::scalar)
        && !v.trim().is_empty()
    {
        validate_node_name(&v)?;
    }
    if let Some(v) = table.get("hub_url").and_then(layered::scalar)
        && !v.trim().is_empty()
    {
        validate_hub_url(&v)?;
    }
    if let Some(v) = table.get("cas_debounce_ms").and_then(layered::scalar) {
        let ms: u64 = v
            .parse()
            .map_err(|_| anyhow::anyhow!("cas_debounce_ms: expected a whole number"))?;
        validate_debounce(ms)?;
    }
    for switch_key in [
        "run_chats",
        "host_sandboxes",
        "isolate_network",
        "allow_ui_config_edit",
        "desktop",
    ] {
        if let Some(v) = table.get(switch_key).and_then(layered::scalar) {
            parse_switch(&v).map_err(|e| anyhow::anyhow!("{switch_key}: {e}"))?;
        }
    }
    if let Some(v) = table.get("isolate_network").and_then(layered::scalar)
        && parse_switch(&v) == Ok(true)
        && let Some(why) = crate::runner::netns::unavailable()
    {
        anyhow::bail!("isolate_network: {why}");
    }
    if let Some(v) = table.get("isolation_tier").and_then(layered::scalar) {
        parse_tier(&v).map_err(|e| anyhow::anyhow!("isolation_tier: {e}"))?;
    }
    if let Some(v) = table.get("oci_microvm_runtime").and_then(layered::scalar) {
        let rt = v.trim();
        if !rt.is_empty()
            && (rt.starts_with('-')
                || rt
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()))
        {
            anyhow::bail!("oci_microvm_runtime: `{rt}` is not a valid runtime name or path");
        }
    }
    for u_key in [
        "pty_ring_bytes",
        "heartbeat_secs",
        "reconnect_max_secs",
        "lsp_idle_secs",
        "oci_cpus",
        "oci_mem_mib",
        "tart_cpus",
        "tart_mem_mib",
    ] {
        if let Some(v) = table.get(u_key).and_then(layered::scalar) {
            let n: u64 = v
                .parse()
                .map_err(|_| anyhow::anyhow!("{u_key}: expected a non-negative integer"))?;
            if matches!(
                u_key,
                "oci_cpus" | "oci_mem_mib" | "tart_cpus" | "tart_mem_mib"
            ) && n == 0
            {
                anyhow::bail!("{u_key}: must be greater than 0");
            }
        }
    }
    Ok(())
}

/// Apply structured patch fields from `req` to `table` (preserving all other keys in `node.toml`).
pub fn apply_patch_to_table(
    req: &UpdateNodeConfigRequest,
    table: &mut toml::Table,
    base: &DefaultsBase,
    env_overrides: &[String],
) -> anyhow::Result<()> {
    let locked = |k: &str| -> anyhow::Result<()> {
        if env_overrides.iter().any(|e| e == k) {
            anyhow::bail!(
                "`{k}` is set by {} (environment/CLI) and cannot be overridden from the UI",
                layered::env_name(k)
            );
        }
        Ok(())
    };
    if let Some(name) = &req.node_name {
        locked("node_name")?;
        let n = validate_node_name(name)?;
        if n.is_empty() {
            table.remove("node_name");
        } else {
            table.insert("node_name".into(), toml::Value::String(n));
        }
    }
    if let Some(root) = &req.code_root {
        locked("code_root")?;
        if root.trim().is_empty() {
            table.remove("code_root");
        } else {
            let p = ensure_dir_setting("code_root", root)?;
            table.insert("code_root".into(), toml::Value::String(path_string(&p)));
        }
    }
    if let Some(root) = &req.worktree_root {
        locked("worktree_root")?;
        if root.trim().is_empty() {
            table.remove("worktree_root");
        } else {
            let p = ensure_dir_setting("worktree_root", root)?;
            table.insert("worktree_root".into(), toml::Value::String(path_string(&p)));
        }
    }
    if let Some(url) = &req.hub_url {
        locked("hub_url")?;
        if url.trim().is_empty() {
            table.remove("hub_url");
        } else {
            let u = validate_hub_url(url)?;
            table.insert("hub_url".into(), toml::Value::String(u));
        }
    }
    if let Some(ms) = req.cas_debounce_ms {
        locked("cas_debounce_ms")?;
        if ms == 0 {
            table.remove("cas_debounce_ms");
        } else {
            let ms = validate_debounce(ms)?;
            table.insert("cas_debounce_ms".into(), toml::Value::Integer(ms as i64));
        }
    }
    if let Some(b) = &req.browser_path {
        locked("browser_path")?;
        if b.trim().is_empty() {
            table.remove("browser_path");
        } else {
            let p = validate_browser_path(b)?;
            table.insert("browser_path".into(), toml::Value::String(p));
        }
    }
    if let Some(on) = req.run_chats {
        locked("run_chats")?;
        if on == base.run_chats {
            table.remove("run_chats");
        } else {
            table.insert("run_chats".into(), toml::Value::Boolean(on));
        }
    }
    if let Some(on) = req.host_sandboxes {
        locked("host_sandboxes")?;
        if on == base.host_sandboxes {
            table.remove("host_sandboxes");
        } else {
            table.insert("host_sandboxes".into(), toml::Value::Boolean(on));
        }
    }
    if let Some(on) = req.isolate_network {
        locked("isolate_network")?;
        if on && let Some(why) = crate::runner::netns::unavailable() {
            anyhow::bail!("isolate_network: {why}");
        }
        if on == base.isolate_network {
            table.remove("isolate_network");
        } else {
            table.insert("isolate_network".into(), toml::Value::Boolean(on));
        }
    }
    Ok(())
}

/// Fields that only take effect when the daemon restarts.
#[derive(Clone, Debug, PartialEq)]
struct RestartFields {
    name: String,
    hub_url: Option<String>,
    cas_debounce_ms: u64,
    run_chats: bool,
    host_sandboxes: bool,
    other_file_keys: BTreeMap<String, String>,
}

impl RestartFields {
    fn of(cfg: &DaemonConfig, name: String, table: &toml::Table) -> Self {
        let other_file_keys = table
            .iter()
            .filter(|(k, _)| {
                !LIVE_KEYS.contains(&k.as_str())
                    && !matches!(
                        k.as_str(),
                        "node_name"
                            | "hub_url"
                            | "cas_debounce_ms"
                            | "run_chats"
                            | "host_sandboxes"
                    )
            })
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect();
        Self {
            name,
            hub_url: cfg.hub_url.clone(),
            cas_debounce_ms: cfg.cas_debounce_ms,
            run_chats: cfg.run_chats,
            host_sandboxes: cfg.host_sandboxes,
            other_file_keys,
        }
    }
}

type ApplyHook = Box<dyn Fn(&DaemonConfig) + Send + Sync>;

struct StoreInner {
    cfg: DaemonConfig,
    toml_text: String,
    table: toml::Table,
}

/// Reads / validates / persists `node.toml` for one node.
///
/// * In the daemon (`running = true`), `update` also updates the shared `EXTRA` lookup, calls the
///   apply hook so live fields (`code_root`, `worktree_root`, `browser_path`, `isolate_network`)
///   take effect immediately, and compares `restart_required` against what the daemon booted with.
/// * Without a daemon (Desktop fallback, `running = false`) it edits `node.toml` directly.
pub struct SettingsStore {
    inner: Mutex<StoreInner>,
    booted: Option<RestartFields>,
    on_apply: Mutex<Option<ApplyHook>>,
}

impl SettingsStore {
    pub fn new(cfg: &DaemonConfig, running: bool) -> Self {
        let path = cfg.config_path();
        let toml_text = read_node_toml_text(&path).unwrap_or_default();
        let table = if toml_text.trim().is_empty() {
            toml::Table::new()
        } else {
            toml_text.parse::<toml::Table>().unwrap_or_default()
        };
        let mut cfg = cfg.clone();
        cfg.apply_toml(&table);
        let booted = running.then(|| RestartFields::of(&cfg, cfg.display_name(), &table));
        Self {
            inner: Mutex::new(StoreInner {
                cfg,
                toml_text,
                table,
            }),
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

    pub fn get(&self) -> NodeConfigView {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.view(&g.cfg, &g.toml_text, &g.table)
    }

    /// Validate + persist `req` to `node.toml`, update in-memory config & `EXTRA` lookup, run
    /// the apply hook.
    pub fn update(&self, req: &UpdateNodeConfigRequest) -> anyhow::Result<NodeConfigView> {
        let (cfg, view) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let path = g.cfg.config_path();
            if let Some(reason) = check_ui_edit_allowed(&g.cfg, &path) {
                anyhow::bail!("{reason}");
            }

            let (next_text, next_table) = if let Some(raw) = &req.toml {
                let table = if raw.trim().is_empty() {
                    toml::Table::new()
                } else {
                    raw.parse::<toml::Table>()
                        .map_err(|e| anyhow::anyhow!("invalid TOML: {e}"))?
                };
                validate_node_toml(&table)?;
                if let Some(v) = table.get("code_root").and_then(layered::scalar)
                    && !v.trim().is_empty()
                {
                    ensure_dir_setting("code_root", &v)?;
                }
                if let Some(v) = table.get("worktree_root").and_then(layered::scalar)
                    && !v.trim().is_empty()
                {
                    ensure_dir_setting("worktree_root", &v)?;
                }
                if let Some(v) = table.get("browser_path").and_then(layered::scalar)
                    && !v.trim().is_empty()
                {
                    validate_browser_path(&v)?;
                }
                write_node_toml_raw(&path, raw)?;
                let saved_text = read_node_toml_text(&path)?;
                (saved_text, table)
            } else {
                // Start from the file on disk so edits made outside aren't lost.
                let mut table = read_node_toml(&path).unwrap_or_else(|_| g.table.clone());
                let base = g
                    .cfg
                    .defaults_base
                    .clone()
                    .unwrap_or_else(|| DefaultsBase::capture_current(&g.cfg));
                apply_patch_to_table(req, &mut table, &base, &g.cfg.env_overrides)?;
                validate_node_toml(&table)?;
                write_node_toml(&path, &table)?;
                let saved_text = read_node_toml_text(&path)?;
                (saved_text, table)
            };

            let mut cfg = g.cfg.clone();
            cfg.apply_toml(&next_table);
            if self.booted.is_some() {
                set_file_values(next_table.clone());
            }
            g.cfg = cfg;
            g.toml_text = next_text;
            g.table = next_table;
            (g.cfg.clone(), self.view(&g.cfg, &g.toml_text, &g.table))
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

    fn view(&self, cfg: &DaemonConfig, toml_text: &str, table: &toml::Table) -> NodeConfigView {
        let node_name = cfg.display_name();
        let restart_required = self
            .booted
            .as_ref()
            .is_some_and(|b| *b != RestartFields::of(cfg, node_name.clone(), table));
        let worktree_pattern = match &cfg.worktree_root {
            Some(wt) => format!("{}/<repo>/<branch>", wt.display()),
            None => format!("{}/<repo>-turnout/<branch>", cfg.code_root.display()),
        };
        let path = cfg.config_path();
        let ui_edit_disabled_reason = check_ui_edit_allowed(cfg, &path);
        let mut file_keys: Vec<String> = table.keys().cloned().collect();
        file_keys.sort();
        NodeConfigView {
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
            config_path: path_string(&path),
            toml: toml_text.to_owned(),
            file_keys,
            env_overrides: cfg.env_overrides.clone(),
            allow_ui_config_edit: ui_edit_disabled_reason.is_none(),
            ui_edit_disabled_reason,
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
        for p in [cfg.config_path(), cfg.node_key_path(), cfg.socket_path()] {
            assert_eq!(p.parent(), Some(Path::new("/h")));
        }
        cfg.runtime_dir = Some("/run/turnout".into());
        assert_eq!(cfg.socket_path(), Path::new("/run/turnout/daemon.sock"));
        assert_eq!(cfg.node_key_path(), Path::new("/h/node.key"));
    }

    fn test_cfg(home: &Path) -> DaemonConfig {
        let mut cfg = DaemonConfig::for_home(home);
        cfg.node_name = Some("default-name".into());
        cfg.hub_url = Some("http://default:7878".into());
        cfg.code_root = home.join("default-code");
        cfg.worktree_root = None;
        cfg.cas_debounce_ms = 2000;
        cfg.env_overrides = vec![];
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
    fn node_toml_roundtrip_and_strict_env_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let path = home.join(FILE);
        assert_eq!(read_node_toml(&path).unwrap(), toml::Table::new());

        let mut table = toml::Table::new();
        table.insert("node_name".into(), "laptop".into());
        table.insert(
            "code_root".into(),
            tmp.path().join("c").display().to_string().into(),
        );
        table.insert(
            "worktree_root".into(),
            tmp.path().join("w").display().to_string().into(),
        );
        table.insert("hub_url".into(), "https://hub.example".into());
        table.insert("cas_debounce_ms".into(), 500.into());
        table.insert("browser_path".into(), "/opt/chromium/chrome".into());
        table.insert("run_chats".into(), false.into());
        table.insert("isolate_network".into(), true.into());
        write_node_toml(&path, &table).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Without env overrides, node.toml values apply.
        let cfg = test_cfg(&home).with_node_toml();
        assert_eq!(cfg.node_name.as_deref(), Some("laptop"));
        assert_eq!(cfg.code_root, tmp.path().join("c"));
        assert_eq!(cfg.worktree_root, Some(tmp.path().join("w")));
        assert_eq!(cfg.hub_url.as_deref(), Some("https://hub.example"));
        assert_eq!(cfg.cas_debounce_ms, 500);
        assert!(!cfg.run_chats && cfg.host_sandboxes);
        assert!(cfg.isolate_network);

        // With env overrides, ENV strictly beats node.toml!
        let mut env_cfg = test_cfg(&home);
        env_cfg.node_name = Some("from-env".into());
        env_cfg.hub_url = Some("http://env:7878".into());
        env_cfg.env_overrides = vec!["node_name".into(), "hub_url".into()];
        let env_cfg = env_cfg.with_node_toml();
        assert_eq!(env_cfg.node_name.as_deref(), Some("from-env"));
        assert_eq!(env_cfg.hub_url.as_deref(), Some("http://env:7878"));
        // Non-env-locked fields still come from node.toml.
        assert_eq!(env_cfg.cas_debounce_ms, 500);
    }

    #[test]
    fn store_update_validates_persists_clears_and_respects_locks() {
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
        assert_eq!(before.node_name, "default-name");
        assert!(!before.restart_required);
        assert!(before.allow_ui_config_edit);
        assert_eq!(before.config_path, home.join(FILE).display().to_string());

        let wt = tmp.path().join("new/trees");
        let after = store
            .update(&UpdateNodeConfigRequest {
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
        assert!(!after.restart_required);
        assert_eq!(
            *applied.lock().unwrap(),
            Some((tmp.path().join("code"), Some(wt.clone())))
        );

        let after = store
            .update(&UpdateNodeConfigRequest {
                node_name: Some("  my-mac ".into()),
                hub_url: Some("http://127.0.0.1:7878/".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(after.node_name, "my-mac");
        assert_eq!(after.hub_url.as_deref(), Some("http://127.0.0.1:7878"));
        assert!(after.restart_required);
        assert!(after.toml.contains("node_name = \"my-mac\""));

        // Persisted: a fresh store sees the same values.
        let reloaded = SettingsStore::new(&test_cfg(&home), false).get();
        assert_eq!(reloaded.node_name, "my-mac");
        assert_eq!(reloaded.worktree_root, Some(wt.display().to_string()));
        assert!(!reloaded.restart_required);

        // Raw TOML edit preserves validation and updates EXTRA values live.
        let raw = "node_name = \"raw-box\"\noci_cpus = 4\nharness_cmd_codex = \"custom-codex\"\n"
            .to_string();
        let after_raw = store
            .update(&UpdateNodeConfigRequest {
                toml: Some(raw),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(after_raw.node_name, "raw-box");
        assert!(after_raw.restart_required);
        assert_eq!(var("oci_cpus").as_deref(), Some("4"));
        assert_eq!(var("harness_cmd_codex").as_deref(), Some("custom-codex"));

        // Unknown TOML key is rejected and file is unchanged.
        let snapshot = read_node_toml_text(&home.join(FILE)).unwrap();
        assert!(
            store
                .update(&UpdateNodeConfigRequest {
                    toml: Some("made_up_key = 1\n".into()),
                    ..Default::default()
                })
                .is_err()
        );
        assert_eq!(read_node_toml_text(&home.join(FILE)).unwrap(), snapshot);

        // Empty strings clear overrides back to defaults.
        let cleared = store
            .update(&UpdateNodeConfigRequest {
                node_name: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(cleared.node_name, "default-name");
        assert!(cleared.file_keys.contains(&"oci_cpus".to_owned()));
    }

    #[test]
    fn ui_config_edit_can_be_disabled_via_env_or_toml() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let mut cfg = test_cfg(&home);
        cfg.allow_ui_config_edit = false;
        cfg.env_overrides = vec!["allow_ui_config_edit".into()];
        let store = SettingsStore::new(&cfg, true);
        let view = store.get();
        assert!(!view.allow_ui_config_edit);
        assert!(view.ui_edit_disabled_reason.is_some());
        assert!(
            store
                .update(&UpdateNodeConfigRequest {
                    node_name: Some("blocked".into()),
                    ..Default::default()
                })
                .is_err()
        );

        // Also disabled via node.toml `allow_ui_config_edit = false`.
        let home2 = tmp.path().join("home2");
        write_node_toml_raw(&home2.join(FILE), "allow_ui_config_edit = false\n").unwrap();
        let store2 = SettingsStore::new(&test_cfg(&home2), true);
        assert!(!store2.get().allow_ui_config_edit);
        assert!(
            store2
                .update(&UpdateNodeConfigRequest {
                    toml: Some("allow_ui_config_edit = true\n".into()),
                    ..Default::default()
                })
                .is_err()
        );
    }

    #[test]
    fn env_locked_fields_cannot_be_patched_from_ui() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let mut cfg = test_cfg(&home);
        cfg.node_name = Some("pinned-env".into());
        cfg.env_overrides = vec!["node_name".into()];
        let store = SettingsStore::new(&cfg, true);
        let err = store
            .update(&UpdateNodeConfigRequest {
                node_name: Some("other".into()),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.to_string().contains("TURNOUT_NODE_NAME"), "{err}");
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
             code_root = \"code\"\noci_cpus = 3\noci_microvm_runtime = \"krun\"\n\
             harness_cmd_codex = \"x\"\n",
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
            var_by_env("TURNOUT_OCI_MICROVM_RUNTIME").as_deref(),
            Some("krun")
        );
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
        assert!(cfg.is_env_locked("node_name"));
        assert!(cfg.is_env_locked("run_chats"));

        for bad in [
            "home = \"/x\"",
            "nope = 1",
            "fc_kernel = \"/vmlinux\"",
            "oci_image = \"fedora:45\"",
            "tart_image = \"macos\"",
        ] {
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
    fn roles_are_saved_and_need_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(&test_cfg(tmp.path()), true);
        let set = |run_chats, host_sandboxes| {
            store.update(&UpdateNodeConfigRequest {
                run_chats,
                host_sandboxes,
                ..Default::default()
            })
        };
        let s = store.get();
        assert!(s.run_chats && s.host_sandboxes && !s.restart_required);

        let s = set(Some(false), None).unwrap();
        assert!(!s.run_chats && s.host_sandboxes && s.restart_required);
        let next_boot = test_cfg(tmp.path()).with_node_toml();
        assert!(!next_boot.run_chats && next_boot.host_sandboxes);

        // Both off: only a route.
        let s = set(None, Some(false)).unwrap();
        assert!(!s.run_chats && !s.host_sandboxes);
        assert_eq!(
            read_node_toml(&tmp.path().join(FILE))
                .unwrap()
                .get("host_sandboxes")
                .and_then(toml::Value::as_bool),
            Some(false)
        );

        // Swapping back to defaults drops the keys from node.toml.
        let s = set(Some(true), Some(true)).unwrap();
        assert!(s.file_keys.is_empty());
        assert!(!s.restart_required);
    }

    #[test]
    fn sandbox_always_runs_chats_and_no_host_sandboxes() {
        let tmp = tempfile::tempdir().unwrap();
        write_node_toml_raw(
            &tmp.path().join(FILE),
            "run_chats = false\nhost_sandboxes = true\n",
        )
        .unwrap();
        let mut guest = test_cfg(tmp.path());
        guest.isolation_tier = IsolationTier::Sandboxed;
        let guest = guest.with_node_toml();
        assert!(guest.run_chats && !guest.host_sandboxes);
    }

    #[test]
    fn browser_path_must_be_a_file_and_empty_clears_it() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("chrome");
        std::fs::write(&exe, "").unwrap();
        let mut table = toml::Table::new();
        let base = DefaultsBase::capture_current(&test_cfg(tmp.path()));
        let patch = |p: &str| UpdateNodeConfigRequest {
            browser_path: Some(p.into()),
            ..Default::default()
        };
        apply_patch_to_table(&patch(&exe.display().to_string()), &mut table, &base, &[]).unwrap();
        assert_eq!(
            table.get("browser_path").and_then(toml::Value::as_str),
            Some(exe.display().to_string().as_str())
        );
        let missing = tmp.path().join("nope").display().to_string();
        assert!(apply_patch_to_table(&patch(&missing), &mut table, &base, &[]).is_err());
        assert!(
            apply_patch_to_table(
                &patch(&tmp.path().display().to_string()),
                &mut table,
                &base,
                &[]
            )
            .is_err()
        );
        apply_patch_to_table(&patch(""), &mut table, &base, &[]).unwrap();
        assert!(!table.contains_key("browser_path"));
    }
}
