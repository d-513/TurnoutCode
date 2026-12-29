//! `turnoutd join`, `status` and `leave`: adding this computer to a Hub, and taking it off, without
//! a terminal that has to stay open.
//!
//! * **join**: reaches the Hub (`GET /health`), connects once with the node's key and a one-time join
//!   token (or one made with an API token) until the Hub says Welcome, then records what a later
//!   `turnoutd run` needs and registers it as a background service ([`crate::service`]):
//!   `hub_url` (and the name and roles, when given) in `<config_dir>/node.toml`, the node's
//!   identity in `<state_dir>/node.key` and its id in `local_cache.db`. **No token and no API token is
//!   ever stored**; after this the Hub knows the node by its key alone.
//! * **status**: what is registered, what runs, which Hub, whether it is connected.
//! * **leave**: stops the service and removes it; `forget` also drops the Hub and this computer's
//!   identity (a new node next time).
//!
//! The service is the "external" `turnoutd` the desktop app attaches to (`attach.rs`).

use std::path::PathBuf;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    PROTOCOL_VERSION,
    ids::{BlockId, NodeId},
    rpc::{ALPN, DaemonResponse, Hello, HubRequest, RpcResult, StreamHeader},
};

use crate::attach;
use crate::config::{DaemonConfig, read_node_toml, write_node_toml};
use crate::executor;
use crate::hub_client::{HubHandler, HubLink, SessionEnd, rpc_err};
use crate::local_cache::LocalCache;
use crate::service::{Installed, Registration, Service};

/// What `turnoutd join` is told.
#[derive(Clone, Debug, Default)]
pub struct JoinOptions {
    /// The Hub's address, as it is opened in a browser (`https://turnout.example.com`).
    pub hub_url: String,
    /// A one-time join token (Nodes -> Add computer, or `turnout join-token create`).
    pub join_token: Option<String>,
    /// Instead of a token: the Hub's API token, to make one. Never stored.
    pub api_token: Option<String>,
    /// The name the Hub shows (default: the host name).
    pub node_name: Option<String>,
    /// Saved in `node.toml` when given.
    pub run_chats: Option<bool>,
    pub host_sandboxes: Option<bool>,
}

/// What happened to the service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceStep {
    /// `--no-service`: nothing registered.
    Skipped,
    /// Registered and running; how to read its output.
    Registered { path: PathBuf, logs: String },
    /// Set up by something else (a module): settings written, nothing else touched.
    Elsewhere { path: PathBuf },
}

#[derive(Clone, Debug)]
pub struct Joined {
    pub hub_url: String,
    pub name: String,
    pub node_id: Option<NodeId>,
    /// This run connected to the Hub. `false`: a `turnoutd` already runs here and keeps its own link.
    pub connected: bool,
    pub settings_path: PathBuf,
    pub key_path: PathBuf,
    pub service: ServiceStep,
}

/// The Hub's address as typed: `http(s)://host[:port]`, no trailing slash.
pub fn normalize_hub_url(input: &str) -> anyhow::Result<String> {
    let u = input.trim().trim_end_matches('/');
    anyhow::ensure!(
        !u.is_empty(),
        "the Hub's address is missing: `turnoutd join <hub-url>`, e.g. https://turnout.example.com"
    );
    let parsed = reqwest::Url::parse(u).map_err(|e| {
        anyhow::anyhow!(
            "{u:?} is not an address ({e}). Use the one you open the Hub at, e.g. https://turnout.example.com"
        )
    })?;
    anyhow::ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some(),
        "{u:?} must start with http:// or https://"
    );
    Ok(u.to_owned())
}

/// Hub requests while joining: none is served, the node isn't running yet.
struct Joining;

#[async_trait::async_trait]
impl HubHandler for Joining {
    async fn handle_request(&self, _req: HubRequest) -> RpcResult<DaemonResponse> {
        Err(rpc_err(
            "joining",
            "this computer is only joining; it answers once turnoutd runs",
        ))
    }
    async fn handle_stream(
        &self,
        _header: StreamHeader,
        _send: iroh::endpoint::SendStream,
        _recv: iroh::endpoint::RecvStream,
    ) {
    }
    async fn active_blocks(&self) -> Vec<BlockId> {
        Vec::new()
    }
}

/// Add this computer to the Hub and register the background service (`service` = `None`:
/// don't). `cfg` says where this computer keeps its settings and state.
pub async fn join(
    mut cfg: DaemonConfig,
    opts: JoinOptions,
    service: Option<&Service<'_>>,
) -> anyhow::Result<Joined> {
    let hub_url = normalize_hub_url(&opts.hub_url)?;
    if let Some(n) = opts
        .node_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        cfg.node_name = Some(n.to_owned());
    }
    cfg.run_chats = opts.run_chats.unwrap_or(cfg.run_chats);
    cfg.host_sandboxes = opts.host_sandboxes.unwrap_or(cfg.host_sandboxes);
    let name = cfg.display_name();

    let health = crate::enroll::discover(&hub_url).await.map_err(|e| {
        anyhow::anyhow!(
            "cannot reach the Hub at {hub_url}: {e:#}\nUse the address you open the Hub at in a \
             browser, and check that this computer can reach it"
        )
    })?;
    let hub_id = health
        .endpoint_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{hub_url} answers, but it is not a Turnout Hub (it gives no node address)"
            )
        })?
        .to_owned();

    let token = opts
        .join_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let api_token = opts
        .api_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);

    // A turnoutd on this computer's state keeps it: no second connection with the same key.
    let seen = attach::look(&cfg).await;
    let running = seen.answer.is_some() || matches!(seen.lock, attach::Lock::Held(_));
    let (node_id, connected) = if running {
        if token.is_some() || api_token.is_some() {
            anyhow::bail!(
                "a turnoutd already runs on this computer's state ({}) and can't take a new token \
                 while it does. Stop it (`turnoutd leave` if it is the service, or quit the Turnout \
                 app), then join again",
                seen.state_dir.display()
            );
        }
        (None, false)
    } else {
        let _lock = crate::lock_state(
            &cfg.state_dir(),
            &attach::LockInfo {
                pid: std::process::id(),
                socket: cfg.socket_path(),
                build: crate::BUILD.into(),
            },
        )
        .await?;
        let cache = LocalCache::open(&cfg.local_cache_path()).await?;
        let known = cache.node_id().await?;
        let token = match (token, api_token, known) {
            (Some(t), _, _) => Some(t),
            (None, Some(api), _) => {
                let grant = crate::enroll::mint_join_token(&hub_url, &api, &name)
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "cannot get a join token from the Hub with that API token: {e:#}\n\
                             Check the token, or make one with Nodes -> Add computer"
                        )
                    })?;
                Some(grant.token)
            }
            (None, None, Some(_)) => None,
            (None, None, None) => anyhow::bail!(
                "this computer has not joined {hub_url} yet and needs a join token: \
                 `turnoutd join {hub_url} --join-token <token>` (get one with Nodes -> Add computer in \
                 the Hub, or `turnout join-token create <name>`). With the Hub's API token \
                 (`--api-token`, or TURNOUT_API_TOKEN) turnoutd makes one itself"
            ),
        };
        let had_token = token.is_some();
        let node_id = handshake(&cfg, &cache, &hub_url, &hub_id, &health, token, &name)
            .await
            .map_err(|e| explain(e, &hub_url, had_token))?;
        (Some(node_id), true)
    };

    // Joined: record where, and how, a later `turnoutd run` finds the Hub.
    let config_path = cfg.config_path();
    let mut table = read_node_toml(&config_path)?;
    table.insert("hub_url".into(), toml::Value::String(hub_url.clone()));
    if let Some(n) = opts
        .node_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        table.insert("node_name".into(), toml::Value::String(n.to_owned()));
    }
    if let Some(rc) = opts.run_chats {
        table.insert("run_chats".into(), toml::Value::Boolean(rc));
    }
    if let Some(hs) = opts.host_sandboxes {
        table.insert("host_sandboxes".into(), toml::Value::Boolean(hs));
    }
    write_node_toml(&config_path, &table)?;

    let service = match service {
        None => ServiceStep::Skipped,
        Some(s) => match s.install().map_err(|e| {
            anyhow::anyhow!(
                "joined {hub_url} and saved the settings, but the service is not set up: {e:#}"
            )
        })? {
            Installed::Registered { path } => ServiceStep::Registered {
                path,
                logs: s.logs(),
            },
            Installed::Elsewhere { path } => ServiceStep::Elsewhere { path },
        },
    };
    Ok(Joined {
        hub_url,
        name,
        node_id,
        connected,
        settings_path: cfg.config_path(),
        key_path: cfg.node_key_path(),
        service,
    })
}

/// Turn the handshake's failure into what the user can do about it.
fn explain(e: anyhow::Error, hub_url: &str, with_token: bool) -> anyhow::Error {
    let Some(Refused(reason)) = e.downcast_ref::<Refused>() else {
        return anyhow::anyhow!(
            "could not connect to the Hub at {hub_url}: {e:#}\nIt must be running and reachable \
             from this computer (a LAN address works without internet)"
        );
    };
    if with_token {
        anyhow::anyhow!(
            "the Hub refused this computer: {reason}\nA join token works once and expires: make a \
             new one (Nodes -> Add computer in the Hub, or `turnout join-token create <name>`)"
        )
    } else {
        anyhow::anyhow!(
            "the Hub no longer knows this computer: {reason}\nJoin again with a new token \
             (`turnoutd join {hub_url} --join-token <token>`)"
        )
    }
}

/// The Hub said no.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Connect once and stay until the Hub has said Welcome (which records the node id in `cache`).
async fn handshake(
    cfg: &DaemonConfig,
    cache: &LocalCache,
    hub_url: &str,
    hub_id: &str,
    health: &turnout_protocol::api::HealthResponse,
    join_token: Option<String>,
    name: &str,
) -> anyhow::Result<NodeId> {
    let secret_key = crate::identity::load_or_create(&cfg.node_key_path()).await?;
    let executor::Detected {
        executors: _,
        capabilities: executor_caps,
    } = executor::detect(cfg).await;
    let capabilities = crate::capabilities::detect(cfg, executor_caps).await;
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(secret_key)
        .transport_config(crate::link::transport_config())
        .bind()
        .await?;
    let (git_name, git_email) =
        if cfg.isolation_tier == turnout_protocol::model::IsolationTier::Host {
            crate::hub_client::local_git_identity().await
        } else {
            (None, None)
        };
    let outcome = connect(
        &endpoint,
        cache,
        hub_url,
        hub_id,
        health,
        Hello {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: env!("CARGO_PKG_VERSION").into(),
            node_id: cache.node_id().await?,
            join_token,
            name: name.to_owned(),
            isolation_tier: cfg.isolation_tier,
            capabilities,
            git_name,
            git_email,
        },
    )
    .await;
    endpoint.close().await;
    outcome?;
    cache
        .node_id()
        .await?
        .ok_or_else(|| anyhow::anyhow!("the Hub did not give this computer an id"))
}

async fn connect(
    endpoint: &iroh::Endpoint,
    cache: &LocalCache,
    hub_url: &str,
    hub_id: &str,
    health: &turnout_protocol::api::HealthResponse,
    hello: Hello,
) -> anyhow::Result<()> {
    let id: iroh::EndpointId = hub_id
        .parse()
        .map_err(|e| anyhow::anyhow!("{hub_url} gave an invalid node address {hub_id:?}: {e}"))?;
    let mut addr = iroh::EndpointAddr::new(id);
    for a in crate::enroll::health_addrs(health) {
        addr = addr.with_ip_addr(a);
    }
    let conn = tokio::time::timeout(Duration::from_secs(30), endpoint.connect(addr, ALPN))
        .await
        .map_err(|_| anyhow::anyhow!("connecting timed out"))??;
    let link = HubLink::new(cache.clone());
    let (send, recv) = conn.open_bi().await?;
    let stop = CancellationToken::new();
    let mut online = link.watch_online();
    let mut session = tokio::spawn({
        let (link, conn, stop) = (link.clone(), conn.clone(), stop.clone());
        async move {
            crate::hub_client::run_session(
                &link,
                std::sync::Arc::new(Joining),
                hello,
                recv,
                send,
                Some(conn),
                Duration::from_secs(15),
                stop,
            )
            .await
        }
    });
    // `None`: welcomed. `Some`: the session ended first.
    let ended = tokio::select! {
        r = online.wait_for(|up| *up) => match r {
            Ok(_) => None,
            Err(_) => anyhow::bail!("the connection to the Hub ended"),
        },
        ended = &mut session => Some(ended),
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            conn.close(0u32.into(), b"bye");
            anyhow::bail!("the Hub did not answer");
        }
    };
    let Some(ended) = ended else {
        stop.cancel();
        let _ = session.await;
        conn.close(0u32.into(), b"bye");
        return Ok(());
    };
    conn.close(0u32.into(), b"bye");
    match ended? {
        Ok(SessionEnd::Rejected(reason)) => Err(Refused(reason).into()),
        Ok(other) => anyhow::bail!("the Hub closed the connection ({other:?})"),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------------------

/// What `turnoutd status` found out.
#[derive(Clone, Debug)]
pub struct Status {
    pub settings_path: PathBuf,
    pub hub_url: Option<String>,
    /// `Ok(version)` / why not; `None` without a Hub address.
    pub hub: Option<Result<String, String>>,
    pub name: String,
    pub node_id: Option<NodeId>,
    /// `Ok` = what the service manager says, else why it could not be asked.
    pub service: Result<ServiceState, String>,
    /// A turnoutd answers on this computer's socket.
    pub daemon: Option<DaemonState>,
    /// Something holds the state folder without answering (starting, stuck).
    pub holder_pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ServiceState {
    pub registration: Registration,
    pub running: Option<bool>,
    pub kind: &'static str,
    pub path: PathBuf,
    pub logs: String,
}

#[derive(Clone, Debug)]
pub struct DaemonState {
    pub pid: u32,
    pub build: String,
    pub socket: PathBuf,
    /// Connected to the Hub; `None` when it did not say.
    pub hub_online: Option<bool>,
}

impl Status {
    /// Running and connected: what scripts want to know (exit code 0).
    pub fn healthy(&self) -> bool {
        self.daemon
            .as_ref()
            .is_some_and(|d| d.hub_online == Some(true))
    }

    pub fn render(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let mut line = |label: &str, text: String| {
            let _ = writeln!(out, "{label:<10}{text}");
        };
        line(
            "Hub",
            match (&self.hub_url, &self.hub) {
                (None, _) => format!(
                    "not set. Join one: `turnoutd join <hub-url> --join-token <token>` ({})",
                    self.settings_path.display()
                ),
                (Some(u), Some(Ok(v))) => format!("{u} (answers, version {v})"),
                (Some(u), Some(Err(e))) => format!("{u} (does not answer: {e})"),
                (Some(u), None) => u.clone(),
            },
        );
        line(
            "Node",
            match self.node_id {
                Some(id) => format!("{} ({id})", self.name),
                None => format!("{} (has not joined a Hub yet)", self.name),
            },
        );
        line(
            "Service",
            match &self.service {
                Err(why) => why.clone(),
                Ok(s) => match (&s.registration, s.running) {
                    (Registration::None, _) => {
                        "not registered. `turnoutd join` registers it; `turnoutd run` runs it in the foreground".to_owned()
                    }
                    (Registration::Ours, running) => format!(
                        "{} {} ({}), {}",
                        s.kind,
                        s.path.display(),
                        "registered by turnoutd join",
                        running_text(running)
                    ),
                    (Registration::Elsewhere(p), running) => format!(
                        "managed outside turnoutd ({}), {}",
                        p.display(),
                        running_text(running)
                    ),
                },
            },
        );
        line(
            "Running",
            match (&self.daemon, self.holder_pid) {
                (Some(d), _) => format!(
                    "yes, pid {} ({}), {}",
                    d.pid,
                    d.build,
                    match d.hub_online {
                        Some(true) => "connected to the Hub",
                        Some(false) =>
                            "not connected to the Hub (it keeps trying; chats work offline)",
                        None => "connection unknown",
                    }
                ),
                (None, Some(pid)) => {
                    format!("pid {pid} holds the state folder but does not answer yet")
                }
                (None, None) => "no".to_owned(),
            },
        );
        if let Ok(s) = &self.service
            && s.registration != Registration::None
        {
            line("Logs", s.logs.clone());
        }
        out
    }
}

fn running_text(running: Option<bool>) -> &'static str {
    match running {
        Some(true) => "running",
        Some(false) => "not running",
        None => "state unknown",
    }
}

pub async fn status(cfg: &DaemonConfig, service: anyhow::Result<&Service<'_>>) -> Status {
    let hub_url = cfg
        .hub_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_owned);
    let hub = match &hub_url {
        Some(u) => Some(
            tokio::time::timeout(Duration::from_secs(5), crate::enroll::discover(u))
                .await
                .map_err(|_| "timed out".to_owned())
                .and_then(|r| r.map_err(|e| format!("{e:#}")))
                .map(|h| h.version),
        ),
        None => None,
    };
    let seen = attach::look(cfg).await;
    let mut node_id = None;
    let mut name = cfg.display_name();
    let daemon = match seen.answer {
        Some(a) => {
            let st = crate::ipc::request(&a.socket, &crate::ipc::IpcRequest::Status)
                .await
                .ok()
                .filter(|r| r.ok)
                .map(|r| r.result);
            if let Some(st) = &st {
                node_id = st["node_id"]
                    .as_str()
                    .and_then(|s| s.parse::<NodeId>().ok());
                if let Some(n) = st["name"].as_str() {
                    name = n.to_owned();
                }
            }
            Some(DaemonState {
                pid: a.ping.pid,
                build: a.ping.version,
                socket: a.socket,
                hub_online: st.and_then(|s| s["hub_online"].as_bool()),
            })
        }
        None => None,
    };
    if node_id.is_none() && cfg.local_cache_path().exists() {
        node_id = match LocalCache::open(&cfg.local_cache_path()).await {
            Ok(c) => c.node_id().await.ok().flatten(),
            Err(_) => None,
        };
    }
    let holder_pid = match seen.lock {
        attach::Lock::Held(h) if daemon.is_none() => Some(h.map_or(0, |h| h.pid)),
        _ => None,
    };
    let service = match service {
        Ok(s) => Ok(ServiceState {
            registration: s.registration(),
            // Nothing to ask about when nothing is registered.
            running: (s.registration() != Registration::None)
                .then(|| s.running())
                .flatten(),
            kind: s.kind().name(),
            path: s.path().to_owned(),
            logs: s.logs(),
        }),
        Err(e) => Err(format!("{e:#}")),
    };
    Status {
        settings_path: cfg.config_path(),
        hub_url,
        hub,
        name,
        node_id,
        service,
        daemon,
        holder_pid,
    }
}

// ---------------------------------------------------------------------------------------
// leave
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveService {
    Removed(PathBuf),
    /// Nothing of ours was registered.
    None,
    /// Someone else's: left alone.
    Elsewhere(PathBuf),
    /// No service manager here.
    NoManager,
}

#[derive(Clone, Debug)]
pub struct Left {
    pub service: LeaveService,
    /// The Hub and this computer's identity were dropped (`forget`).
    pub forgotten: bool,
    /// A turnoutd still runs (not the service: by hand or in the app).
    pub still_running: Option<u32>,
}

/// Stop the service and remove it. `forget`: also drop the Hub address, the name and roles
/// `join` saved, and this computer's identity (`node.key`, `local_cache.db`).
pub async fn leave(
    cfg: &DaemonConfig,
    forget: bool,
    service: Option<&Service<'_>>,
) -> anyhow::Result<Left> {
    let step = match service {
        None => LeaveService::NoManager,
        Some(s) => match s.registration() {
            Registration::Elsewhere(p) => LeaveService::Elsewhere(p),
            Registration::None => LeaveService::None,
            Registration::Ours => {
                s.remove()?;
                LeaveService::Removed(s.path().to_owned())
            }
        },
    };
    // The service stops with `disable --now`; give it a moment to let go of the state folder.
    let mut seen = attach::look(cfg).await;
    if matches!(step, LeaveService::Removed(_)) {
        for _ in 0..40 {
            if seen.answer.is_none() && seen.lock == attach::Lock::Free {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            seen = attach::look(cfg).await;
        }
    }
    let still_running = match (&seen.answer, &seen.lock) {
        (Some(a), _) => Some(a.ping.pid),
        (None, attach::Lock::Held(h)) => Some(h.as_ref().map_or(0, |h| h.pid)),
        _ => None,
    };
    if forget {
        if let Some(pid) = still_running {
            anyhow::bail!(
                "a turnoutd (pid {pid}) still runs on this computer's state; stop it first \
                 (quit the Turnout app, or stop what you started by hand), then `turnoutd leave --forget`"
            );
        }
        let config_path = cfg.config_path();
        let mut table = read_node_toml(&config_path)?;
        table.remove("hub_url");
        table.remove("node_name");
        table.remove("run_chats");
        table.remove("host_sandboxes");
        write_node_toml(&config_path, &table)?;
        for f in [
            cfg.node_key_path(),
            cfg.local_cache_path(),
            cfg.state_dir().join("local_cache.db-wal"),
            cfg.state_dir().join("local_cache.db-shm"),
        ] {
            match std::fs::remove_file(&f) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => anyhow::bail!("cannot remove {}: {e}", f.display()),
            }
        }
    }
    Ok(Left {
        service: step,
        forgotten: forget,
        still_running,
    })
}

impl Left {
    pub fn render(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        match &self.service {
            LeaveService::Removed(p) => {
                let _ = writeln!(
                    out,
                    "Stopped turnoutd and removed its service ({}).",
                    p.display()
                );
            }
            LeaveService::None => {
                let _ = writeln!(out, "No service of turnoutd is registered.");
            }
            LeaveService::Elsewhere(p) => {
                let _ = writeln!(
                    out,
                    "The service ({}) is set up outside turnoutd (a NixOS or home-manager module, a \
                     package), so it is left as it is. Turn it off where it is configured, \
                     e.g. `systemctl --user disable --now turnoutd`.",
                    p.display()
                );
            }
            LeaveService::NoManager => {
                let _ = writeln!(
                    out,
                    "This computer has no service manager turnoutd knows; there is no service to remove."
                );
            }
        }
        if let Some(pid) = self.still_running {
            let _ = writeln!(
                out,
                "A turnoutd (pid {pid}) still runs here, not as a service: stop it where you started it."
            );
        }
        if self.forgotten {
            let _ = writeln!(
                out,
                "Forgot the Hub and this computer's identity. The Hub still lists the computer \
                 (offline): remove it under Nodes."
            );
        } else {
            let _ = writeln!(
                out,
                "This computer is still known to the Hub. `turnoutd join <hub-url>` runs it again; \
                 `turnoutd leave --forget` also drops the Hub and its identity."
            );
        }
        out
    }
}

impl Joined {
    pub fn render(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Joined {} as \"{}\"{}.",
            self.hub_url,
            self.name,
            self.node_id
                .map(|id| format!(" (node {id})"))
                .unwrap_or_default()
        );
        let _ = writeln!(out, "  settings  {}", self.settings_path.display());
        let _ = writeln!(out, "  identity  {}", self.key_path.display());
        match &self.service {
            ServiceStep::Skipped => {
                let _ = writeln!(
                    out,
                    "Nothing registered (--no-service). Run `turnoutd run` to connect; \
                     `turnoutd join` again without the flag to run it in the background."
                );
            }
            ServiceStep::Registered { path, logs } => {
                let _ = writeln!(out, "  service   {} (enabled, running)", path.display());
                let _ = writeln!(out, "  logs      {logs}");
                if crate::service::lingering() == Some(false) {
                    let _ = writeln!(
                        out,
                        "It stops when you log out. To keep it running: `loginctl enable-linger $USER`."
                    );
                }
                let _ = writeln!(
                    out,
                    "turnoutd runs in the background now; this terminal is free. The Turnout app \
                     on this computer uses it (Settings -> This computer)."
                );
            }
            ServiceStep::Elsewhere { path } => {
                let _ = writeln!(
                    out,
                    "A service for turnoutd already exists ({}), set up by your system configuration, \
                     so only the settings were written. (Re)start it: `systemctl --user restart turnoutd`.",
                    path.display()
                );
            }
        }
        if !self.connected {
            let _ = writeln!(
                out,
                "A turnoutd was already running here; it picks up the settings when it restarts."
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hub_address_is_checked() {
        assert_eq!(
            normalize_hub_url(" https://turnout.example.com/ ").unwrap(),
            "https://turnout.example.com"
        );
        assert_eq!(
            normalize_hub_url("http://10.0.0.5:7878").unwrap(),
            "http://10.0.0.5:7878"
        );
        for bad in ["", "turnout.example.com", "ftp://x.test", "http://"] {
            let e = normalize_hub_url(bad).unwrap_err().to_string();
            assert!(
                e.contains("address") || e.contains("http"),
                "{bad:?} gave {e}"
            );
        }
    }

    fn cfg(dir: &std::path::Path) -> DaemonConfig {
        let mut c = DaemonConfig::for_home(dir);
        c.hub_url = None;
        c.api_token = None;
        c
    }

    #[tokio::test]
    async fn an_unreachable_hub_says_what_to_check() {
        let dir = tempfile::tempdir().unwrap();
        let e = join(
            cfg(dir.path()),
            JoinOptions {
                hub_url: "http://127.0.0.1:9".into(),
                join_token: Some("t".into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("cannot reach the Hub at http://127.0.0.1:9"),
            "{e}"
        );
        assert!(e.contains("browser"), "{e}");
        // Nothing was written.
        assert!(!dir.path().join(crate::config::FILE).exists());
        assert!(!dir.path().join("node.key").exists());
    }

    #[tokio::test]
    async fn leave_forget_drops_what_join_wrote_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let c = cfg(dir.path());
        let mut t = toml::Table::new();
        t.insert("hub_url".into(), "http://h".into());
        t.insert("node_name".into(), "box".into());
        t.insert("run_chats".into(), false.into());
        t.insert("host_sandboxes".into(), false.into());
        t.insert("cas_debounce_ms".into(), 500.into());
        write_node_toml(&c.config_path(), &t).unwrap();
        std::fs::write(c.node_key_path(), [0u8; 32]).unwrap();
        std::fs::write(c.local_cache_path(), b"x").unwrap();

        let left = leave(&c, true, None).await.unwrap();
        assert!(left.forgotten);
        assert_eq!(left.service, LeaveService::NoManager);
        let saved = read_node_toml(&c.config_path()).unwrap();
        assert!(!saved.contains_key("hub_url"));
        assert!(!saved.contains_key("node_name"));
        assert!(!saved.contains_key("run_chats"));
        assert_eq!(
            saved
                .get("cas_debounce_ms")
                .and_then(toml::Value::as_integer),
            Some(500)
        );
        assert!(!c.node_key_path().exists());
        assert!(!c.local_cache_path().exists());
        assert!(left.render().contains("remove it under Nodes"));
    }

    #[tokio::test]
    async fn leave_removes_our_unit_only() {
        use crate::service::tests::{Fake, service};
        let dir = tempfile::tempdir().unwrap();
        let c = cfg(&dir.path().join("home"));
        let ctl = Fake::default();
        let svc = service(dir.path(), &ctl);
        svc.install().unwrap();

        let left = leave(&c, false, Some(&svc)).await.unwrap();
        assert_eq!(left.service, LeaveService::Removed(svc.path().to_owned()));
        assert!(!left.forgotten);
        assert!(!svc.path().exists());
        let left = leave(&c, false, Some(&svc)).await.unwrap();
        assert_eq!(left.service, LeaveService::None);
    }

    #[tokio::test]
    async fn status_of_a_computer_that_never_joined() {
        let dir = tempfile::tempdir().unwrap();
        let c = cfg(dir.path());
        let s = status(&c, Err(anyhow::anyhow!("no service manager"))).await;
        assert!(!s.healthy());
        let text = s.render();
        assert!(text.contains("Hub       not set"), "{text}");
        assert!(text.contains("has not joined a Hub yet"), "{text}");
        assert!(text.contains("Running   no"), "{text}");
        assert!(text.contains("no service manager"), "{text}");
    }
}
