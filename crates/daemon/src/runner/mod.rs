//! `runner` role (blueprint §3–§8). OWNER: W4.
//!
//! [`Runner`] ties the subsystems together and implements the runner half of
//! `HubRequest` handling (`StartBlock`, `Prompt`, `ResolvePermission`, `CancelBlock`,
//! `SwitchHarness`, `Snapshot`, `FlushAndRelease`, `RevokeLease`, `FastForward`,
//! `PtyResize`) plus hub-opened `Pty` / `Vnc` / `Tcp` streams.

pub mod acp;
pub mod cas_sync;
pub mod git;
pub mod git_proxy;
pub mod profile;
pub mod pty;
pub mod publish;
pub mod stream;
mod switch;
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
use profile::{MaterializedProfile, ProfileMode};
use pty::PtyManager;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    ids::{BlockId, ProjectId},
    model::{BlockKind, HarnessKind, IsolationTier, PermissionMode, Project, SessionPayload},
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
    pub kind: BlockKind,
    pub workspace: WorkspaceInfo,
    pub lease_epoch: i64,
    pub acp: AcpStart,
}

pub struct Runner {
    tier: IsolationTier,
    profiles_dir: PathBuf,
    link: HubLink,
    cache: LocalCache,
    pub workspaces: WorkspaceManager,
    pub ptys: PtyManager,
    pub acp: Arc<AcpManager>,
    pub cas: Arc<CasSync>,
    pub git_proxy: GitProxy,
    blocks: Mutex<HashMap<BlockId, BlockState>>,
    /// Chats whose `setup_cmd` is running; their agent starts afterwards.
    setups: Arc<Mutex<HashMap<BlockId, Setup>>>,
    /// Turnout's own tools, for the agents.
    tools: tools::ToolServer,
    /// One change of branch at a time ([`switch`]).
    switching: tokio::sync::Mutex<()>,
    /// Chats that ended a turn with their folder on another branch while others worked in it.
    strays: Mutex<HashSet<BlockId>>,
}

#[derive(Default)]
struct Setup {
    cancel: CancellationToken,
    /// Prompts that arrived meanwhile.
    prompts: Vec<String>,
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
        let tools = tools::ToolServer::start(weak, shutdown.clone()).await?;
        let runner = Arc::new(Self {
            tier: cfg.isolation_tier,
            profiles_dir: cfg.profiles_dir(),
            link: link.clone(),
            cache: cache.clone(),
            workspaces: WorkspaceManager::new(
                cfg.code_root.clone(),
                cfg.isolation_tier,
                cache.clone(),
            ),
            ptys: PtyManager::new(cfg.pty_ring_bytes),
            acp: Arc::new(AcpManager::new(link.clone(), cache.clone(), turn_tx)),
            cas: Arc::new(CasSync::new(
                store,
                link,
                cache,
                Duration::from_millis(cfg.cas_debounce_ms),
            )),
            git_proxy,
            blocks: Default::default(),
            setups: Default::default(),
            tools,
            switching: Default::default(),
            strays: Default::default(),
        });
        let _ = handle.send(Arc::downgrade(&runner));
        // Agents die with the daemon. Without this their chats would say "running" forever,
        // and keep their branches from being merged.
        for id in runner.cache.take_interrupted().await? {
            SessionEmitter::new(id, runner.link.clone(), runner.cache.clone())
                .await?
                .status(
                    turnout_protocol::model::BlockStatus::Failed,
                    Some("the node restarted while the agent was working".into()),
                )
                .await;
        }
        tokio::spawn(Self::turn_loop(Arc::downgrade(&runner), turn_rx));
        Ok(runner)
    }

    pub fn active_blocks(&self) -> Vec<BlockId> {
        self.acp.active_blocks()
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
            if let Err(e) = this.settle(t.block_id).await {
                tracing::warn!(block = %t.block_id, error = %e, "settling the folder failed");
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
    }

    async fn fetch_profile(
        &self,
        harness: HarnessKind,
        req: DaemonRequest,
    ) -> anyhow::Result<Arc<MaterializedProfile>> {
        let secret = match self.link.request(req).await? {
            HubResponse::HarnessProfile(s) => s.0,
            _ => anyhow::bail!("unexpected answer to FetchHarnessProfile"),
        };
        let base = self.profiles_dir.clone();
        let mode = ProfileMode::for_tier(self.tier);
        let p = tokio::task::spawn_blocking(move || {
            profile::materialize(&secret, harness, mode, &base, false)
        })
        .await??;
        Ok(Arc::new(p))
    }

    /// `HubRequest::StartBlock`: workspace, lease, hydrate, profile, watcher, ACP.
    pub async fn start_block(&self, spec: StartBlockSpec) -> anyhow::Result<()> {
        let block = &spec.block;
        let emitter = SessionEmitter::new(block.id, self.link.clone(), self.cache.clone()).await?;
        if let Err(e) = self.cache.cache_block(block).await {
            tracing::warn!(error = %e, "caching block failed");
        }
        if let Err(e) = self.cache.set_block_active(block.id, true).await {
            tracing::warn!(error = %e, "caching block status failed");
        }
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
        let profile = match spec.harness_profile_id {
            Some(profile_id) => {
                let req = DaemonRequest::FetchHarnessProfile { profile_id };
                Some(self.fetch_profile(block.harness, req).await?)
            }
            None => None,
        };
        if let Err(e) = self.cas.watch(spec.project.id, &block.branch, &ws.path) {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        // Before the agent runs: what is there now is not its doing.
        self.follow_branches(spec.project.id, &ws.path).await;
        let config = AgentConfig {
            permission_mode: block.permission_mode,
            plan_mode: block.plan_mode || block.kind == BlockKind::Plan,
            effort: block.effort,
        };
        self.configure(block.id, config);
        // Follow-up on a block whose agent is still alive (idle after its last turn):
        // reuse the session so the conversation context is kept.
        if self.acp.is_running(block.id) && spec.handoff_context.is_none() {
            if let Some(b) = self.blocks.lock().unwrap().get_mut(&block.id) {
                b.lease_epoch = spec.lease_epoch;
                b.workspace = ws.clone();
            }
            match spec.prompt.clone() {
                Some(p) => self.acp.prompt(block.id, p)?,
                // Nothing to do: hand the block straight back as completed.
                None => {
                    emitter
                        .status(turnout_protocol::model::BlockStatus::Completed, None)
                        .await
                }
            }
            return Ok(());
        }
        let acp_start = AcpStart {
            block_id: block.id,
            block_kind: block.kind,
            harness: block.harness,
            config,
            cwd: ws.path.clone(),
            env: ws.env(),
            profile,
            initial_prompt: spec.prompt.clone(),
            handoff_context: spec.handoff_context.clone(),
            command: None,
            tools: Some(self.tools.grant(block.id)),
        };
        self.blocks.lock().unwrap().insert(
            block.id,
            BlockState {
                project: spec.project.clone(),
                branch: block.branch.clone(),
                kind: block.kind,
                workspace: ws,
                lease_epoch: spec.lease_epoch,
                acp: acp_start.clone(),
            },
        );
        if let Some((cmd, key)) = self.pending_setup(&acp_start.cwd, &emitter).await? {
            self.run_setup(cmd, key, acp_start, emitter);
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
        let (project, branch) = (&spec.project, spec.block.branch.as_str());
        let remote = self.git_proxy.url(project.id);
        let ws = self
            .workspaces
            .ensure(
                project,
                branch,
                spec.block.parent_branch.as_deref(),
                Some(spec.slot_id),
                Some(&remote),
            )
            .await?;
        let latest = spec.restore_snapshot.as_ref().map(|m| m.seq).unwrap_or(0);
        self.cas
            .hold_lease(project.id, branch, spec.lease_epoch, latest)
            .await?;
        if let Some(m) = &spec.restore_snapshot {
            self.cas.hydrate(&ws.path, m).await?;
        }
        // The branch may have moved on the Hub (merged into) while this worktree was idle.
        if !ws.created && !self.is_branch_busy(project.id, branch) {
            workspace::catch_up(&ws.path, branch).await;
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

    /// The branch's `setup_cmd` unless this very command already succeeded in this checkout,
    /// and the key to remember that under.
    async fn pending_setup(
        &self,
        cwd: &std::path::Path,
        emitter: &SessionEmitter,
    ) -> anyhow::Result<Option<(String, String)>> {
        let cfg = match workspace::load_repo_config(cwd).await {
            Ok(c) => c,
            Err(e) => {
                let title = ".turnout.toml has a mistake, so it was ignored";
                emitter.note("config", title, false, e).await;
                return Ok(None);
            }
        };
        let Some(cmd) = cfg.setup_cmd.filter(|c| !c.trim().is_empty()) else {
            return Ok(None);
        };
        // The inode tells a checkout from a later one at the same path.
        let inode = {
            #[cfg(unix)]
            {
                std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(cwd)?)
            }
            #[cfg(not(unix))]
            0
        };
        let key = format!("setup:{}:{inode}", cwd.display());
        let done = self.cache.meta_get(&key).await?;
        Ok((done.as_deref() != Some(cmd.as_str())).then_some((cmd, key)))
    }

    /// Run `setup_cmd`, then start the agent. In the background: installs can take far longer
    /// than the Hub waits for `StartBlock`. The agent starts even if setup fails, since it can
    /// often fix that; the chat shows what happened and the next one tries again.
    fn run_setup(&self, cmd: String, key: String, start: AcpStart, emitter: SessionEmitter) {
        let id = start.block_id;
        let setup = Setup::default();
        let cancel = setup.cancel.clone();
        self.setups.lock().unwrap().insert(id, setup);
        let (setups, acp, cache) = (self.setups.clone(), self.acp.clone(), self.cache.clone());
        tokio::spawn(async move {
            use turnout_protocol::model::BlockStatus;
            let title = format!("Setup: {cmd}");
            emitter.status(BlockStatus::Running, None).await;
            emitter
                .note_status("setup", &title, "in_progress", String::new())
                .await;
            let result = tokio::select! {
                r = workspace::run_setup_cmd(&start.cwd, &cmd, &start.env) => r,
                () = cancel.cancelled() => return,
            };
            match result {
                Ok(out) => {
                    emitter.note("setup", &title, true, out).await;
                    if let Err(e) = cache.meta_set(&key, &cmd).await {
                        tracing::warn!(error = %e, "remembering setup failed");
                    }
                }
                Err(out) => emitter.note("setup", &title, false, out).await,
            }
            if setups.lock().unwrap().get(&id).is_none() {
                return; // stopped in the meantime
            }
            let started = acp.start(start).await;
            let Some(queued) = setups.lock().unwrap().remove(&id) else {
                acp.stop(id);
                return;
            };
            if let Err(e) = started {
                emitter
                    .status(BlockStatus::Failed, Some(format!("{e:#}")))
                    .await;
                return;
            }
            for p in queued.prompts {
                if let Err(e) = acp.prompt(id, p) {
                    tracing::warn!(error = %e, "queued prompt lost");
                }
            }
        });
    }

    fn stop_block(&self, block_id: BlockId) {
        if let Some(s) = self.setups.lock().unwrap().remove(&block_id) {
            s.cancel.cancel();
        }
        self.acp.stop(block_id);
        self.ptys.close_block(block_id);
        self.blocks.lock().unwrap().remove(&block_id);
    }

    /// Have the block's live session, if it has one, work like this from its next turn on.
    fn configure(&self, id: BlockId, config: AgentConfig) {
        if let Some(b) = self.blocks.lock().unwrap().get_mut(&id) {
            let before = std::mem::replace(&mut b.acp.config, config);
            // `agy` is told on its command line never to ask, so only a new process asks again.
            let unguarded =
                |c: AgentConfig| c.permission_mode == PermissionMode::Bypass && !c.plan_mode;
            if b.acp.harness == HarnessKind::Antigravity && unguarded(before) != unguarded(config) {
                self.acp.stop(id);
            }
        }
        self.acp.configure(id, config);
    }

    /// The chat goes on elsewhere: end its agent quietly, then sync the branch.
    async fn leave(&self, id: BlockId, project_id: ProjectId, branch: &str) -> RpcResult<()> {
        if let Some(s) = self.setups.lock().unwrap().remove(&id) {
            s.cancel.cancel();
        }
        self.acp.stop_and_wait(id).await;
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
        for b in self.blocks_on(project_id, branch) {
            self.stop_block(b);
        }
    }

    pub async fn handle(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, e);
        let not_found = |e: anyhow::Error| rpc_err(codes::NOT_FOUND, e);
        match req {
            HubRequest::StartBlock(spec) => {
                self.start_block(spec).await.map_err(internal)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::Prompt { block_id, text } => {
                if let Some(s) = self.setups.lock().unwrap().get_mut(&block_id) {
                    s.prompts.push(text);
                    return Ok(DaemonResponse::Ack);
                }
                if !self.acp.is_running(block_id) {
                    // Session ended (e.g. task finished): restart with this prompt.
                    let b = self.block(block_id).ok_or_else(|| {
                        rpc_err(codes::NOT_FOUND, format!("unknown block {block_id}"))
                    })?;
                    let mut start = b.acp.clone();
                    start.initial_prompt = Some(text);
                    start.handoff_context = None;
                    self.acp.start(start).await.map_err(internal)?;
                } else {
                    self.acp.prompt(block_id, text).map_err(not_found)?;
                }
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
            HubRequest::CancelBlock { block_id } => {
                let _ = self.acp.cancel(block_id);
                if let Some(b) = self.block(block_id) {
                    let _ = self
                        .cas
                        .sync_now(b.project.id, &b.branch, &b.workspace.path)
                        .await;
                }
                self.stop_block(block_id);
                Ok(DaemonResponse::Ack)
            }
            HubRequest::SwitchHarness {
                block_id,
                to,
                context,
            } => {
                let fallback = self.block(block_id).map(|b| b.acp);
                // The other agent has its own keys, files and MCP servers.
                let req = DaemonRequest::FetchHarnessProfileOf { harness: to };
                let profile = match self.fetch_profile(to, req).await {
                    Ok(p) => Some(p),
                    Err(e) => {
                        tracing::info!(agent = %to, error = %e, "handoff without a profile");
                        None
                    }
                };
                self.acp
                    .switch_harness(block_id, to, profile.clone(), context, fallback)
                    .await
                    .map_err(internal)?;
                if let Some(b) = self.blocks.lock().unwrap().get_mut(&block_id) {
                    b.acp.harness = to;
                    b.acp.profile = profile;
                }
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
                workspace::fast_forward(&wt, &branch, &commit)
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
                let commit = git::commit_all(&wt, &branch, &message)
                    .await
                    .map_err(internal)?;
                self.cas
                    .push_branch(project_id, &branch, &wt)
                    .await
                    .map_err(internal)?;
                if let Err(e) = self.cas.sync_now(project_id, &branch, &wt).await {
                    tracing::warn!(%branch, error = %e, "snapshot after commit failed");
                }
                Ok(DaemonResponse::Committed { commit })
            }
            HubRequest::ConfigureBlock { block_id, effort } => {
                // Without one, the next `StartBlock` brings it.
                if let Some(b) = self.block(block_id) {
                    let config = AgentConfig {
                        effort,
                        ..b.acp.config
                    };
                    self.configure(block_id, config);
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
            HubRequest::PtyResize {
                block_id,
                session,
                cols,
                rows,
            } => {
                self.ptys
                    .resize(block_id, session, cols, rows)
                    .map_err(not_found)?;
                Ok(DaemonResponse::Ack)
            }
            HubRequest::Provision { .. }
            | HubRequest::ProviderOp { .. }
            | HubRequest::ProviderDiagnostics
            | HubRequest::ScanAgentConfig
            | HubRequest::ReadAgentConfig { .. }
            | HubRequest::InspectAgentSetup { .. }
            | HubRequest::ReadAgentEntry { .. } => Err(rpc_err(
                codes::UNSUPPORTED,
                "provider request routed to runner",
            )),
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
                    block_id,
                    session,
                    cols,
                    rows,
                } => {
                    let (path, env) = match self.block(block_id) {
                        Some(b) => {
                            let mut env = b.workspace.env();
                            if let Some(p) = &b.acp.profile {
                                env.extend(p.env.iter().cloned());
                            }
                            (b.workspace.path, env)
                        }
                        // Not running in this daemon process (e.g. after a restart): open
                        // the terminal in the block's workspace if it still exists here.
                        None => {
                            let (project_id, branch) = self
                                .cache
                                .cached_block_location(block_id)
                                .await?
                                .ok_or_else(|| anyhow::anyhow!("unknown block {block_id}"))?;
                            let ws = self.workspaces.get(project_id, &branch).await?.ok_or_else(
                                || anyhow::anyhow!("no workspace for {branch} on this node"),
                            )?;
                            (ws.path.clone(), ws.env())
                        }
                    };
                    let s = self
                        .ptys
                        .get_or_spawn(block_id, session, &path, &env, cols, rows)?;
                    pty::bridge(s, recv, send).await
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
                StreamHeader::Vnc { block_id } => {
                    let b = self
                        .block(block_id)
                        .ok_or_else(|| anyhow::anyhow!("unknown block {block_id}"))?;
                    let port = workspace::vnc_port(b.workspace.slot_id)
                        .ok_or_else(|| anyhow::anyhow!("invalid slot"))?;
                    tunnels::forward_tcp(port, recv, send).await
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

    /// After (re)connecting: reconcile offline work.
    pub async fn on_connected(&self) {
        let map: HashMap<(ProjectId, String), PathBuf> = match self.cache.workspaces().await {
            Ok(ws) => ws
                .into_iter()
                .map(|w| ((w.project_id, w.branch), PathBuf::from(w.path)))
                .collect(),
            Err(_) => HashMap::new(),
        };
        self.cas
            .reconcile_offline(|p, b| map.get(&(p, b.to_owned())).cloned())
            .await;
        for ((project_id, _), path) in map {
            if !path.join(".git").exists() {
                continue;
            }
            // The proxy's port changes on every daemon start.
            match workspace::ensure_remote(&path, &self.git_proxy.url(project_id)).await {
                Ok(()) => self.follow_branches(project_id, &path).await,
                Err(e) => tracing::warn!(error = %e, "updating the git remote failed"),
            }
        }
    }

    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({
            "git_proxy": self.git_proxy.addr().to_string(),
            "active_blocks": self.active_blocks(),
            "blocks": self.blocks.lock().unwrap().len(),
        })
    }
}

fn map_sync_err(e: anyhow::Error) -> turnout_protocol::rpc::RpcError {
    if e.is::<LeaseRevoked>() || crate::hub_client::is_stale_epoch(&e) {
        rpc_err(codes::STALE_EPOCH, e)
    } else {
        rpc_err(codes::INTERNAL, e)
    }
}
