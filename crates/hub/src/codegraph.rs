//! Hub-side orchestration for Turnout's native Code Graph.
//!
//! - Optional / opt-in per project (disabled by default: ZERO background work, ZERO disk usage).
//! - Isolated per-project SQLite store under `<data_dir>/codegraph/<project_id>.db`.
//! - Bounded concurrency (`MAX_CONCURRENT_INDEXES = 2`), debounced branch-change indexing,
//!   and real-time `ServerEvent::CodeGraphChanged` progress updates.
//! - Live uncommitted working-tree overlay via `crate::code::working_tree` (Git tip + CAS vault).

use crate::{
    code, db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use turnout_codegraph::{
    CodeGraphStore, DirtyFile, FileInput, QueryContext, render_response, run_query,
    should_skip_path,
};
use turnout_protocol::{
    codegraph::{
        CodeGraphConfig, CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphRepoSummary,
        CodeGraphState, CodeGraphStatus, ImportScipResponse, UpdateCodeGraphConfigRequest,
    },
    config::{REPO_CONFIG_FILE, RepoConfig},
    events::ServerEvent,
    ids::{ProjectId, UserId},
    now_ms,
};

const MAX_CONCURRENT_INDEXES: usize = 2;
const DEBOUNCE_DELAY: Duration = Duration::from_millis(1200);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_MAX_BRANCHES: usize = 6;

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

    /// Update per-project Code Graph settings; kicks off background indexing when toggled on.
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
        if let Some(v) = patch.enabled {
            cfg.enabled = v;
        }
        if let Some(v) = patch.cross_project {
            cfg.cross_project = v;
        }
        if let Some(v) = patch.index_all_branches {
            cfg.index_all_branches = v;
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
        } else if !was_enabled {
            st.state = CodeGraphState::Idle;
            st.last_error = None;
            db::codegraph::upsert_status(&state.db, &st).await?;
            state
                .emit_for_project(
                    project_id,
                    ServerEvent::CodeGraphChanged { status: st.clone() },
                )
                .await;
            // Trigger background indexing immediately so enabling feels instant and observable.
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

    /// Schedule a debounced background re-index when branches change.
    /// Zero work when Code Graph is disabled for this project!
    pub fn schedule_debounced(&self, state: AppState, project_id: ProjectId) {
        // Fast synchronous check against cache when populated.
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

    /// Trigger an immediate background index task (returns current status immediately).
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

    /// Synchronously index one or all configured branches of `project_id`, updating Hub status
    /// and emitting real-time `ServerEvent::CodeGraphChanged` events.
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
                let stats = store
                    .stats(&project.default_branch)
                    .await
                    .map_err(ApiErr::Internal)?;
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

        let target_branches: Vec<(String, String)> = if let Some(b) = branch_only {
            match all_heads.get(b) {
                Some(sha) => vec![(b.to_owned(), sha.clone())],
                None => anyhow::bail!("branch {b:?} does not exist in project mirror"),
            }
        } else {
            let mut list: Vec<(String, String)> = Vec::new();
            if let Some(sha) = all_heads.get(&project.default_branch) {
                list.push((project.default_branch.clone(), sha.clone()));
            }
            let mut others: Vec<(String, String)> = all_heads
                .into_iter()
                .filter(|(b, _)| b != &project.default_branch && !archived.contains(b))
                .collect();
            others.sort_by(|a, b| a.0.cmp(&b.0));
            if !cfg.index_all_branches {
                others.truncate(DEFAULT_MAX_BRANCHES.saturating_sub(1));
            }
            list.extend(others);
            list
        };

        let store = self.store(project_id);
        let mut last_emit = Instant::now();

        for (branch, commit_sha) in target_branches {
            let tree = state.repos.ls_tree(project_id, &commit_sha, None).await?;

            // Merge repo-level `.turnout.toml` `[codegraph]` excludes and max_file_bytes if present.
            let mut max_bytes = cfg.max_file_bytes;
            let mut excludes = cfg.exclude_globs.clone();
            if let Some(entry) = tree.get(REPO_CONFIG_FILE)
                && let Ok(raw) = state.repos.read_blob(project_id, &entry.oid).await
                && let Ok(text) = String::from_utf8(raw)
                && let Ok(repo_cfg) = RepoConfig::from_toml_str(&text)
            {
                if let Some(mb) = repo_cfg.codegraph.max_file_bytes {
                    max_bytes = max_bytes.min(mb.max(16 * 1024));
                }
                excludes.extend(repo_cfg.codegraph.exclude);
            }

            let files: Vec<FileInput> = tree
                .iter()
                .filter_map(|(path, entry)| {
                    let size = entry.size?.max(0) as u64;
                    if should_skip_path(path, size, max_bytes, &excludes) {
                        return None;
                    }
                    Some(FileInput {
                        file_path: path.clone(),
                        content_hash: entry.oid.clone(),
                        size_bytes: size,
                    })
                })
                .collect();

            let repos = state.repos.clone();
            store
                .index_branch(
                    &branch,
                    &commit_sha,
                    &files,
                    force,
                    |f| {
                        let repos = repos.clone();
                        let oid = f.content_hash.clone();
                        async move { repos.read_blob(project_id, &oid).await }
                    },
                    |prog| {
                        st.phase = Some(format!("{} ({branch})", prog.phase));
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
        }
        Ok(())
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
        if let Ok(Some(project)) = db::projects::get(&state.db, project_id).await
            && let Ok(cfg) = db::codegraph::get_config(&state.db, project_id).await
            && let Ok(mut st) = db::codegraph::get_status(&state.db, project_id, cfg).await
            && let Ok(stats) = store.stats(&project.default_branch).await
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

    /// Import a SCIP index (protobuf or JSON) for a project and refresh observable status.
    pub async fn import_scip(
        &self,
        state: &AppState,
        project_id: ProjectId,
        bytes: &[u8],
        tool: Option<&str>,
        branch: Option<&str>,
    ) -> ApiResult<ImportScipResponse> {
        let project = db::projects::get(&state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let cfg = db::codegraph::get_config(&state.db, project_id).await?;
        let plock = self.project_lock(project_id);
        let _guard = plock.lock().await;

        let store = self.store(project_id);
        let scip = store
            .import_scip(bytes, tool, branch)
            .await
            .map_err(|e| ApiErr::BadRequest(format!("invalid SCIP index: {e}")))?;

        let stats = store
            .stats(&project.default_branch)
            .await
            .map_err(ApiErr::Internal)?;
        let mut st = db::codegraph::get_status(&state.db, project_id, cfg).await?;
        st.file_count = stats.file_count;
        st.symbol_count = stats.symbol_count;
        st.edge_count = stats.edge_count;
        st.languages = stats.languages;
        st.branches = stats.branches;
        st.scip = Some(scip.clone());
        st.disk_bytes = stats.disk_bytes;
        db::codegraph::upsert_status(&state.db, &st).await?;
        state
            .emit_for_project(
                project_id,
                ServerEvent::CodeGraphChanged { status: st.clone() },
            )
            .await;
        Ok(ImportScipResponse { scip, status: st })
    }

    /// Query a single project's Code Graph, automatically layering uncommitted files from the
    /// branch's latest CAS snapshot when `req.include_uncommitted` is true.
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

        // Build uncommitted file overlay if requested.
        let mut dirty_files = HashMap::new();
        let mut tree_oids: HashMap<String, String> = HashMap::new();
        if let Ok((_target, tree, overlay)) = code::working_tree(state, project_id, &branch).await {
            for (path, entry) in &tree {
                tree_oids.insert(path.clone(), entry.oid.clone());
            }
            if req.include_uncommitted {
                for (path, change) in overlay {
                    match change.content {
                        code::Content::Vault(hash) => {
                            if let Ok(bytes) = tokio::fs::read(state.vault.blob_path(&hash)).await
                                && !turnout_codegraph::is_likely_binary(&bytes)
                            {
                                dirty_files.insert(
                                    path,
                                    DirtyFile::Modified {
                                        content: String::from_utf8_lossy(&bytes).into_owned(),
                                    },
                                );
                            }
                        }
                        code::Content::Merged(bytes) => {
                            if !turnout_codegraph::is_likely_binary(&bytes) {
                                dirty_files.insert(
                                    path,
                                    DirtyFile::Modified {
                                        content: String::from_utf8_lossy(&bytes).into_owned(),
                                    },
                                );
                            }
                        }
                        code::Content::Gone => {
                            dirty_files.insert(path, DirtyFile::Deleted);
                        }
                    }
                }
            }
        }

        let store = self.store(project_id);
        let ctx = QueryContext {
            project_id,
            project_name: project.name.clone(),
            branch,
            dirty_files,
        };
        let repos = state.repos.clone();
        let resp = run_query(&store, &ctx, req, |file_path| {
            let repos = repos.clone();
            let oid = tree_oids.get(file_path).cloned();
            async move {
                let oid = oid?;
                let bytes = repos.read_blob(project_id, &oid).await.ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            }
        })
        .await
        .map_err(ApiErr::Internal)?;
        Ok(resp)
    }

    /// List enabled Code Graph repositories owned by `owner` (optionally restricted to
    /// `only_project` for sandboxes).
    pub async fn list_repos(
        &self,
        state: &AppState,
        owner: UserId,
        only_project: Option<ProjectId>,
    ) -> ApiResult<Vec<CodeGraphRepoSummary>> {
        let projects = db::projects::list_for_user(&state.db, owner).await?;
        let mut out = Vec::new();
        for p in projects {
            if only_project.is_some_and(|only| only != p.id) {
                continue;
            }
            let cfg = db::codegraph::get_config(&state.db, p.id).await?;
            if !cfg.enabled {
                continue;
            }
            let st = db::codegraph::get_status(&state.db, p.id, cfg.clone()).await?;
            let disk_bytes = self.store(p.id).disk_bytes().await;
            out.push(CodeGraphRepoSummary {
                project_id: p.id,
                project_name: p.name,
                default_branch: p.default_branch,
                state: st.state,
                cross_project: cfg.cross_project,
                file_count: st.file_count,
                symbol_count: st.symbol_count,
                edge_count: st.edge_count,
                languages: st.languages,
                has_scip: st.scip.is_some(),
                disk_bytes,
                last_indexed_at: st.last_indexed_at,
            });
        }
        Ok(out)
    }

    /// Cross-project query scoped strictly to `owner`'s projects: targets a named project
    /// (`req.project`) or fans out across all enabled cross-project repositories.
    /// Enforces `allow_other_projects = false` for sandboxed chats.
    pub async fn query_cross_project(
        &self,
        state: &AppState,
        owner: UserId,
        caller_project: Option<ProjectId>,
        allow_other_projects: bool,
        req: &CodeGraphQueryRequest,
    ) -> ApiResult<CodeGraphQueryResponse> {
        let projects = db::projects::list_for_user(&state.db, owner).await?;
        if let Some(target_name) = req
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let found = projects
                .into_iter()
                .find(|p| {
                    p.id.to_string() == target_name || p.name.eq_ignore_ascii_case(target_name)
                })
                .ok_or_else(|| ApiErr::NotFound(format!("project {target_name:?}")))?;
            if caller_project.is_some_and(|c| c != found.id) {
                if !allow_other_projects {
                    return Err(ApiErr::Rejected(
                        "Sandboxed chats may only query their own project's Code Graph.".into(),
                    ));
                }
                let cfg = db::codegraph::get_config(&state.db, found.id).await?;
                if !cfg.enabled || !cfg.cross_project {
                    return Err(ApiErr::Rejected(format!(
                        "Project \"{}\" does not allow cross-project Code Graph queries.",
                        found.name
                    )));
                }
            }
            return self.query_project(state, found.id, req).await;
        }

        // Fan out across all eligible enabled projects!
        let mut eligible = Vec::new();
        for p in projects {
            if !allow_other_projects && caller_project.is_some_and(|c| c != p.id) {
                continue;
            }
            let cfg = db::codegraph::get_config(&state.db, p.id).await?;
            if !cfg.enabled {
                continue;
            }
            if caller_project.is_some_and(|c| c != p.id) && !cfg.cross_project {
                continue;
            }
            eligible.push(p);
        }

        let mut merged = CodeGraphQueryResponse {
            kind: req.kind,
            branch: req.branch.clone(),
            commit_sha: None,
            dirty_files_overlaid: 0,
            symbols: Vec::new(),
            callers: Vec::new(),
            callees: Vec::new(),
            paths: Vec::new(),
            tests: Vec::new(),
            snippets: Vec::new(),
            notes: Vec::new(),
            rendered: String::new(),
        };

        for p in eligible {
            let mut sub_req = req.clone();
            if caller_project.is_some_and(|c| c != p.id) {
                // Other repos query their default branch unless specifically requested.
                sub_req.branch = None;
                sub_req.include_uncommitted = false;
            }
            if let Ok(r) = self.query_project(state, p.id, &sub_req).await {
                merged.dirty_files_overlaid += r.dirty_files_overlaid;
                merged.symbols.extend(r.symbols);
                merged.callers.extend(r.callers);
                merged.callees.extend(r.callees);
                merged.paths.extend(r.paths);
                merged.tests.extend(r.tests);
                merged.snippets.extend(r.snippets);
            }
        }
        let limit = req.limit.unwrap_or(20).clamp(1, 100) as usize;
        merged.symbols.truncate(limit);
        merged.callers.truncate(limit * 2);
        merged.callees.truncate(limit * 2);
        merged.tests.truncate(20);
        merged.snippets.truncate(12);
        merged.rendered = render_response(&merged);
        Ok(merged)
    }
}
