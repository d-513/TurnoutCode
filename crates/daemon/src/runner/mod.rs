//! `runner` role (blueprint §3–§8). OWNER: W4.
//!
//! [`Runner`] ties the subsystems together and implements the runner half of
//! `HubRequest` handling (`StartBlock`, `ResolvePermission`, `CancelBlock`,
//! `Snapshot`, `FlushAndRelease`, `RevokeLease`, `FastForward`, `EditBranch`, `ResetBranch`,
//! `PtyResize`, `OpenTerminal`, `CloseTerminal`, `StopPort`, `StartApp`, `StopApp`, `DesktopTake`) plus
//! hub-opened `Pty` / `Vnc` /
//! `Tcp` streams.

pub mod acp;
pub mod agents;
pub mod apps;
pub mod artifacts;
pub mod bg;
pub mod browser;
pub mod cas_sync;
pub mod check;
mod cleanup;
mod codegraph;
pub mod credentials;
pub mod dashboards;
pub mod desktop;
mod edit;
mod follow;
pub mod git;
pub mod git_proxy;
pub mod lsp;
mod media;
pub mod memory;
pub mod netns;
pub mod nixenv;
mod oneshot;
mod open;
pub mod ports;
pub mod procs;
pub mod profile;
pub mod pty;
pub mod publish;
pub mod questions;
pub(crate) mod readonly;
mod reconcile;
mod rename;
pub mod scip;
mod steps;
pub mod stream;
mod switch;
pub mod sync_state;
pub mod terminals;
pub mod tools;
pub mod tunnels;
pub mod workspace;

use crate::{
    config::DaemonConfig,
    hub_client::{HubLink, rpc_err},
    local_cache::LocalCache,
};
use acp::{AcpManager, AcpStart, AgentConfig, SessionEmitter, TurnEnded};
use cas_sync::{CasSync, LeaseRevoked};
use git_proxy::GitProxy;
use memory::{AgentMemory, Input};
use profile::{MaterializedProfile, ProfileMode};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    ids::{BlockId, ProjectId},
    model::{HarnessKind, IsolationTier, PermissionMode, Project, SessionPayload, StepKind},
    rpc::{
        DaemonEvent, DaemonRequest, DaemonResponse, HubRequest, HubResponse, RpcResult,
        StartBlockSpec, StreamHeader, rpc_error_codes as codes,
    },
};
use workspace::{WorkspaceInfo, WorkspaceManager};

/// Runtime state of a block running on this node.
#[derive(Clone)]
pub struct BlockState {
    pub project: Project,
    pub branch: String,
    /// The step of its current turn; `reconcile` for a chat that finishes a merge.
    pub step: Option<StepKind>,
    pub workspace: WorkspaceInfo,
    pub lease_epoch: i64,
    pub acp: AcpStart,
    /// Turnout's reviewer of a task: changes nothing, and its turns don't run the check.
    pub reviewer: bool,
    /// Allow this chat's agent to use Turnout's built-in browser (`browser_*`).
    pub use_browser: bool,
    /// Mutually exclusive desktop CUA mode (`off`, `isolated`, or `host`).
    pub desktop_mode: turnout_protocol::desktop::DesktopMode,
    /// Whether Code Graph is enabled for this chat's project (gates `code_*` MCP tools).
    pub codegraph_enabled: bool,
}

pub struct Runner {
    tier: IsolationTier,
    /// Every chat's private folder ([`credentials`]).
    credentials: credentials::Credentials,
    link: HubLink,
    cache: LocalCache,
    pub workspaces: WorkspaceManager,
    pub acp: Arc<AcpManager>,
    pub cas: Arc<CasSync>,
    /// The projects' artifacts folders.
    pub artifacts: Arc<artifacts::Artifacts>,
    pub git_proxy: GitProxy,
    blocks: Mutex<HashMap<BlockId, BlockState>>,
    /// Chats whose `setup_cmd` is running; their agent starts afterwards.
    setups: Arc<Mutex<HashMap<BlockId, CancellationToken>>>,
    /// Chats can share a folder. One at a time gets it ready, and one runs its `setup_cmd`.
    preparing: OnePer<(ProjectId, String)>,
    setting_up: OnePer<PathBuf>,
    /// The Nix environments of the folders ([`nixenv`]).
    nix: nixenv::NixEnvs,
    /// The language servers of the folders ([`lsp`]).
    lsp: lsp::Lsps,
    /// Turnout's own tools, for the agents.
    tools: tools::ToolServer,
    /// Where chats post to dashboards ([`dashboards`]).
    dashboards: dashboards::Dashboards,
    /// The guide to dashboards, written at start (agents are pointed to it).
    skill: Option<PathBuf>,
    /// The Code Graph guide (`SKILL.md`), written at start (only referenced when Code Graph is enabled).
    codegraph_skill: Option<PathBuf>,
    /// `TURNOUT_LSP_PATH` for finding shipped language servers / SCIP indexers like `rust-analyzer`.
    shipped_lsp: Option<String>,
    /// One change of branch at a time ([`switch`]).
    switching: tokio::sync::Mutex<()>,
    /// Folders of other branches that chats have open ([`open`]).
    opened: Mutex<HashMap<BlockId, Vec<WorkspaceInfo>>>,
    /// Chats that ended a turn with their folder on another branch while others worked in it.
    strays: Mutex<HashSet<BlockId>>,
    /// How big folders are ([`cleanup`]).
    sizes: Arc<cleanup::Sizes>,
    /// The repo's check, per branch ([`check`]).
    checks: check::Checks,
    /// Folders as reviewers found them ([`readonly`]).
    reviewing: Mutex<HashMap<BlockId, (PathBuf, readonly::Before)>>,
    /// The chats' browsers ([`browser`]).
    pub browsers: Arc<browser::Browsers>,
    /// The chats' screens ([`desktop`]).
    pub desktops: Arc<desktop::Desktops>,
    /// The chats' ports and processes ([`ports`]).
    pub ports: Arc<ports::Ports>,
    /// Commands of `.turnout.toml` that run in the background ([`apps`]).
    pub apps: Arc<apps::Apps>,
    /// Chat-scoped ad-hoc background commands ([`bg`]).
    pub bg: Arc<bg::BgProcesses>,
    /// Shells on branches' folders ([`terminals`]).
    pub terminals: Arc<terminals::Terminals>,
}

/// What a chat's folder needs before its agent starts ([`Runner::prepare_env`]).
#[derive(Default)]
struct Prep {
    /// The Nix environment to make: where it comes from and its cache key.
    nix: Option<(nixenv::Choice, String)>,
    /// The `setup_cmd` to run and the key to remember it under.
    setup: Option<(String, String)>,
}

/// A lock for each key.
#[derive(Clone)]
struct OnePer<K>(Arc<Mutex<HashMap<K, Arc<tokio::sync::Mutex<()>>>>>);

impl<K> Default for OnePer<K> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<K: Eq + std::hash::Hash> OnePer<K> {
    async fn lock(&self, key: K) -> tokio::sync::OwnedMutexGuard<()> {
        let one = self.0.lock().unwrap().entry(key).or_default().clone();
        one.lock_owned().await
    }
}

/// What a folder's `setup_cmd` is remembered under. The inode tells a checkout from a later one at
/// the same path.
fn setup_key(cwd: &Path) -> String {
    let inode = std::fs::metadata(cwd).map_or(0, |m| std::os::unix::fs::MetadataExt::ino(&m));
    format!("setup:{}:{inode}", cwd.display())
}

/// Run a `setup_cmd`, unless another chat was faster. `None`: there was nothing left to do.
/// `started` gets its process group.
async fn run_setup_once(
    folders: &OnePer<PathBuf>,
    cache: &LocalCache,
    (cmd, key): (&str, &str),
    (cwd, env): (&std::path::Path, &[(String, String)]),
    begin: impl AsyncFnOnce(),
    started: impl FnOnce(u32),
) -> Option<Result<String, String>> {
    let _one = folders.lock(cwd.to_owned()).await;
    if cache.meta_get(key).await.ok().flatten().as_deref() == Some(cmd) {
        return None;
    }
    begin().await;
    let result = workspace::run_setup_cmd(cwd, cmd, env, started).await;
    if result.is_ok()
        && let Err(e) = cache.meta_set(key, cmd).await
    {
        tracing::warn!(error = %e, "remembering setup failed");
    }
    Some(result)
}

impl Runner {
    pub async fn start(
        cfg: &DaemonConfig,
        link: HubLink,
        cache: LocalCache,
        shutdown: CancellationToken,
    ) -> anyhow::Result<Arc<Self>> {
        let store = turnout_cas::BlobStore::open(cfg.blob_dir()).await?;
        let git_proxy = GitProxy::start(Arc::new(link.clone()), 0, shutdown.clone()).await?;
        let (turn_tx, turn_rx) = mpsc::unbounded_channel();
        // It has to exist for the tools to call it, and they to be one of its fields.
        let (handle, weak) = tokio::sync::oneshot::channel();
        let dashboards = dashboards::Dashboards::new(link.clone());
        let tools = tools::ToolServer::start(weak, dashboards.clone(), shutdown.clone()).await?;
        let skill = match dashboards::write_skill(&cfg.state_dir()) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "writing the guide to dashboards failed");
                None
            }
        };
        let codegraph_skill = match codegraph::write_skill(&cfg.state_dir()) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "writing the Code Graph guide failed");
                None
            }
        };
        let shipped_lsp = crate::config::var("lsp_path");
        let debounce = Duration::from_millis(cfg.cas_debounce_ms);
        let artifacts = artifacts::Artifacts::new(
            store.clone(),
            link.clone(),
            cache.clone(),
            debounce,
            shutdown.clone(),
        );
        let ports = Arc::new(ports::Ports::new(cache.clone(), link.clone()).await?);
        let nix = nixenv::NixEnvs::new(cfg.state_dir().join("nixenv"));
        let setting_up = OnePer::default();
        // Chats' own networks (`isolate_network`): this program is their helper, and their
        // agents reach the tool server and the Git proxy.
        ports.set_net_setup(netns::NetSetup {
            root: cfg.runtime_dir().join("net"),
            host_ports: vec![tools.port(), git_proxy.port()],
            helper: std::env::current_exe()
                .map(|p| vec![p.display().to_string()])
                .unwrap_or_default(),
        });
        ports.isolate(cfg.isolate_network);
        let desktops = desktop::Desktops::new(
            &cfg.runtime_dir(),
            cfg.state_dir().join("desktop"),
            link.clone(),
            Arc::downgrade(&ports),
            shutdown.clone(),
        );
        let apps = apps::Apps::new(
            link.clone(),
            cache.clone(),
            ports.clone(),
            desktops.clone(),
            nix.clone(),
            setting_up.clone(),
            cfg.state_dir().join("apps"),
        );
        let runner = Arc::new(Self {
            tier: cfg.isolation_tier,
            credentials: credentials::Credentials::new(
                profile::tmpfs_base().unwrap_or_else(|| cfg.profiles_dir()),
                cfg.isolation_tier == IsolationTier::Sandboxed,
                link.masker().clone(),
            ),
            link: link.clone(),
            cache: cache.clone(),
            workspaces: WorkspaceManager::new(
                cfg.code_root.clone(),
                cfg.isolation_tier,
                cache.clone(),
            ),
            acp: Arc::new(
                AcpManager::new(link.clone(), cache.clone(), turn_tx).with_store(store.clone()),
            ),
            cas: Arc::new(CasSync::new(store, link.clone(), cache.clone(), debounce)),
            artifacts,
            git_proxy,
            blocks: Default::default(),
            setups: Default::default(),
            preparing: Default::default(),
            setting_up: setting_up.clone(),
            lsp: lsp::Lsps::new(nix.clone()),
            nix: nix.clone(),
            tools,
            dashboards,
            skill,
            codegraph_skill,
            shipped_lsp,
            switching: Default::default(),
            opened: Default::default(),
            strays: Default::default(),
            sizes: Default::default(),
            checks: Default::default(),
            reviewing: Default::default(),
            browsers: browser::Browsers::new(
                cfg.state_dir().join("browser"),
                cfg.browser_path.clone(),
                cfg.isolation_tier == IsolationTier::Sandboxed,
                link.clone(),
                shutdown.clone(),
            ),
            desktops,
            apps,
            bg: bg::BgProcesses::new(ports.clone(), link.clone()),
            terminals: terminals::Terminals::new(
                link.clone(),
                cache,
                ports.clone(),
                nix,
                setting_up,
                cfg.pty_ring_bytes,
            ),
            ports: ports.clone(),
        });
        // A chat whose agent failed is done with its browser, its screen, and its background commands.
        let browsers = Arc::downgrade(&runner.browsers);
        let desktops = Arc::downgrade(&runner.desktops);
        let bg = Arc::downgrade(&runner.bg);
        let dashboards = runner.dashboards.clone();
        runner.acp.on_failed(move |id| {
            dashboards.close(id);
            if let Some(b) = browsers.upgrade() {
                b.close(id, false);
            }
            if let Some(d) = desktops.upgrade() {
                d.close(id);
            }
            if let Some(bg) = bg.upgrade() {
                bg.stop_chat(id);
            }
        });
        {
            let bg = runner.bg.clone();
            let stop = shutdown.clone();
            tokio::spawn(async move {
                stop.cancelled().await;
                bg.stop_all().await;
            });
        }
        // A command may have started (or stopped) a server.
        let p = Arc::downgrade(&ports);
        runner.acp.on_tool_done(move |_| {
            if let Some(p) = p.upgrade() {
                p.kick();
            }
        });
        tokio::spawn(Self::ports_loop(ports, shutdown.clone()));
        tokio::spawn(runner.dashboards.clone().deliver(shutdown.clone()));
        tokio::spawn(apps::stop_leftovers(runner.apps.leftovers()));
        let _ = handle.send(Arc::downgrade(&runner));
        // Blobs of Media events made while the Hub was away go up when it is back.
        {
            let weak = Arc::downgrade(&runner);
            let mut online = link.watch_online();
            let stop = shutdown.clone();
            tokio::spawn(async move {
                loop {
                    if *online.borrow_and_update() {
                        let Some(r) = weak.upgrade() else { break };
                        if let Err(e) = media::send_unsent(&r.link, &r.cas.store).await {
                            tracing::warn!(error = %e, "uploading kept blobs failed");
                        }
                    }
                    tokio::select! {
                        () = stop.cancelled() => break,
                        r = online.changed() => if r.is_err() { break },
                    }
                }
            });
        }
        let weak = Arc::downgrade(&runner);
        runner.artifacts.set_working(move |p| {
            let Some(r) = weak.upgrade() else {
                return vec![];
            };
            let ids: Vec<BlockId> = r
                .blocks
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, b)| b.project.id == p)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter().filter(|b| r.acp.is_busy(*b)).collect()
        });
        // Agents die with the daemon. Without this their chats would say "running" forever,
        // and keep their branches from being merged.
        for id in runner.cache.take_interrupted().await? {
            let why =
                "The node restarted while the agent was working. Retry sends the message again.";
            let emitter =
                SessionEmitter::new(id, runner.link.clone(), runner.cache.clone()).await?;
            emitter
                .note("stopped", "The agent stopped", false, why.into())
                .await;
            emitter
                .status(
                    turnout_protocol::model::BlockStatus::Failed,
                    Some("the node restarted while the agent was working".into()),
                )
                .await;
        }
        if let Err(e) = runner.report_interrupted_checks().await {
            tracing::warn!(error = %e, "reporting interrupted checks failed");
        }
        tokio::spawn(Self::turn_loop(Arc::downgrade(&runner), turn_rx));
        tokio::spawn(runner.cas.clone().unwatch_on(shutdown.clone()));
        tokio::spawn(runner.cas.clone().keep_tidy(shutdown));
        Ok(runner)
    }

    pub fn active_blocks(&self) -> Vec<BlockId> {
        self.acp.active_blocks()
    }

    /// Look at the chats' ports after each tool call (a little later, so that a burst is one look)
    /// and every [`ports::EVERY`] while any chat has a block.
    async fn ports_loop(ports: Arc<ports::Ports>, stop: CancellationToken) {
        loop {
            ports.scan().await;
            let wait = match ports.any() {
                true => ports::EVERY,
                false => Duration::from_secs(3600),
            };
            tokio::select! {
                () = stop.cancelled() => break,
                () = tokio::time::sleep(wait) => {}
                () = ports.kicked() => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        }
    }

    pub fn block(&self, id: BlockId) -> Option<BlockState> {
        self.blocks.lock().unwrap().get(&id).cloned()
    }

    fn blocks_on(&self, project_id: ProjectId, branch: &str) -> Vec<BlockId> {
        self.blocks
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, b)| b.project.id == project_id && b.branch == branch)
            .map(|(id, _)| *id)
            .collect()
    }

    fn is_branch_busy(&self, project_id: ProjectId, branch: &str) -> bool {
        self.blocks_on(project_id, branch)
            .iter()
            .any(|b| self.acp.is_busy(*b) || self.setups.lock().unwrap().contains_key(b))
            || self.is_open(project_id, branch)
    }

    fn worktree_of(&self, project_id: ProjectId, branch: &str) -> Option<PathBuf> {
        self.blocks
            .lock()
            .unwrap()
            .values()
            .find(|b| b.project.id == project_id && b.branch == branch)
            .map(|b| b.workspace.path.clone())
    }

    async fn worktree_path(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<PathBuf> {
        if let Some(p) = self.worktree_of(project_id, branch) {
            return Ok(p);
        }
        self.workspaces
            .get(project_id, branch)
            .await?
            .map(|w| w.path)
            .ok_or_else(|| anyhow::anyhow!("no workspace for {branch} on this node"))
    }

    /// After each ACP turn: diff stats + CAS sync.
    async fn turn_loop(this: std::sync::Weak<Self>, mut rx: mpsc::UnboundedReceiver<TurnEnded>) {
        // The chat waits for the first part only.
        let (tx, after) = mpsc::unbounded_channel();
        tokio::spawn(Self::after_turn_loop(this.clone(), after));
        while let Some(t) = rx.recv().await {
            let Some(this) = this.upgrade() else { break };
            this.put_back(t.block_id).await;
            if let Err(e) = this.close_all(t.block_id).await {
                tracing::warn!(block = %t.block_id, error = %e, "closing branches failed");
            }
            if let Err(e) = this.settle(t.block_id).await {
                tracing::warn!(block = %t.block_id, error = %e, "settling the folder failed");
            }
            // While the chat still counts as working: what it wrote is its own.
            if let Some(b) = this.block(t.block_id) {
                this.artifacts.flush(b.project.id).await;
            }
            drop(t.settled.lock().unwrap().take());
            let _ = tx.send(t);
        }
    }

    async fn after_turn_loop(
        this: std::sync::Weak<Self>,
        mut rx: mpsc::UnboundedReceiver<TurnEnded>,
    ) {
        while let Some(t) = rx.recv().await {
            let Some(this) = this.upgrade() else { break };
            let Some(b) = this.block(t.block_id) else {
                continue;
            };
            if let Ok((files, add, del, stat)) = git::diff_stats(&b.workspace.path).await {
                this.link
                    .emit(DaemonEvent::DiffStats {
                        block_id: t.block_id,
                        files_changed: files,
                        lines_added: add,
                        lines_deleted: del,
                    })
                    .await;
                if files > 0
                    && let Ok(em) =
                        SessionEmitter::new(t.block_id, this.link.clone(), this.cache.clone()).await
                {
                    em.emit(SessionPayload::Diff {
                        files_changed: files,
                        lines_added: add,
                        lines_deleted: del,
                        stat,
                        patch: None,
                    })
                    .await;
                }
            }
            // Manual sync: the turn's work shows as not synced until the user presses Sync.
            if this.cas.is_manual() {
                if let Err(e) = this
                    .cas
                    .scan(b.project.id, &b.branch, &b.workspace.path)
                    .await
                {
                    tracing::warn!(block = %t.block_id, error = %e, "looking for unsynced files failed");
                }
            } else {
                if let Err(e) = this
                    .cas
                    .sync_now(b.project.id, &b.branch, &b.workspace.path)
                    .await
                {
                    tracing::warn!(block = %t.block_id, error = %e, "post-turn cas sync failed");
                    if e.is::<LeaseRevoked>() {
                        this.stop_branch(b.project.id, &b.branch);
                    }
                }
                if let Err(e) = this
                    .cas
                    .publish_branches(b.project.id, &b.workspace.path)
                    .await
                {
                    tracing::warn!(block = %t.block_id, error = %e, "publishing branches failed");
                }
            }
            // Not after the user stopped it: that work is unfinished.
            if t.stop_reason != "cancelled" && !b.reviewer {
                this.want_check(t.block_id);
            }
            this.start_checks((!t.more).then_some(t.block_id));
        }
    }

    /// A reviewer changes nothing: what it changed anyway is undone, with a note in its chat.
    async fn put_back(&self, id: BlockId) {
        let Some((dir, before)) = self.reviewing.lock().unwrap().remove(&id) else {
            return;
        };
        let what = match readonly::put_back(&dir, &self.cas.store, &before).await {
            Ok(Some(w)) => w,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(block = %id, error = %e, "putting back what a reviewer changed failed");
                format!("Putting it back failed: {e:#}")
            }
        };
        if let Ok(em) = SessionEmitter::new(id, self.link.clone(), self.cache.clone()).await {
            let title = "A reviewer changes nothing: Turnout put the folder back";
            em.note("readonly", title, false, what).await;
        }
    }

    pub fn sandboxed(&self) -> bool {
        self.tier == IsolationTier::Sandboxed
    }

    /// The chat's folder, its credentials, and the agent's setup with its login.
    async fn chat_setup(
        &self,
        block_id: BlockId,
        harness: HarnessKind,
        artifacts: &Path,
        codegraph_enabled: bool,
    ) -> anyhow::Result<Option<Arc<MaterializedProfile>>> {
        let req = DaemonRequest::ChatSetup { block_id, harness };
        let setup = match self.link.request(req).await? {
            HubResponse::ChatSetup(s) => s.0,
            _ => anyhow::bail!("unexpected answer to ChatSetup"),
        };
        let (home, _) = self.credentials.open(block_id)?;
        self.credentials.give(block_id, setup.credentials.clone())?;
        if self.sandboxed() {
            self.credentials.set_git_identity(
                block_id,
                setup.git_name.clone(),
                setup.git_email.clone(),
            )?;
        }
        self.agent_profile(setup, harness, home, artifacts, codegraph_enabled)
            .await
    }

    /// The agent's setup with its login, for a session: in sandboxes written into `home`.
    async fn agent_profile(
        &self,
        setup: turnout_protocol::credentials::ChatSetup,
        harness: HarnessKind,
        home: PathBuf,
        artifacts: &Path,
        codegraph_enabled: bool,
    ) -> anyhow::Result<Option<Arc<MaterializedProfile>>> {
        if setup.profile.is_none() && setup.logins.is_empty() {
            return Ok(None);
        }
        let mut secret = setup.profile.unwrap_or_default();
        for l in setup.logins {
            self.credentials.masker.add(l.secrets());
            secret.env.extend(l.env);
            secret.files.extend(l.files);
        }
        let mode = ProfileMode::for_tier(self.tier);
        let cg_skill = codegraph_enabled
            .then_some(self.codegraph_skill.as_deref())
            .flatten();
        let note = artifacts::note(artifacts, self.skill.as_deref(), cg_skill);
        let p = tokio::task::spawn_blocking(move || {
            profile::materialize(&secret, harness, mode, &home, &note)
        })
        .await??;
        Ok(Some(Arc::new(p)))
    }

    /// Whether this chat may use Turnout's built-in browser (`browser_*`).
    pub(super) fn chat_allows_browser(&self, id: BlockId) -> bool {
        self.blocks
            .lock()
            .unwrap()
            .get(&id)
            .is_none_or(|b| b.use_browser)
    }

    /// Desktop CUA mode for this chat (`off`, `isolated`, or `host`). Fail-closed (`Off`).
    pub(super) fn chat_desktop_mode(&self, id: BlockId) -> turnout_protocol::desktop::DesktopMode {
        self.blocks
            .lock()
            .unwrap()
            .get(&id)
            .map_or(turnout_protocol::desktop::DesktopMode::Off, |b| {
                b.desktop_mode
            })
    }

    /// Whether this chat's project has Code Graph enabled (`code_*` tools).
    pub(super) fn chat_codegraph_enabled(&self, id: BlockId) -> bool {
        self.blocks
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|b| b.codegraph_enabled)
    }

    /// Variables of a chat's processes: its folder's, its ports, and its credentials.
    fn chat_env(&self, id: BlockId, ws: &WorkspaceInfo) -> Vec<(String, String)> {
        self.chat_env_for(id, ws, self.chat_desktop_mode(id))
    }

    fn chat_env_for(
        &self,
        id: BlockId,
        ws: &WorkspaceInfo,
        desktop_mode: turnout_protocol::desktop::DesktopMode,
    ) -> Vec<(String, String)> {
        // The folder's own tools first: what a chat gets by name wins.
        let mut env = self.nix.vars(&ws.path);
        env.extend(ws.env());
        env.extend(self.ports.env(id));
        env.extend(self.credentials.env(id));
        // Off: host display vars stay stripped. Isolated: private Sway paths. Host: explicit host display env.
        env.extend(self.desktops.env(id, desktop_mode));
        // Where to post to dashboards, for every agent whatever it supports.
        env.extend(self.dashboards.env(id, self.tools.port()));
        env
    }

    /// New variables reach a live agent through a new process that resumes its session: after
    /// this turn, or now if it is idle.
    fn refresh_agent_env(&self, id: BlockId) {
        let Some(b) = self.block(id) else { return };
        if !self.acp.can_move(id) {
            return;
        }
        if self.acp.is_busy(id) {
            let env = self.chat_env(id, &b.workspace);
            self.acp.relocate(
                id,
                acp::Place {
                    cwd: b.workspace.path.clone(),
                    env,
                },
            );
        } else {
            self.acp.stop(id);
        }
    }

    /// `HubRequest::StartBlock`: workspace, lease, hydrate, profile, watcher, ACP.
    pub async fn start_block(&self, spec: StartBlockSpec) -> anyhow::Result<()> {
        let block = &spec.block;
        if let Err(e) = self.cache.cache_block(block).await {
            tracing::warn!(error = %e, "caching block failed");
        }
        if let Err(e) = self.cache.set_block_active(block.id, true).await {
            tracing::warn!(error = %e, "caching block status failed");
        }
        self.cache.set_turn(block.id, spec.turn).await?;
        // Kept for reading while the Hub can't be reached (`local_view.rs`).
        if let Err(e) = self.cache.cache_project(&spec.project).await {
            tracing::warn!(error = %e, "caching project failed");
        }
        if !spec.again
            && let Err(e) = self
                .cache
                .cache_prompts(block.id, &spec.prompts, spec.step)
                .await
        {
            tracing::warn!(error = %e, "caching messages failed");
        }
        let emitter = SessionEmitter::new(block.id, self.link.clone(), self.cache.clone()).await?;
        if let Err(e) = self.free_branch(spec.project.id, &block.branch).await {
            emitter
                .status(
                    turnout_protocol::model::BlockStatus::Failed,
                    Some(format!("{e:#}")),
                )
                .await;
            return Err(e);
        }
        let ws = self.prepare(&spec).await?;
        self.ports.acquire(block.id, spec.project.id).await?;
        self.restore_open(&spec).await?;
        if block.reviewer {
            match readonly::note(&ws.path, &self.cas.store).await {
                Ok(b) => {
                    self.reviewing
                        .lock()
                        .unwrap()
                        .insert(block.id, (ws.path.clone(), b));
                }
                Err(e) => {
                    tracing::warn!(block = %block.id, error = %e, "noting the folder for a reviewer failed")
                }
            }
        }
        let attached: Vec<String> = spec
            .prompts
            .iter()
            .flat_map(|m| m.attachments.iter().cloned())
            .collect();
        if attached.is_empty() {
            let (artifacts, p, dir) = (
                self.artifacts.clone(),
                spec.project.id,
                ws.artifacts.clone(),
            );
            tokio::spawn(async move {
                if let Err(e) = artifacts.follow(p, &dir, false).await {
                    tracing::warn!(project = %p, error = %e, "following the artifacts failed");
                }
            });
        } else if let Err(e) = self
            .artifacts
            .ready(spec.project.id, &ws.artifacts, &attached)
            .await
        {
            let why = format!("{e:#}");
            emitter
                .note(
                    "artifacts",
                    "The attached files could not be fetched",
                    false,
                    why,
                )
                .await;
        }
        // An agent may have left the worktree on another branch. Not while it still has its
        // session: then that is where it is working.
        if !self
            .blocks_on(spec.project.id, &block.branch)
            .iter()
            .any(|b| self.acp.is_running(*b))
        {
            let on = workspace::return_to_branch(&ws.path, &block.branch).await;
            if on.as_deref() != Some(block.branch.as_str()) {
                let what = format!(
                    "This workspace is on {}, not on {}",
                    on.as_deref().unwrap_or("a detached commit"),
                    block.branch
                );
                let why = "There is uncommitted or unfinished work in it, so it was left as it is. \
                           Commit or stash it, then switch back.";
                emitter.note("branch", &what, false, why.into()).await;
            }
        }
        let profile = self
            .chat_setup(
                block.id,
                block.harness,
                &ws.artifacts,
                spec.codegraph_enabled,
            )
            .await?;
        if let Err(e) = self.cas.watch(spec.project.id, &block.branch, &ws.path) {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        // Before the agent runs: what is there now is not its doing.
        self.follow_branches(spec.project.id, &ws.path).await;
        let config = AgentConfig {
            permission_mode: block.permission_mode,
            step: spec.step,
            model: block.model.clone(),
            effort: block.effort,
        };
        let (tools_changed, desktop_mode_changed) = self
            .blocks
            .lock()
            .unwrap()
            .get_mut(&block.id)
            .map_or((false, false), |b| {
                let dm_changed = b.desktop_mode != block.desktop_mode;
                let changed = b.use_browser != block.use_browser
                    || dm_changed
                    || b.codegraph_enabled != spec.codegraph_enabled;
                b.use_browser = block.use_browser;
                b.desktop_mode = block.desktop_mode;
                b.codegraph_enabled = spec.codegraph_enabled;
                (changed, dm_changed)
            });
        if !block.use_browser {
            self.browsers.close(block.id, true);
        }
        if !block.desktop_mode.is_enabled() || desktop_mode_changed {
            self.desktops.close(block.id);
        }
        self.configure(block.id, config.clone());
        let mut input = Input {
            messages: spec.prompts.clone(),
            again: spec.again,
            turn: spec.turn,
            missed: None,
            dashboards: Some(spec.dashboards.clone()),
        };
        let news = self.credentials.take_news(block.id);
        if let Some(last) = input.messages.last_mut().filter(|_| !news.is_empty()) {
            last.text += &format!(
                "\n\n---\nFrom Turnout, not from the user: {}",
                news.join(" ")
            );
        }
        if let Some(m) = &spec.merge {
            let started = if self.is_branch_busy(spec.project.id, &block.branch) {
                Err(anyhow::anyhow!("another chat is working in this folder"))
            } else {
                let _one = self.switching.lock().await;
                reconcile::start_merge(&ws.path, &block.branch, m).await
            };
            if let Err(e) = started {
                tracing::warn!(block = %block.id, error = %e, "starting the merge failed");
                let todo = format!(
                    "\n\n---\nFrom Turnout, not from the user: the merge could not be started for \
                     you ({e:#}). See to that, then run `git fetch turnout {}` and `git merge {}`.",
                    m.git_ref, m.commit
                );
                if let Some(last) = input.messages.last_mut() {
                    last.text += &todo;
                }
            }
        }
        if spec.turn.is_some() {
            // What it would check is about to change.
            self.stop_check(spec.project.id, &block.branch, true);
        }
        if spec.turn.is_none() {
            // Nobody has said anything yet.
            emitter
                .status(turnout_protocol::model::BlockStatus::Completed, None)
                .await;
            return Ok(());
        }
        // Follow-up on a chat whose agent is still alive (idle after its last turn).
        if !tools_changed && self.acp.harness(block.id) == Some(block.harness) {
            let memory = AgentMemory::new(
                block.id,
                block.harness,
                self.link.clone(),
                self.cache.clone(),
            );
            if memory.catch_up_live(&mut input).await? {
                if let Some(b) = self.blocks.lock().unwrap().get_mut(&block.id) {
                    b.lease_epoch = spec.lease_epoch;
                    b.workspace = ws.clone();
                    b.step = spec.step;
                }
                if !input.messages.is_empty() || !self.acp.is_busy(block.id) {
                    self.acp.prompt(block.id, input)?;
                }
                return Ok(());
            }
            input.missed = None;
        }
        // Another agent, or one that has to forget what the user has taken back.
        self.acp.stop_and_wait(block.id).await;
        let acp_start = AcpStart {
            block_id: block.id,
            harness: block.harness,
            config,
            cwd: ws.path.clone(),
            env: self.chat_env_for(block.id, &ws, block.desktop_mode),
            profile,
            input,
            command: None,
            tools: Some(
                self.tools
                    .grant(block.id, !questions::asks_by_itself(block.harness)),
            ),
            artifacts: Some(ws.artifacts.clone()),
            skill: self.skill.clone(),
            codegraph_skill: spec
                .codegraph_enabled
                .then(|| self.codegraph_skill.clone())
                .flatten(),
        };
        self.blocks.lock().unwrap().insert(
            block.id,
            BlockState {
                project: spec.project.clone(),
                branch: block.branch.clone(),
                step: spec.step,
                workspace: ws,
                lease_epoch: spec.lease_epoch,
                acp: acp_start.clone(),
                reviewer: block.reviewer,
                use_browser: block.use_browser,
                desktop_mode: block.desktop_mode,
                codegraph_enabled: spec.codegraph_enabled,
            },
        );
        let prep = self.prepare_env(&acp_start.cwd, &emitter).await?;
        if prep.setup.is_some() || prep.nix.is_some() {
            self.run_prep(prep, acp_start, emitter);
            return Ok(());
        }
        if let Err(e) = self.acp.start(acp_start).await {
            emitter
                .status(
                    turnout_protocol::model::BlockStatus::Failed,
                    Some(format!("{e:#}")),
                )
                .await;
            return Err(e);
        }
        Ok(())
    }

    /// The folder of the branch in `spec`, created or brought up to date.
    async fn prepare(&self, spec: &StartBlockSpec) -> anyhow::Result<WorkspaceInfo> {
        self.prepare_folder(
            &spec.project,
            &spec.block.branch,
            spec.block.parent_branch.as_deref(),
            spec.restore_snapshot.as_ref(),
            spec.lease_epoch,
        )
        .await
    }

    /// The folder of `branch`, created or brought up to date, with `restore` laid over it, and
    /// held for the Hub's lease: what a chat or a command needs before it starts there.
    async fn prepare_folder(
        &self,
        project: &Project,
        branch: &str,
        parent: Option<&str>,
        restore: Option<&turnout_protocol::cas::CasManifest>,
        lease_epoch: i64,
    ) -> anyhow::Result<WorkspaceInfo> {
        let _one = self.preparing.lock((project.id, branch.to_owned())).await;
        let remote = self.git_proxy.url(project.id);
        let ws = self
            .workspaces
            .ensure(project, branch, parent, Some(&remote))
            .await?;
        if let Some(m) = restore {
            self.cas
                .restore(project.id, lease_epoch, &ws.path, m, ws.created)
                .await?;
        }
        let latest = restore.map(|m| m.seq).unwrap_or(0);
        self.cas
            .hold_lease(project.id, branch, lease_epoch, latest)
            .await?;
        // The branch may have moved on the Hub (merged into) while this worktree was idle.
        let may_be_behind = !ws.created || restore.is_some();
        if may_be_behind && !self.is_branch_busy(project.id, branch) {
            self.cas.catch_up(project.id, &ws.path, branch).await;
        }
        if let Some(node_id) = self.cache.node_id().await? {
            self.link
                .emit(DaemonEvent::WorkspaceReady(ws.to_wire(node_id)))
                .await;
        }
        Ok(ws)
    }

    /// Publish the branches of a checkout, now and whenever they change.
    async fn follow_branches(&self, project_id: ProjectId, path: &std::path::Path) {
        if let Err(e) = self.cas.publish_branches(project_id, path).await {
            tracing::warn!(error = %e, "publishing branches failed");
        }
        if let Err(e) = self.cas.watch_branches(project_id, path).await {
            tracing::warn!(error = %e, "can't watch for new branches");
        }
    }

    /// Push local branches from a newly imported folder to the Hub over `turnout` (iroh).
    /// Replaces Turnout's synthetic empty initial commit if the Hub has no real history yet;
    /// otherwise pushes non-destructively so `origin` commits on the Hub are never rewound.
    pub async fn seed_project_from_folder(
        &self,
        project_id: ProjectId,
        path: &std::path::Path,
    ) -> anyhow::Result<()> {
        if !self.link.is_online() || !path.join(".git").exists() {
            return Ok(());
        }
        // Only push if the local repo actually has commits.
        if !git::git_ok(path, &["rev-parse", "--verify", "--quiet", "HEAD"]).await {
            return Ok(());
        }
        let remote = self.git_proxy.url(project_id);
        workspace::ensure_remote(path, &remote).await?;
        let _ = git::git(path, &["fetch", "--quiet", workspace::TURNOUT_REMOTE]).await;
        let refs = git::git(
            path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("refs/remotes/{}/", workspace::TURNOUT_REMOTE),
            ],
        )
        .await
        .unwrap_or_default();
        let remote_refs: Vec<&str> = refs.lines().filter(|l| !l.is_empty()).collect();
        let hub_only_seed = if remote_refs.len() == 1 {
            let r = remote_refs[0];
            let parents = git::git(path, &["log", "-1", "--format=%P", r])
                .await
                .unwrap_or_default();
            let subj = git::git(path, &["log", "-1", "--format=%s", r])
                .await
                .unwrap_or_default();
            let files = git::git(path, &["ls-tree", "-r", "--name-only", r])
                .await
                .unwrap_or_default();
            parents.trim().is_empty() && subj.trim() == "Initial commit" && files.trim().is_empty()
        } else {
            remote_refs.is_empty()
        };
        let mut args = vec!["push", "--quiet", "--no-verify"];
        if hub_only_seed {
            args.push("--force");
        }
        args.extend([workspace::TURNOUT_REMOTE, "--all"]);
        if let Err(e) = git::git(path, &args).await {
            if hub_only_seed {
                return Err(e);
            }
            // Non-force push may partially fail if some branches are behind origin; that's fine.
            tracing::debug!(%project_id, error = %e, "non-force seed push had non-ff branches");
        }
        Ok(())
    }

    /// Git allows a branch in one worktree only. If an agent switched the worktree of another
    /// branch to this one, switch it back.
    async fn free_branch(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        for w in self.cache.workspaces().await? {
            let path = PathBuf::from(&w.path);
            if w.project_id != project_id
                || w.branch == branch
                || w.kind != turnout_protocol::model::WorkspaceKind::Worktree
                || git::current_branch(&path).await.as_deref() != Some(branch)
            {
                continue;
            }
            anyhow::ensure!(
                !self.is_branch_busy(project_id, &w.branch),
                "{branch} is checked out in the workspace of {}, where a chat is working. \
                 Wait for it to finish, then try again.",
                w.branch
            );
            let on = workspace::return_to_branch(&path, &w.branch).await;
            anyhow::ensure!(
                on.as_deref() != Some(branch),
                "{branch} is checked out in the workspace of {} with uncommitted changes. \
                 Commit them there, then try again.",
                w.branch
            );
        }
        Ok(())
    }

    /// What has to happen before the agent starts in `cwd`: the folder's Nix environment
    /// ([`nixenv`]) and its `setup_cmd` (unless this very command already succeeded in this
    /// checkout; the key remembers that). An environment that is already made is only said.
    async fn prepare_env(
        &self,
        cwd: &std::path::Path,
        emitter: &SessionEmitter,
    ) -> anyhow::Result<Prep> {
        let cfg = match workspace::load_repo_config(cwd).await {
            Ok(c) => c,
            Err(e) => {
                let title = ".turnout.toml has a mistake, so it was ignored";
                emitter.note("config", title, false, e).await;
                return Ok(Prep::default());
            }
        };
        let mut prep = Prep::default();
        if let Some(choice) = nixenv::choose(&cfg.env, cwd) {
            let key = nixenv::key(&choice, &cfg.env, cwd);
            if self.nix.is_ready(cwd, &key) {
                let title = format!("Using {}", choice.describe());
                emitter.note("env", &title, true, String::new()).await;
            } else {
                prep.nix = Some((choice, key));
            }
        }
        let Some(cmd) = cfg.setup_cmd.filter(|c| !c.trim().is_empty()) else {
            return Ok(prep);
        };
        let key = setup_key(cwd);
        let done = self.cache.meta_get(&key).await?;
        prep.setup = (done.as_deref() != Some(cmd.as_str())).then_some((cmd, key));
        Ok(prep)
    }

    /// Make the environment and run `setup_cmd` (inside it), then start the agent. In the
    /// background: installs and a first Nix build can take far longer than the Hub waits for
    /// `StartBlock`. The agent starts even if either fails, since it can often fix that; the
    /// chat shows what happened and the next one tries again.
    fn run_prep(&self, prep: Prep, mut start: AcpStart, emitter: SessionEmitter) {
        let id = start.block_id;
        let cancel = CancellationToken::new();
        self.setups.lock().unwrap().insert(id, cancel.clone());
        let (setups, acp, cache) = (self.setups.clone(), self.acp.clone(), self.cache.clone());
        let folders = self.setting_up.clone();
        let ports = self.ports.clone();
        let nix = self.nix.clone();
        tokio::spawn(async move {
            use turnout_protocol::model::BlockStatus;
            emitter.status(BlockStatus::Running, None).await;
            if let Some((choice, key)) = prep.nix {
                let before = nix.vars(&start.cwd);
                let what = choice.describe();
                let working = format!("Preparing {what}");
                emitter
                    .note_status("env", &working, "in_progress", String::new())
                    .await;
                let (tx, mut rx) = mpsc::unbounded_channel();
                let said = async {
                    while let Some(t) = rx.recv().await {
                        emitter.note_status("env", &working, "in_progress", t).await;
                    }
                };
                let made = nix.resolve(&start.cwd, &choice, &key, tx);
                let result = tokio::select! {
                    (r, ()) = async { tokio::join!(made, said) } => r,
                    () = cancel.cancelled() => return,
                };
                match result {
                    Ok(vars) => {
                        start.env = nixenv::swap(start.env, &before, &vars);
                        emitter
                            .note("env", &format!("Using {what}"), true, String::new())
                            .await;
                    }
                    Err(e) => {
                        // A new start tries again; nothing of an old environment is left.
                        start.env = nixenv::swap(start.env, &before, &[]);
                        emitter
                            .note("env", &e.title(&what), false, e.detail())
                            .await;
                    }
                }
            }
            if let Some((cmd, key)) = prep.setup {
                let title = format!("Setup: {cmd}");
                let begin = async || {
                    let out = String::new();
                    emitter
                        .note_status("setup", &title, "in_progress", out)
                        .await
                };
                let folder = (start.cwd.as_path(), start.env.as_slice());
                let result = tokio::select! {
                    r = run_setup_once(&folders, &cache, (&cmd, &key), folder, begin, |g| {
                        ports.groups.add(id, g as i32)
                    }) => r,
                    () = cancel.cancelled() => return,
                };
                match result {
                    Some(Ok(out)) => emitter.note("setup", &title, true, out).await,
                    Some(Err(out)) => emitter.note("setup", &title, false, out).await,
                    None => {}
                }
            }
            if cancel.is_cancelled() {
                return;
            }
            let started = acp.start(start).await;
            if cancel.is_cancelled() {
                acp.stop(id);
                return;
            }
            setups.lock().unwrap().remove(&id);
            if let Err(e) = started {
                emitter
                    .status(BlockStatus::Failed, Some(format!("{e:#}")))
                    .await;
            }
        });
    }

    fn stop_block(&self, block_id: BlockId) {
        if let Some(s) = self.setups.lock().unwrap().remove(&block_id) {
            s.cancel();
        }
        self.acp.stop(block_id);
        self.bg.stop_chat(block_id);
        self.ports.leave(block_id);
        self.browsers.close(block_id, true);
        self.desktops.close(block_id);
        self.blocks.lock().unwrap().remove(&block_id);
        self.opened.lock().unwrap().remove(&block_id);
        self.credentials.close(block_id);
        self.dashboards.close(block_id);
    }

    /// Have the block's live session, if it has one, work like this from its next turn on.
    fn configure(&self, id: BlockId, config: AgentConfig) {
        if let Some(b) = self.blocks.lock().unwrap().get_mut(&id) {
            // `agy` is told on its command line never to ask, so only a new process asks again.
            let unguarded =
                |c: &AgentConfig| c.permission_mode == PermissionMode::Bypass && !c.plan_mode();
            let outdated = b.acp.harness == HarnessKind::Antigravity
                && unguarded(&b.acp.config) != unguarded(&config);
            if outdated && self.acp.is_busy(id) {
                return; // comes again with the next message
            }
            b.acp.config = config.clone();
            if outdated {
                self.acp.stop(id);
            }
        }
        self.acp.configure(id, config);
    }

    /// The chat goes on elsewhere: end its agent quietly, then sync the branch.
    async fn leave(&self, id: BlockId, project_id: ProjectId, branch: &str) -> RpcResult<()> {
        if let Some(s) = self.setups.lock().unwrap().remove(&id) {
            s.cancel();
        }
        self.acp.stop_and_wait(id).await;
        self.bg.stop_chat_now(id).await;
        self.sync_open(id).await;
        self.stop_block(id);
        if let Err(e) = self.cache.set_block_active(id, false).await {
            tracing::warn!(error = %e, "caching block status failed");
        }
        let wt = self
            .worktree_path(project_id, branch)
            .await
            .map_err(|e| rpc_err(codes::NOT_FOUND, e))?;
        workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
            .await
            .map_err(|e| rpc_err(codes::INTERNAL, e))?;
        self.cas
            .sync_now(project_id, branch, &wt)
            .await
            .map_err(map_sync_err)?;
        Ok(())
    }

    fn stop_branch(&self, project_id: ProjectId, branch: &str) {
        self.apps
            .stop_branch(project_id, branch, apps::LEFT_THE_NODE);
        let (terms, branch_) = (self.terminals.clone(), branch.to_owned());
        tokio::spawn(async move { terms.close_branch(project_id, &branch_).await });
        self.stop_check(project_id, branch, false);
        for b in self.blocks_on(project_id, branch) {
            self.stop_block(b);
        }
    }

    /// The agent for a one-shot job (commit message, chat title) with its login; the folder holds
    /// the login's files and must live until the session is over.
    async fn helper_asked(
        &self,
        project_id: ProjectId,
        wt: &Path,
        harness: HarnessKind,
        model: Option<String>,
        effort: Option<turnout_protocol::model::Effort>,
        setup: Option<turnout_protocol::rpc::Json<turnout_protocol::credentials::ChatSetup>>,
    ) -> RpcResult<(oneshot::Asked, Option<credentials::ChatFolder>)> {
        let mut login_folder = None;
        let profile = match setup {
            Some(setup) => {
                let artifacts = self
                    .workspaces
                    .artifacts_dir(project_id, wt)
                    .await
                    .map_err(map_sync_err)?;
                // A folder of its own for the files of the login, gone afterwards.
                let folder = credentials::ChatFolder::create(
                    &self.credentials.base(),
                    &format!("oneshot-{}", uuid::Uuid::now_v7()),
                    self.sandboxed(),
                )
                .map_err(|e| rpc_err(codes::INTERNAL, e))?;
                let p = self
                    .agent_profile(setup.0, harness, folder.home(), &artifacts, false)
                    .await
                    .inspect_err(|e| tracing::warn!(error = %format!("{e:#}"), "no login for a one-shot agent"))
                    .ok()
                    .flatten();
                if p.is_some() {
                    login_folder = Some(folder);
                }
                p
            }
            None => None,
        };
        let asked = oneshot::Asked {
            harness,
            profile,
            model,
            effort,
            command: None,
        };
        Ok((asked, login_folder))
    }

    pub async fn handle(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, e);
        let not_found = |e: anyhow::Error| rpc_err(codes::NOT_FOUND, e);
        match req {
            HubRequest::StartBlock(spec) => {
                self.start_block(spec).await.map_err(internal)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::StartApp(spec) => {
                use apps::AppError;
                let run = self.start_app(*spec).await.map_err(|e| match e {
                    AppError::NotFound(m) => rpc_err(codes::NOT_FOUND, anyhow::anyhow!(m)),
                    AppError::Busy(m) => rpc_err(codes::BUSY, anyhow::anyhow!(m)),
                    AppError::Invalid(m) => rpc_err(codes::UNSUPPORTED, anyhow::anyhow!(m)),
                    AppError::Internal(e) => internal(e),
                })?;
                Ok(DaemonResponse::App(run))
            }
            HubRequest::StopApp { run_id, forget } => {
                let run = self.apps.stop(run_id, forget).await.map_err(|e| match e {
                    apps::AppError::NotFound(m) => rpc_err(codes::NOT_FOUND, anyhow::anyhow!(m)),
                    e => internal(e.into()),
                })?;
                Ok(DaemonResponse::App(run))
            }
            HubRequest::DesktopTake {
                block_id,
                taken,
                focus,
            } => {
                let state = self
                    .desktops
                    .take(block_id, taken, focus)
                    .await
                    .map_err(|e| rpc_err(codes::NOT_FOUND, e))?;
                Ok(DaemonResponse::Desktop(state))
            }
            HubRequest::StopPort { block_id, port } => {
                if !self.ports.stop(block_id, port).await {
                    let why = format!("nothing of this chat listens on {port}");
                    return Err(rpc_err(codes::NOT_FOUND, anyhow::anyhow!(why)));
                }
                Ok(DaemonResponse::Ack)
            }
            HubRequest::BgOutput {
                block_id,
                id,
                lines,
            } => {
                let raw = self
                    .bg
                    .tail_output(block_id, &id, (lines as usize).clamp(1, 500))
                    .map_err(not_found)?;
                let output = self.link.masker().hide_text(&raw);
                Ok(DaemonResponse::BgOutput { output })
            }
            HubRequest::BgStop { block_id, id } => {
                self.bg.stop(block_id, &id).await.map_err(not_found)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::ResolvePermission {
                block_id,
                request_id,
                choice,
            } => {
                self.acp
                    .resolve_permission(block_id, &request_id, choice)
                    .map_err(not_found)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::AnswerQuestion {
                block_id,
                request_id,
                answer,
            } => {
                self.acp
                    .answer_question(block_id, &request_id, answer.0)
                    .map_err(not_found)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::CancelSubagent {
                block_id,
                session_id,
            } => {
                self.acp
                    .cancel_subagent(block_id, session_id)
                    .map_err(not_found)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::Steer { block_id, messages } => self
                .acp
                .steer(block_id, messages)
                .await
                .map(|()| DaemonResponse::Ack)
                .map_err(|why| rpc_err(codes::BUSY, why)),
            HubRequest::CancelBlock { block_id } => {
                let _ = self.acp.cancel(block_id);
                if let Some(b) = self.block(block_id) {
                    let _ = self
                        .cas
                        .sync_now(b.project.id, &b.branch, &b.workspace.path)
                        .await;
                }
                self.sync_open(block_id).await;
                self.stop_block(block_id);
                Ok(DaemonResponse::Ack)
            }
            HubRequest::Snapshot { project_id, branch } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                // The proxy's port changes on every daemon start.
                workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
                    .await
                    .map_err(internal)?;
                let out = self
                    .cas
                    .sync_now(project_id, &branch, &wt)
                    .await
                    .map_err(map_sync_err)?;
                if let Err(e) = self.cas.publish_branches(project_id, &wt).await {
                    tracing::warn!(error = %e, "publishing branches failed");
                }
                Ok(DaemonResponse::Snapshotted { seq: out.seq() })
            }
            HubRequest::FlushAndRelease {
                project_id,
                branch,
                lease_epoch,
            } => {
                if let Some(l) = self
                    .cache
                    .lease(project_id, &branch)
                    .await
                    .map_err(internal)?
                    && l.lease_epoch != lease_epoch
                {
                    return Err(rpc_err(
                        codes::STALE_EPOCH,
                        format!("local epoch {} != {lease_epoch}", l.lease_epoch),
                    ));
                }
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                if let Some(why) = switch::cant_leave(&wt, &branch).await {
                    return Err(rpc_err(codes::UNFINISHED, why));
                }
                // Their files are about to move: nothing may still run in them.
                self.apps
                    .stop_branch_now(project_id, &branch, apps::LEFT_THE_NODE)
                    .await;
                self.terminals.close_branch(project_id, &branch).await;
                for b in self.blocks_on(project_id, &branch) {
                    self.bg.stop_chat_now(b).await;
                }
                self.stop_branch(project_id, &branch);
                workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
                    .await
                    .map_err(internal)?;
                let out = self
                    .cas
                    .sync_now(project_id, &branch, &wt)
                    .await
                    .map_err(map_sync_err)?;
                self.cas
                    .push_branch(project_id, &branch, &wt)
                    .await
                    .map_err(internal)?;
                // The Hub has it all. What stays in the folder would be in the way when the
                // branch comes back with newer work.
                if let Err(e) = switch::leave_clean(&wt, &branch).await {
                    tracing::warn!(%branch, error = %e, "can't tidy up the folder of a released branch");
                }
                self.cas
                    .revoke(project_id, &branch)
                    .await
                    .map_err(internal)?;
                Ok(DaemonResponse::Snapshotted { seq: out.seq() })
            }
            HubRequest::RevokeLease {
                project_id,
                branch,
                new_epoch,
            } => {
                tracing::warn!(%branch, new_epoch, "lease revoked by hub (force unlock)");
                self.forget_open(project_id, &branch);
                self.stop_branch(project_id, &branch);
                self.cas
                    .revoke(project_id, &branch)
                    .await
                    .map_err(internal)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::FastForward {
                project_id,
                branch,
                commit,
            } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                if self.is_branch_busy(project_id, &branch) {
                    return Err(rpc_err(
                        codes::UNSUPPORTED,
                        "branch is active; not fast-forwarding",
                    ));
                }
                let here = git::current_branch(&wt).await.as_deref() == Some(branch.as_str());
                if here && !git::is_clean(&wt).await.map_err(internal)? {
                    return Err(rpc_err(
                        codes::UNSUPPORTED,
                        "worktree is dirty; not fast-forwarding",
                    ));
                }
                workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
                    .await
                    .map_err(internal)?;
                let _ = git::git(&wt, &["fetch", "--quiet", workspace::TURNOUT_REMOTE]).await;
                self.stop_check(project_id, &branch, true);
                self.cas
                    .follow(project_id, &wt, &branch, &commit)
                    .await
                    .map_err(internal)?;
                // Re-base the snapshot on the new commit, else moving this branch to another
                // node would check out the old one there.
                if let Err(e) = self.cas.sync_now(project_id, &branch, &wt).await {
                    tracing::warn!(%branch, error = %e, "snapshot after fast-forward failed");
                }
                Ok(DaemonResponse::Ack)
            }
            HubRequest::CommitBranch {
                project_id,
                branch,
                message,
            } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                if self.is_branch_busy(project_id, &branch) {
                    return Err(rpc_err(codes::UNSUPPORTED, "a chat is working on it"));
                }
                // The proxy's port changes on every daemon start.
                workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
                    .await
                    .map_err(internal)?;
                let commit = git::commit_all(&wt, &branch, &message).await.map_err(|e| {
                    let code = match e.is::<git::Unfinished>() {
                        true => codes::UNFINISHED,
                        false => codes::INTERNAL,
                    };
                    rpc_err(code, format!("{e:#}"))
                })?;
                self.cas
                    .push_branch(project_id, &branch, &wt)
                    .await
                    .map_err(internal)?;
                if let Err(e) = self.cas.sync_now(project_id, &branch, &wt).await {
                    tracing::warn!(%branch, error = %e, "snapshot after commit failed");
                }
                Ok(DaemonResponse::Committed { commit })
            }
            HubRequest::SuggestCommitMessage {
                project_id,
                branch,
                harness,
                model,
                effort,
                setup,
            } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                let mut asked = None;
                // Lives until the session is over.
                let mut login_folder = None;
                if let Some(harness) = harness {
                    let (a, f) = self
                        .helper_asked(project_id, &wt, harness, model, effort, setup)
                        .await?;
                    asked = Some(a);
                    login_folder = f;
                }
                let s = oneshot::suggest_commit(&wt, asked)
                    .await
                    .map_err(internal)?;
                drop(login_folder);
                Ok(DaemonResponse::CommitMessage(s))
            }
            HubRequest::SuggestChatTitle {
                project_id,
                branch,
                harness,
                model,
                effort,
                prompt,
                setup,
            } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                let (asked, login_folder) = self
                    .helper_asked(project_id, &wt, harness, model, effort, Some(setup))
                    .await?;
                let title = oneshot::suggest_title(&asked, &prompt).await;
                drop(login_folder);
                Ok(DaemonResponse::ChatTitle(title))
            }
            HubRequest::EditBranch {
                project_id,
                branch,
                lease_epoch,
                edits,
            } => {
                let stale = self
                    .edit_branch(project_id, &branch, lease_epoch, edits.0)
                    .await?;
                Ok(DaemonResponse::Edited { stale })
            }
            HubRequest::ResetBranch {
                project_id,
                branch,
                lease_epoch,
                manifest,
            } => {
                if let Some(l) = self
                    .cache
                    .lease(project_id, &branch)
                    .await
                    .map_err(internal)?
                    && l.lease_epoch != lease_epoch
                {
                    return Err(rpc_err(
                        codes::STALE_EPOCH,
                        format!("local epoch {} != {lease_epoch}", l.lease_epoch),
                    ));
                }
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                if self.is_branch_busy(project_id, &branch) {
                    return Err(rpc_err(codes::UNSUPPORTED, "a chat is working on it"));
                }
                if let Some(why) = switch::cant_leave(&wt, &branch).await {
                    return Err(rpc_err(codes::UNFINISHED, why));
                }
                workspace::ensure_remote(&wt, &self.git_proxy.url(project_id))
                    .await
                    .map_err(internal)?;
                self.cas
                    .reset(project_id, &wt, &manifest)
                    .await
                    .map_err(internal)?;
                let out = self
                    .cas
                    .sync_now(project_id, &branch, &wt)
                    .await
                    .map_err(map_sync_err)?;
                Ok(DaemonResponse::Snapshotted { seq: out.seq() })
            }
            HubRequest::ConfigureBlock {
                block_id,
                harness,
                permission_mode,
                model,
                effort,
                use_browser,
                desktop_mode,
            } => {
                // Without one, the next `StartBlock` brings it.
                let mut tools_changed = false;
                let mut desktop_changed = false;
                let config = self
                    .blocks
                    .lock()
                    .unwrap()
                    .get_mut(&block_id)
                    .and_then(|b| {
                        desktop_changed = b.desktop_mode != desktop_mode;
                        tools_changed = b.use_browser != use_browser || desktop_changed;
                        b.use_browser = use_browser;
                        b.desktop_mode = desktop_mode;
                        (b.acp.harness == harness).then_some(AgentConfig {
                            permission_mode,
                            model,
                            effort,
                            step: b.acp.config.step,
                        })
                    });
                if !use_browser {
                    self.browsers.close(block_id, true);
                }
                if !desktop_mode.is_enabled() || desktop_changed {
                    self.desktops.close(block_id);
                }
                if let Some(config) = config {
                    self.configure(block_id, config);
                }
                if tools_changed {
                    self.refresh_agent_env(block_id);
                }
                Ok(DaemonResponse::Ack)
            }
            HubRequest::StopBlock {
                block_id,
                project_id,
                branch,
            } => {
                self.leave(block_id, project_id, &branch).await?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::MeasureFolders {
                project_id,
                branches,
                within_ms,
            } => {
                let within = Duration::from_millis(within_ms);
                let found = self.folders(project_id, &branches, within).await;
                Ok(DaemonResponse::Folders(found.map_err(internal)?))
            }
            HubRequest::DeleteFolder(r) => self.delete_folder(r).await,
            HubRequest::Credentials {
                block_id,
                give,
                take,
                answered,
            } => {
                self.credentials_update(block_id, give, take, answered)
                    .map_err(internal)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::ArtifactsUpdated {
                project_id,
                version,
                files,
            } => {
                self.artifacts.updated(project_id, version, files);
                Ok(DaemonResponse::Ack)
            }
            HubRequest::PtyResize {
                terminal_id,
                cols,
                rows,
            } => {
                self.terminals
                    .resize(terminal_id, cols, rows)
                    .map_err(terminal_err)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::OpenTerminal(spec) => {
                let t = self.open_terminal(*spec).await.map_err(terminal_err)?;
                Ok(DaemonResponse::Terminal(t))
            }
            HubRequest::CloseTerminal { terminal_id } => {
                self.terminals
                    .close(terminal_id)
                    .await
                    .map_err(terminal_err)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::RunScipIndex { project_id, branch } => {
                let wt = self
                    .worktree_path(project_id, &branch)
                    .await
                    .map_err(not_found)?;
                let run = scip::run_in_folder(&wt, &self.nix, self.shipped_lsp.as_deref()).await;
                Ok(DaemonResponse::ScipIndex {
                    tool_name: run.tool_name,
                    data: run.data,
                    note: run.note,
                })
            }
            HubRequest::ExecutorProvision { .. }
            | HubRequest::ExecutorOp { .. }
            | HubRequest::ForwardTargets { .. }
            | HubRequest::SetSyncMode { .. }
            | HubRequest::ScanAgentConfig
            | HubRequest::ReadAgentConfig { .. }
            | HubRequest::InspectAgentSetup { .. }
            | HubRequest::ReadAgentEntry { .. }
            | HubRequest::ReadLogin { .. }
            | HubRequest::CheckCredential { .. }
            | HubRequest::GetNodeConfig
            | HubRequest::UpdateNodeConfig { .. }
            | HubRequest::GetHarnessUsage { .. } => {
                Err(rpc_err(codes::UNSUPPORTED, "node request routed to runner"))
            }
        }
    }

    /// Hub-opened raw streams.
    pub async fn handle_stream(
        &self,
        header: StreamHeader,
        mut send: iroh::endpoint::SendStream,
        recv: iroh::endpoint::RecvStream,
    ) {
        let res: anyhow::Result<()> = async {
            match header {
                StreamHeader::Pty {
                    terminal_id,
                    cols,
                    rows,
                } => {
                    self.terminals
                        .attach(terminal_id, (cols, rows), recv, send)
                        .await
                }
                StreamHeader::Tcp {
                    project_id,
                    branch,
                    port,
                } => {
                    if self.worktree_path(project_id, &branch).await.is_err() {
                        tracing::debug!(%branch, "tcp forward for branch without local workspace");
                    }
                    tunnels::forward_tcp(port, recv, send).await
                }
                StreamHeader::Vnc { block_id } => self.desktops.view(block_id, send, recv).await,
                StreamHeader::Browser { block_id } => {
                    self.browsers.view(block_id, send, recv).await
                }
                StreamHeader::Lsp {
                    project_id,
                    branch,
                    server,
                } => {
                    let folder = self.worktree_path(project_id, &branch).await?;
                    self.lsp.serve(folder, server, send, recv).await
                }
                other => {
                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut send).await;
                    anyhow::bail!("unexpected hub-opened stream {other:?}")
                }
            }
        }
        .await;
        if let Err(e) = res {
            tracing::warn!(error = %e, "hub stream failed");
        }
    }

    /// After a restart: the branches still here are edited by others too (IDE, terminal), not only
    /// by chats, so catch up and watch again. After the link was down: catch up too, since nothing
    /// in the folder may change again. What was done meanwhile went to the Hub as offline work
    /// ([`CasSync::reconcile_offline`]), but not the commits onto the branch, and a sync that broke
    /// off half-way is not tried again by itself.
    async fn follow_files(&self, p: ProjectId, branch: &str, path: &Path) {
        if !matches!(self.cache.lease(p, branch).await, Ok(Some(l)) if !l.offline) {
            return;
        }
        if self.cas.is_watching(p, branch) {
            if self.cas.is_manual() {
                return;
            }
        } else if let Err(e) = self.cas.watch(p, branch, path) {
            tracing::warn!(%branch, error = %e, "cas watcher failed to start");
        }
        if let Err(e) = self.cas.sync_now(p, branch, path).await {
            tracing::warn!(%branch, error = %e, "cas sync failed");
        }
    }

    /// After (re)connecting: reconcile offline work.
    /// The Hub's sync setting ([`turnout_protocol::sync::SyncMode`]).
    pub fn set_sync_mode(&self, mode: turnout_protocol::sync::SyncMode) {
        self.cas.set_mode(mode);
    }

    pub async fn on_connected(&self) {
        // The Hub keeps no record of what is not synced; say it again.
        self.cas.report_all().await;
        // Nor of which chats have a browser open, or which ports.
        // Report apps before desktops/ports so the Hub recognizes GUI app run owner IDs first.
        self.browsers.report_all().await;
        self.apps.report_all().await;
        self.desktops.report_all().await;
        self.terminals.report_all().await;
        self.ports.report_all().await;
        self.bg.report_all().await;
        // Re-follow artifacts before git/CAS reconciliation so offline artifact writes sync
        // immediately on reconnect without waiting behind git subprocesses.
        match self.workspaces.artifacts_dirs().await {
            Ok(dirs) => {
                for (p, dir) in dirs {
                    if let Err(e) = self.artifacts.follow(p, &dir, true).await {
                        tracing::warn!(project = %p, error = %e, "following the artifacts failed");
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "listing artifacts folders failed"),
        }
        let map: HashMap<(ProjectId, String), PathBuf> = match self.cache.workspaces().await {
            Ok(ws) => ws
                .into_iter()
                .map(|w| ((w.project_id, w.branch), PathBuf::from(w.path)))
                .collect(),
            Err(_) => HashMap::new(),
        };
        // The proxy's port changes on every daemon start.
        for ((project_id, _), path) in &map {
            if path.join(".git").exists()
                && let Err(e) =
                    workspace::ensure_remote(path, &self.git_proxy.url(*project_id)).await
            {
                tracing::warn!(error = %e, "updating the git remote failed");
            }
        }
        self.cas
            .reconcile_offline(|p, b| map.get(&(p, b.to_owned())).cloned())
            .await;
        for ((project_id, branch), path) in map {
            if !path.join(".git").exists() {
                continue;
            }
            self.follow_branches(project_id, &path).await;
            self.follow_files(project_id, &branch, &path).await;
        }
        self.collect_answers().await;
    }

    /// What the user answered while the Hub couldn't reach this node.
    async fn collect_answers(&self) {
        for (block_id, request_ids) in self.acp.waiting_questions() {
            let req = DaemonRequest::Answers {
                block_id,
                request_ids,
            };
            match self.link.request(req).await {
                Ok(HubResponse::Answers(all)) => {
                    for (id, answer) in all.0 {
                        let _ = self.acp.answer_question(block_id, &id, answer);
                    }
                }
                Ok(_) => tracing::warn!("unexpected answer from the Hub"),
                Err(e) => tracing::warn!(%block_id, error = %e, "asking for answers failed"),
            }
        }
    }

    /// Turnout's `ask` tool: the answer, or after [`questions::ASK_WAIT`] the request to end the
    /// turn (the answer then comes as the next message).
    pub async fn ask(&self, id: BlockId, args: &serde_json::Value) -> anyhow::Result<String> {
        if self
            .block(id)
            .is_some_and(|b| b.step == Some(StepKind::Build))
        {
            return Ok(steps::DECIDE_YOURSELF.into());
        }
        let asked = questions::from_ask(args).map_err(|e| anyhow::anyhow!(e))?;
        let mut asking = self.acp.ask(id, &asked).await?;
        match tokio::time::timeout(questions::ASK_WAIT, &mut asking.rx).await {
            Ok(Ok(answer)) => Ok(questions::ask_result(&asked, &answer)),
            Ok(Err(_)) => anyhow::bail!("the chat was stopped"),
            Err(_) => Ok(questions::ASK_GAVE_UP.into()),
        }
    }

    /// Turnout's `verdict`: the result of a review step.
    pub async fn verdict(&self, id: BlockId, args: &serde_json::Value) -> anyhow::Result<String> {
        let b = self.working(id)?;
        anyhow::ensure!(
            b.step == Some(StepKind::Review),
            "there is no review going on in this chat"
        );
        let verdict = steps::verdict(args).map_err(|e| anyhow::anyhow!(e))?;
        self.acp.emit(id, verdict).await?;
        Ok("Recorded. End your turn now.".into())
    }

    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({
            "browser": self.browsers.found(),
            "git_proxy": self.git_proxy.addr().to_string(),
            "active_blocks": self.active_blocks(),
            "blocks": self.blocks.lock().unwrap().len(),
        })
    }
}

fn terminal_err(e: terminals::TerminalError) -> turnout_protocol::rpc::RpcError {
    use terminals::TerminalError as E;
    match e {
        E::NotFound(m) => rpc_err(codes::NOT_FOUND, anyhow::anyhow!(m)),
        E::Busy(m) => rpc_err(codes::BUSY, anyhow::anyhow!(m)),
        E::Internal(e) => rpc_err(codes::INTERNAL, e),
    }
}

fn map_sync_err(e: anyhow::Error) -> turnout_protocol::rpc::RpcError {
    if e.is::<LeaseRevoked>() || crate::hub_client::is_stale_epoch(&e) {
        rpc_err(codes::STALE_EPOCH, e)
    } else {
        rpc_err(codes::INTERNAL, e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chats_in_one_folder_set_it_up_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = LocalCache::in_memory().await.unwrap();
        let folders = OnePer::default();
        let setup = |cmd: &'static str| {
            let (folders, cache) = (&folders, &cache);
            let folder = (dir.path(), &[][..]);
            async move { run_setup_once(folders, cache, (cmd, "k"), folder, async || {}, |_| {}).await }
        };
        let ok = "echo x >> ran; sleep 0.2";
        let (a, b) = tokio::join!(setup(ok), setup(ok));
        assert!(matches!((&a, &b), (Some(Ok(_)), None)), "{a:?} {b:?}");
        let ran = std::fs::read_to_string(dir.path().join("ran")).unwrap();
        assert_eq!(ran, "x\n");
        // The next one tries again if it didn't work.
        assert!(matches!(setup("exit 1").await, Some(Err(_))));
        assert!(matches!(setup("exit 1").await, Some(Err(_))));
    }
}
