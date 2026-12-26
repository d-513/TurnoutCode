//! Hub-side orchestration for Turnout's native Code Graph.
//!
//! - Optional / opt-in per project (disabled by default: ZERO background work, ZERO disk usage).
//! - Isolated per-project SQLite store under `<data_dir>/codegraph/<project_id>.db`.
//! - Stores ONE base-branch graph (`default_branch`, including uncommitted working-tree edits
//!   marked `dirty`) plus a shared content-addressed `blob_cache` for zero-duplication multi-branch
//!   and uncommitted diff overlays.
//! - Optional automatic SCIP (`scip_enabled`, off by default) runs compiler indexers on an online
//!   node holding the default branch workspace, upgrading tree-sitter edges to compiler accuracy.

use crate::{
    code, db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use sqlx::Row;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use turnout_codegraph::{
    CodeGraphStore, DirtyFile, FileInput, QueryContext, is_likely_binary, run_query,
    should_skip_path,
};
use turnout_protocol::{
    cas::BlobHash,
    codegraph::{
        CodeGraphConfig, CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphState,
        CodeGraphStatus, UpdateCodeGraphConfigRequest,
    },
    config::{REPO_CONFIG_FILE, RepoConfig},
    events::ServerEvent,
    ids::{NodeId, ProjectId, UserId},
    now_ms,
    rpc::{DaemonResponse, HubRequest},
};

const MAX_CONCURRENT_INDEXES: usize = 2;
const DEBOUNCE_DELAY: Duration = Duration::from_millis(1200);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const MAX_WARMED_BRANCHES: usize = 32;
const SCIP_RPC_TIMEOUT: Duration = Duration::from_secs(190);

#[derive(Clone)]
enum FileSource {
    GitBlob(String),
    Vault(BlobHash),
    Inline(Vec<u8>),
}

struct EffectiveFile {
    input: FileInput,
    source: FileSource,
}

#[derive(Clone)]
pub struct CodeGraph(Arc<Inner>);

struct Inner {
    root: PathBuf,
    permits: Arc<Semaphore>,
    per_project: Mutex<HashMap<ProjectId, Arc<tokio::sync::Mutex<()>>>>,
    debouncing: Mutex<HashSet<ProjectId>>,
    /// Fast in-memory cache of enabled projects so `branches::changed` does ZERO DB work when disabled.
    enabled_cache: Mutex<Option<HashSet<ProjectId>>>,
}

impl CodeGraph {
    pub fn new(root: PathBuf) -> Self {
        Self(Arc::new(Inner {
            root,
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_INDEXES)),
            per_project: Mutex::new(HashMap::new()),
            debouncing: Mutex::new(HashSet::new()),
            enabled_cache: Mutex::new(None),
        }))
    }

    pub fn store(&self, project_id: ProjectId) -> CodeGraphStore {
        CodeGraphStore::new(self.0.root.join(format!("{project_id}.db")))
    }

    fn project_lock(&self, project_id: ProjectId) -> Arc<tokio::sync::Mutex<()>> {
        self.0
            .per_project
            .lock()
            .unwrap()
            .entry(project_id)
            .or_default()
            .clone()
    }

    /// Warm the enabled-project cache on startup or lazily.
    async fn ensure_cache(&self, db: &sqlx::SqlitePool) {
        if self.0.enabled_cache.lock().unwrap().is_some() {
            return;
        }
        if let Ok(list) = db::codegraph::list_enabled(db).await {
            let set: HashSet<ProjectId> = list.into_iter().map(|(id, _)| id).collect();
            *self.0.enabled_cache.lock().unwrap() = Some(set);
        }
    }

    fn set_cache_enabled(&self, project_id: ProjectId, enabled: bool) {
        let mut guard = self.0.enabled_cache.lock().unwrap();
        let set = guard.get_or_insert_with(HashSet::new);
        if enabled {
            set.insert(project_id);
        } else {
            set.remove(&project_id);
        }
    }

    pub async fn is_enabled(&self, db: &sqlx::SqlitePool, project_id: ProjectId) -> bool {
        self.ensure_cache(db).await;
        if let Some(set) = self.0.enabled_cache.lock().unwrap().as_ref() {
            return set.contains(&project_id);
        }
        db::codegraph::get_config(db, project_id)
            .await
            .map(|c| c.enabled)
            .unwrap_or(false)
    }

    /// Read full observable status for a project (refreshing live disk_bytes from the store).
    pub async fn status(
        &self,
        state: &AppState,
        project_id: ProjectId,
    ) -> ApiResult<CodeGraphStatus> {
        let _project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let cfg = db::codegraph::get_config(&state.db, project_id).await?;
        let mut st = db::codegraph::get_status(&state.db, project_id, cfg).await?;
        st.disk_bytes = self.store(project_id).disk_bytes().await;
        Ok(st)
    }

    /// Update per-project Code Graph settings; kicks off background indexing when toggled on
    /// or when automatic SCIP is enabled on an already-enabled project.
    pub async fn update_config(
        &self,
        state: &AppState,
        project_id: ProjectId,
        patch: UpdateCodeGraphConfigRequest,
    ) -> ApiResult<CodeGraphStatus> {
        let _project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let mut cfg = db::codegraph::get_config(&state.db, project_id).await?;
        let was_enabled = cfg.enabled;
        let was_scip = cfg.scip_enabled;
        if let Some(v) = patch.enabled {
            cfg.enabled = v;
        }
        if let Some(v) = patch.scip_enabled {
            cfg.scip_enabled = v;
        }
        if let Some(v) = patch.max_file_bytes {
            cfg.max_file_bytes = v.clamp(16 * 1024, 16 * 1024 * 1024);
        }
        if let Some(v) = patch.exclude_globs {
            cfg.exclude_globs = v
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
        }
        db::codegraph::upsert_config(&state.db, project_id, &cfg).await?;
        self.set_cache_enabled(project_id, cfg.enabled);

        let mut st = db::codegraph::get_status(&state.db, project_id, cfg.clone()).await?;
        st.disk_bytes = self.store(project_id).disk_bytes().await;
        if !cfg.enabled {
            st.state = CodeGraphState::Disabled;
            st.phase = None;
            st.files_done = 0;
            st.files_total = 0;
            db::codegraph::upsert_status(&state.db, &st).await?;
            state
                .emit_for_project(
                    project_id,
                    ServerEvent::CodeGraphChanged { status: st.clone() },
                )
                .await;
        } else if !was_enabled || (cfg.scip_enabled && !was_scip) {
            st.state = CodeGraphState::Idle;
            st.last_error = None;
            db::codegraph::upsert_status(&state.db, &st).await?;
            state
                .emit_for_project(
                    project_id,
                    ServerEvent::CodeGraphChanged { status: st.clone() },
                )
                .await;
            self.spawn_index(state.clone(), project_id, None, false);
        } else {
            db::codegraph::upsert_status(&state.db, &st).await?;
            state
                .emit_for_project(
                    project_id,
                    ServerEvent::CodeGraphChanged { status: st.clone() },
                )
                .await;
        }
        Ok(st)
    }

    /// Schedule a debounced background re-index when branches or uncommitted snapshots change.
    /// Zero work when Code Graph is disabled for this project!
    pub fn schedule_debounced(&self, state: AppState, project_id: ProjectId) {
        if let Some(set) = self.0.enabled_cache.lock().unwrap().as_ref()
            && !set.contains(&project_id)
        {
            return;
        }
        if !self.0.debouncing.lock().unwrap().insert(project_id) {
            return;
        }
        let cg = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(DEBOUNCE_DELAY).await;
            cg.0.debouncing.lock().unwrap().remove(&project_id);
            if !cg.is_enabled(&state.db, project_id).await {
                return;
            }
            if let Err(e) = cg.index_project_now(&state, project_id, None, false).await {
                tracing::warn!(%project_id, error = %e, "background codegraph index failed");
            }
        });
    }

    /// Trigger an immediate background index task.
    pub fn spawn_index(
        &self,
        state: AppState,
        project_id: ProjectId,
        branch: Option<String>,
        force: bool,
    ) {
        let cg = self.clone();
        tokio::spawn(async move {
            if let Err(e) = cg
                .index_project_now(&state, project_id, branch.as_deref(), force)
                .await
            {
                tracing::warn!(%project_id, error = %e, "codegraph index task failed");
            }
        });
    }

    /// Synchronously index the project's base branch (with uncommitted files), optionally run
    /// automatic SCIP on an online node, warm active non-default branch overlays, and prune
    /// deleted branches.
    pub async fn index_project_now(
        &self,
        state: &AppState,
        project_id: ProjectId,
        branch_only: Option<&str>,
        force: bool,
    ) -> ApiResult<CodeGraphStatus> {
        let project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let cfg = db::codegraph::get_config(&state.db, project_id).await?;
        if !cfg.enabled {
            return Err(ApiErr::BadRequest(
                "Code Graph is disabled for this project. Enable it first.".into(),
            ));
        }

        let plock = self.project_lock(project_id);
        let _guard = plock.lock().await;
        let _permit = self
            .0
            .permits
            .acquire()
            .await
            .map_err(|_| ApiErr::Internal(anyhow::anyhow!("codegraph semaphore closed")))?;

        let started = Instant::now();
        let mut st = db::codegraph::get_status(&state.db, project_id, cfg.clone()).await?;
        st.state = CodeGraphState::Indexing;
        st.phase = Some("scanning".into());
        st.files_done = 0;
        st.files_total = 0;
        st.last_error = None;
        db::codegraph::upsert_status(&state.db, &st).await?;
        state
            .emit_for_project(
                project_id,
                ServerEvent::CodeGraphChanged { status: st.clone() },
            )
            .await;

        let res = self
            .run_index_inner(state, &project, &cfg, branch_only, force, &mut st)
            .await;

        match res {
            Ok(()) => {
                let store = self.store(project_id);
                let stats = store.stats().await.map_err(ApiErr::Internal)?;
                st.state = CodeGraphState::Idle;
                st.phase = None;
                st.files_done = stats.file_count;
                st.files_total = stats.file_count;
                st.file_count = stats.file_count;
                st.symbol_count = stats.symbol_count;
                st.edge_count = stats.edge_count;
                st.languages = stats.languages;
                st.branches = stats.branches;
                st.scip = stats.scip;
                st.disk_bytes = stats.disk_bytes;
                st.warnings = stats.warnings;
                st.last_indexed_at = Some(now_ms());
                st.last_duration_ms = Some(started.elapsed().as_millis() as u64);
                st.last_error = None;
                db::codegraph::upsert_status(&state.db, &st).await?;
                state
                    .emit_for_project(
                        project_id,
                        ServerEvent::CodeGraphChanged { status: st.clone() },
                    )
                    .await;
                Ok(st)
            }
            Err(e) => {
                st.state = CodeGraphState::Error;
                st.phase = None;
                st.last_error = Some(e.to_string());
                st.disk_bytes = self.store(project_id).disk_bytes().await;
                let _ = db::codegraph::upsert_status(&state.db, &st).await;
                state
                    .emit_for_project(
                        project_id,
                        ServerEvent::CodeGraphChanged { status: st.clone() },
                    )
                    .await;
                Err(ApiErr::Internal(e))
            }
        }
    }

    async fn run_index_inner(
        &self,
        state: &AppState,
        project: &turnout_protocol::model::Project,
        cfg: &CodeGraphConfig,
        branch_only: Option<&str>,
        force: bool,
        st: &mut CodeGraphStatus,
    ) -> anyhow::Result<()> {
        let project_id = project.id;
        let all_heads = state.repos.list_branches(project_id).await?;
        let archived: HashSet<String> = db::archive::list_for_project(&state.db, project_id)
            .await?
            .into_keys()
            .collect();

        if let Some(b) = branch_only
            && !all_heads.contains_key(b)
        {
            anyhow::bail!("branch {b:?} does not exist in project mirror");
        }

        let store = self.store(project_id);
        let mut last_emit = Instant::now();

        // 1. Index the base (`default_branch`) graph INCLUDING uncommitted working-tree files.
        let base_branch = &project.default_branch;
        if let Some(head_sha) = all_heads.get(base_branch) {
            let (commit_sha, effective, _uncommitted) =
                build_effective_tree(state, project_id, base_branch, cfg, true).await?;
            let commit_sha = commit_sha.unwrap_or_else(|| head_sha.clone());
            let files: Vec<FileInput> = effective.values().map(|e| e.input.clone()).collect();
            let sources: Arc<HashMap<String, FileSource>> =
                Arc::new(effective.into_iter().map(|(p, e)| (p, e.source)).collect());
            let repos = state.repos.clone();
            let vault = state.vault.clone();
            store
                .index_base_branch(
                    base_branch,
                    &commit_sha,
                    &files,
                    force,
                    |f| {
                        let repos = repos.clone();
                        let vault = vault.clone();
                        let source = sources.get(&f.file_path).cloned();
                        async move { read_file_source(&repos, &vault, project_id, source).await }
                    },
                    |prog| {
                        st.phase = Some(prog.phase.to_owned());
                        st.files_done = prog.files_done;
                        st.files_total = prog.files_total;
                        if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                            last_emit = Instant::now();
                            state.emit_project_sync(
                                project_id,
                                ServerEvent::CodeGraphChanged { status: st.clone() },
                            );
                        }
                    },
                )
                .await?;

            // 2. Optional automatic SCIP upgrade on a connected node holding the base branch.
            if cfg.scip_enabled {
                let scip_current = store.scip_commit_sha().await?;
                if force || scip_current.as_deref() != Some(commit_sha.as_str()) {
                    st.phase = Some("scip".into());
                    state.emit_project_sync(
                        project_id,
                        ServerEvent::CodeGraphChanged { status: st.clone() },
                    );
                    self.run_node_scip(state, project_id, base_branch, &commit_sha)
                        .await;
                }
            }
        }

        // 3. Pre-warm lightweight `blob_cache` overlays for active non-default branches.
        //    No node/edge duplication; branches are ordered by recent activity, never alphabetically
        //    truncated, and any un-warmed branch is still queryable live on demand.
        let base_hashes = store.base_file_hashes().await?;
        let active_branches = pick_active_branches(
            state,
            project_id,
            base_branch,
            &all_heads,
            &archived,
            branch_only,
        )
        .await?;

        for (branch, head_sha) in active_branches {
            let Ok((commit_sha, effective, dirty_count)) =
                build_effective_tree(state, project_id, &branch, cfg, true).await
            else {
                continue;
            };
            let commit_sha = commit_sha.unwrap_or(head_sha);
            let mut diff_files = Vec::new();
            let mut sources = HashMap::new();
            for (path, ef) in effective {
                let same_as_base = base_hashes
                    .get(&path)
                    .is_some_and(|(h, _)| h == &ef.input.content_hash);
                if !same_as_base {
                    sources.insert(path, ef.source);
                    diff_files.push(ef.input);
                }
            }
            let sources = Arc::new(sources);
            let repos = state.repos.clone();
            let vault = state.vault.clone();
            let _ = store
                .warm_branch_overlay(&branch, &commit_sha, &diff_files, dirty_count, |f| {
                    let repos = repos.clone();
                    let vault = vault.clone();
                    let source = sources.get(&f.file_path).cloned();
                    async move { read_file_source(&repos, &vault, project_id, source).await }
                })
                .await;
        }

        // 4. Prune deleted Git branches and unreferenced blob_cache entries.
        let live_branches: HashSet<String> = all_heads.into_keys().collect();
        store.prune_stale_branches(&live_branches).await?;
        Ok(())
    }

    async fn run_node_scip(
        &self,
        state: &AppState,
        project_id: ProjectId,
        branch: &str,
        commit_sha: &str,
    ) {
        let store = self.store(project_id);
        let _ = store.clear_warnings_for_path("scip").await;
        let owner = match db::projects::owner_of(&state.db, project_id).await {
            Ok(Some(o)) => o,
            _ => return,
        };
        let Some(node_id) = pick_scip_node(state, owner, project_id, branch).await else {
            let _ = store
                .append_warning(
                    branch,
                    "scip",
                    &format!("No online node has a workspace for {branch}; using tree-sitter."),
                )
                .await;
            return;
        };
        let req = HubRequest::RunScipIndex {
            project_id,
            branch: branch.to_owned(),
        };
        match state
            .nodes
            .request_with_timeout(node_id, req, SCIP_RPC_TIMEOUT)
            .await
        {
            Ok(DaemonResponse::ScipIndex {
                tool_name,
                data,
                note,
            }) => {
                if !data.is_empty() {
                    if let Err(e) = store
                        .import_scip(&data, tool_name.as_deref(), Some(commit_sha))
                        .await
                    {
                        let _ = store
                            .append_warning(branch, "scip", &format!("SCIP import failed: {e}"))
                            .await;
                    }
                } else if let Some(msg) = note {
                    let _ = store.append_warning(branch, "scip", &msg).await;
                }
            }
            Ok(_) => {
                let _ = store
                    .append_warning(
                        branch,
                        "scip",
                        "Unexpected response from node SCIP indexer.",
                    )
                    .await;
            }
            Err(e) => {
                let _ = store
                    .append_warning(branch, "scip", &format!("Node SCIP failed: {}", e.message))
                    .await;
            }
        }
    }

    /// Delete `<project_id>.db` and reset stored metrics to zero.
    pub async fn clear_project(
        &self,
        state: &AppState,
        project_id: ProjectId,
    ) -> ApiResult<CodeGraphStatus> {
        let _project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let plock = self.project_lock(project_id);
        let _guard = plock.lock().await;
        self.store(project_id)
            .clear()
            .await
            .map_err(|e| ApiErr::Internal(e.into()))?;
        let cfg = db::codegraph::get_config(&state.db, project_id).await?;
        let st = CodeGraphStatus {
            project_id,
            state: if cfg.enabled {
                CodeGraphState::Idle
            } else {
                CodeGraphState::Disabled
            },
            config: cfg,
            phase: None,
            files_done: 0,
            files_total: 0,
            file_count: 0,
            symbol_count: 0,
            edge_count: 0,
            languages: BTreeMap::new(),
            branches: Vec::new(),
            scip: None,
            disk_bytes: 0,
            last_indexed_at: None,
            last_duration_ms: None,
            last_error: None,
            warnings: Vec::new(),
        };
        db::codegraph::upsert_status(&state.db, &st).await?;
        state
            .emit_for_project(
                project_id,
                ServerEvent::CodeGraphChanged { status: st.clone() },
            )
            .await;
        Ok(st)
    }

    /// Remove a deleted branch from the project's Code Graph store.
    pub async fn prune_branch(&self, state: &AppState, project_id: ProjectId, branch: &str) {
        let store = self.store(project_id);
        if !store.exists().await {
            return;
        }
        let plock = self.project_lock(project_id);
        let _guard = plock.lock().await;
        if let Err(e) = store.prune_branch(branch).await {
            tracing::warn!(%project_id, %branch, error = %e, "codegraph prune_branch failed");
            return;
        }
        if let Ok(cfg) = db::codegraph::get_config(&state.db, project_id).await
            && let Ok(mut st) = db::codegraph::get_status(&state.db, project_id, cfg).await
            && let Ok(stats) = store.stats().await
        {
            st.branches = stats.branches;
            st.disk_bytes = stats.disk_bytes;
            let _ = db::codegraph::upsert_status(&state.db, &st).await;
            state
                .emit_for_project(project_id, ServerEvent::CodeGraphChanged { status: st })
                .await;
        }
    }

    /// Delete the SQLite file when a project is deleted.
    pub async fn drop_project(&self, project_id: ProjectId) {
        self.set_cache_enabled(project_id, false);
        let _ = self.store(project_id).clear().await;
    }

    /// Query a single project's Code Graph on any branch (including newly created branches and
    /// live uncommitted files) by diffing the branch's working tree against the indexed base.
    pub async fn query_project(
        &self,
        state: &AppState,
        project_id: ProjectId,
        req: &CodeGraphQueryRequest,
    ) -> ApiResult<CodeGraphQueryResponse> {
        let project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let cfg = db::codegraph::get_config(&state.db, project_id).await?;
        if !cfg.enabled {
            return Err(ApiErr::BadRequest(format!(
                "Code Graph is disabled for project \"{}\".",
                project.name
            )));
        }

        let branch = req
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .unwrap_or(&project.default_branch)
            .to_owned();

        let store = self.store(project_id);
        let base_hashes = store.base_file_hashes().await.unwrap_or_default();

        let mut overlay_files: HashMap<String, DirtyFile> = HashMap::new();
        let mut sources: HashMap<String, FileSource> = HashMap::new();
        let mut commit_sha = None;
        let mut uncommitted_count = 0u32;

        if let Ok((sha, effective, dirty_cnt)) =
            build_effective_tree(state, project_id, &branch, &cfg, req.include_uncommitted).await
        {
            commit_sha = sha;
            uncommitted_count = dirty_cnt;

            // Diff effective branch files against indexed base_files.
            for (path, ef) in &effective {
                sources.insert(path.clone(), ef.source.clone());
                let matches_base = base_hashes
                    .get(path)
                    .is_some_and(|(base_hash, base_dirty)| {
                        base_hash == &ef.input.content_hash && *base_dirty == ef.input.dirty
                    });
                if !matches_base
                    && let Ok(bytes) = read_file_source(
                        &state.repos,
                        &state.vault,
                        project_id,
                        Some(ef.source.clone()),
                    )
                    .await
                    && !is_likely_binary(&bytes)
                {
                    overlay_files.insert(
                        path.clone(),
                        DirtyFile::Modified {
                            content: String::from_utf8_lossy(&bytes).into_owned(),
                            content_hash: Some(ef.input.content_hash.clone()),
                            uncommitted: ef.input.dirty,
                        },
                    );
                }
            }

            // Files present in base_files that do not exist in this branch's effective tree.
            for base_path in base_hashes.keys() {
                if !effective.contains_key(base_path) {
                    overlay_files.insert(
                        base_path.clone(),
                        DirtyFile::Deleted {
                            uncommitted: req.include_uncommitted
                                && branch == project.default_branch,
                        },
                    );
                }
            }
        }

        let ctx = QueryContext {
            branch,
            commit_sha,
            overlay_files,
            uncommitted_count,
        };
        let repos = state.repos.clone();
        let vault = state.vault.clone();
        let resp = run_query(&store, &ctx, req, |file_path| {
            let repos = repos.clone();
            let vault = vault.clone();
            let source = sources.get(file_path).cloned();
            async move {
                let bytes = read_file_source(&repos, &vault, project_id, source)
                    .await
                    .ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            }
        })
        .await
        .map_err(ApiErr::Internal)?;
        Ok(resp)
    }
}

/// Build the filtered effective working tree for `branch` (Git tip + optional CAS uncommitted overlay).
async fn build_effective_tree(
    state: &AppState,
    project_id: ProjectId,
    branch: &str,
    cfg: &CodeGraphConfig,
    include_uncommitted: bool,
) -> anyhow::Result<(Option<String>, BTreeMap<String, EffectiveFile>, u32)> {
    let (target, tree, overlay) = code::working_tree(state, project_id, branch)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Resolve `.turnout.toml` `[codegraph]` excludes and max_file_bytes (overlay wins if dirty).
    let mut max_bytes = cfg.max_file_bytes;
    let mut excludes = cfg.exclude_globs.clone();
    let repo_cfg_bytes = if include_uncommitted && let Some(change) = overlay.get(REPO_CONFIG_FILE)
    {
        match &change.content {
            code::Content::Vault(h) => tokio::fs::read(state.vault.blob_path(h)).await.ok(),
            code::Content::Merged(b) => Some(b.clone()),
            code::Content::Gone => None,
        }
    } else if let Some(entry) = tree.get(REPO_CONFIG_FILE) {
        state.repos.read_blob(project_id, &entry.oid).await.ok()
    } else {
        None
    };
    if let Some(raw) = repo_cfg_bytes
        && let Ok(text) = String::from_utf8(raw)
        && let Ok(repo_cfg) = RepoConfig::from_toml_str(&text)
    {
        if let Some(mb) = repo_cfg.codegraph.max_file_bytes {
            max_bytes = max_bytes.min(mb.max(16 * 1024));
        }
        excludes.extend(repo_cfg.codegraph.exclude);
    }

    let mut files: BTreeMap<String, EffectiveFile> = BTreeMap::new();
    for (path, entry) in tree {
        let Some(size) = entry.size else {
            continue;
        };
        let size = size.max(0) as u64;
        if should_skip_path(&path, size, max_bytes, &excludes) {
            continue;
        }
        files.insert(
            path.clone(),
            EffectiveFile {
                input: FileInput {
                    file_path: path,
                    content_hash: entry.oid.clone(),
                    size_bytes: size,
                    dirty: false,
                },
                source: FileSource::GitBlob(entry.oid),
            },
        );
    }

    let mut uncommitted_count = 0u32;
    if include_uncommitted {
        for (path, change) in overlay {
            match change.content {
                code::Content::Gone => {
                    if files.remove(&path).is_some() {
                        uncommitted_count = uncommitted_count.saturating_add(1);
                    }
                }
                code::Content::Vault(hash) => {
                    let size = change.size.unwrap_or(0).max(0) as u64;
                    if should_skip_path(&path, size, max_bytes, &excludes) {
                        files.remove(&path);
                        continue;
                    }
                    uncommitted_count = uncommitted_count.saturating_add(1);
                    files.insert(
                        path.clone(),
                        EffectiveFile {
                            input: FileInput {
                                file_path: path,
                                content_hash: hash.as_str().to_owned(),
                                size_bytes: size,
                                dirty: true,
                            },
                            source: FileSource::Vault(hash),
                        },
                    );
                }
                code::Content::Merged(bytes) => {
                    let size = bytes.len() as u64;
                    if should_skip_path(&path, size, max_bytes, &excludes) {
                        files.remove(&path);
                        continue;
                    }
                    let hash = format!("blake3:{}", blake3::hash(&bytes).to_hex());
                    uncommitted_count = uncommitted_count.saturating_add(1);
                    files.insert(
                        path.clone(),
                        EffectiveFile {
                            input: FileInput {
                                file_path: path,
                                content_hash: hash,
                                size_bytes: size,
                                dirty: true,
                            },
                            source: FileSource::Inline(bytes),
                        },
                    );
                }
            }
        }
    }

    Ok((target.commit, files, uncommitted_count))
}

async fn read_file_source(
    repos: &crate::git::RepoStore,
    vault: &turnout_cas::BlobStore,
    project_id: ProjectId,
    source: Option<FileSource>,
) -> anyhow::Result<Vec<u8>> {
    match source {
        Some(FileSource::GitBlob(oid)) => repos.read_blob(project_id, &oid).await,
        Some(FileSource::Vault(hash)) => Ok(tokio::fs::read(vault.blob_path(&hash)).await?),
        Some(FileSource::Inline(bytes)) => Ok(bytes),
        None => anyhow::bail!("file source unavailable"),
    }
}

/// Select non-default branches to pre-warm in `blob_cache`, prioritized by recent lease/chat activity.
async fn pick_active_branches(
    state: &AppState,
    project_id: ProjectId,
    base_branch: &str,
    all_heads: &BTreeMap<String, String>,
    archived: &HashSet<String>,
    branch_only: Option<&str>,
) -> anyhow::Result<Vec<(String, String)>> {
    if let Some(b) = branch_only {
        if b == base_branch {
            return Ok(Vec::new());
        }
        return Ok(all_heads
            .get(b)
            .map(|sha| vec![(b.to_owned(), sha.clone())])
            .unwrap_or_default());
    }

    // Recency map from leases + blocks so active branches are always warmed first.
    let mut activity: HashMap<String, i64> = HashMap::new();
    for lease in db::leases::list_for_project(&state.db, project_id).await? {
        activity
            .entry(lease.branch)
            .and_modify(|t| *t = (*t).max(lease.updated_at))
            .or_insert(lease.updated_at);
    }
    for block in db::blocks::list_for_project(&state.db, project_id).await? {
        activity
            .entry(block.branch)
            .and_modify(|t| *t = (*t).max(block.updated_at))
            .or_insert(block.updated_at);
    }

    let mut others: Vec<(String, String, i64)> = all_heads
        .iter()
        .filter(|(b, _)| b.as_str() != base_branch && !archived.contains(b.as_str()))
        .map(|(b, sha)| {
            let ts = activity.get(b).copied().unwrap_or(0);
            (b.clone(), sha.clone(), ts)
        })
        .collect();
    others.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    others.truncate(MAX_WARMED_BRANCHES);
    Ok(others.into_iter().map(|(b, sha, _)| (b, sha)).collect())
}

/// Find an online runner node owned by `owner` that has a workspace for `(project_id, branch)`.
async fn pick_scip_node(
    state: &AppState,
    owner: UserId,
    project_id: ProjectId,
    branch: &str,
) -> Option<NodeId> {
    let pid = project_id.to_string();
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(Some((holder,))) = sqlx::query_as::<_, (String,)>(
        "SELECT holder_node_id FROM branch_leases
         WHERE project_id = ? AND branch = ? AND holder_node_id IS NOT NULL",
    )
    .bind(&pid)
    .bind(branch)
    .fetch_optional(&state.db)
    .await
    {
        candidates.push(holder);
    }
    if let Ok(rows) =
        sqlx::query("SELECT node_id FROM workspaces WHERE project_id = ? AND branch = ?")
            .bind(&pid)
            .bind(branch)
            .fetch_all(&state.db)
            .await
    {
        candidates.extend(
            rows.iter()
                .filter_map(|r| r.try_get::<String, _>("node_id").ok()),
        );
    }
    for c in candidates {
        let Ok(node_id) = c.parse::<NodeId>() else {
            continue;
        };
        if db::nodes::owner_of(&state.db, node_id).await.ok().flatten() != Some(owner) {
            continue;
        }
        let Ok(Some(node)) = db::nodes::get(&state.db, node_id).await else {
            continue;
        };
        if node.capabilities.runner.is_some() && state.nodes.is_online(node_id).await {
            return Some(node_id);
        }
    }
    None
}
