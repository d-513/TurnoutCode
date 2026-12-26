//! Per-project isolated SQLite + FTS5 Code Graph store (`<data_dir>/codegraph/<project_id>.db`).
//!
//! Architecture (1× disk across any number of branches):
//! - Stores ONE full graph in `nodes`, `edges`, `nodes_fts`, and `branch_files` for the project's
//!   base (`default_branch`), including its uncommitted working-tree files.
//! - Stores a shared content-addressed `blob_cache(content_hash, file_path)` across all branches
//!   and uncommitted edits so unchanged files are NEVER re-parsed.
//! - Non-default branches store ONLY lightweight metadata (`active_branches`) and their differing
//!   file cache references (`branch_diff_refs`) — zero duplicated nodes/edges/FTS5 rows.

use crate::extract::extract_file;
use crate::filter::is_likely_binary;
use crate::resolve::resolve_graph;
use crate::scip::{ScipResolvedEdge, distill_scip_edges, parse_scip};
use crate::types::{FileExtraction, FileInput, GraphEdgeRow, SymbolNode, compute_tree_hash};
use sqlx::{
    Connection, Executor, Row, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use turnout_protocol::codegraph::{CodeGraphWarning, EdgeProvenance, IndexedBranch, ScipStatus};
use turnout_protocol::now_ms;

const SCHEMA_VERSION: i64 = 2;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    version         INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS blob_cache (
    content_hash    TEXT NOT NULL,
    file_path       TEXT NOT NULL,
    language        TEXT NOT NULL,
    extraction_json TEXT NOT NULL,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (content_hash, file_path)
);

CREATE TABLE IF NOT EXISTS base_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    branch          TEXT NOT NULL,
    commit_sha      TEXT NOT NULL,
    state_hash      TEXT NOT NULL,
    indexed_at      INTEGER NOT NULL,
    file_count      INTEGER NOT NULL,
    symbol_count    INTEGER NOT NULL,
    edge_count      INTEGER NOT NULL,
    dirty_count     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS active_branches (
    branch          TEXT PRIMARY KEY,
    commit_sha      TEXT NOT NULL,
    state_hash      TEXT NOT NULL,
    indexed_at      INTEGER NOT NULL,
    changed_files   INTEGER NOT NULL,
    dirty_count     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS branch_diff_refs (
    branch          TEXT NOT NULL,
    file_path       TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    PRIMARY KEY (branch, file_path)
);

CREATE TABLE IF NOT EXISTS base_files (
    file_path       TEXT PRIMARY KEY,
    content_hash    TEXT NOT NULL,
    language        TEXT NOT NULL,
    size_bytes      INTEGER NOT NULL,
    dirty           INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS nodes (
    id              TEXT PRIMARY KEY,
    file_path       TEXT NOT NULL,
    language        TEXT NOT NULL,
    kind            TEXT NOT NULL,
    name            TEXT NOT NULL,
    qualified_name  TEXT NOT NULL,
    start_line      INTEGER NOT NULL,
    end_line        INTEGER NOT NULL,
    start_col       INTEGER NOT NULL,
    end_col         INTEGER NOT NULL,
    visibility      TEXT,
    is_exported     INTEGER NOT NULL,
    is_async        INTEGER NOT NULL,
    is_test         INTEGER NOT NULL,
    dirty           INTEGER NOT NULL DEFAULT 0,
    signature       TEXT,
    docstring       TEXT
);
CREATE INDEX IF NOT EXISTS idx_nodes_file ON nodes (file_path);
CREATE INDEX IF NOT EXISTS idx_nodes_name ON nodes (name);
CREATE INDEX IF NOT EXISTS idx_nodes_kind ON nodes (kind);

CREATE TABLE IF NOT EXISTS edges (
    source_id       TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    kind            TEXT NOT NULL,
    provenance      TEXT NOT NULL,
    line            INTEGER,
    PRIMARY KEY (source_id, target_id, kind)
);
CREATE INDEX IF NOT EXISTS idx_edges_source ON edges (source_id, kind);
CREATE INDEX IF NOT EXISTS idx_edges_target ON edges (target_id, kind);

CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts USING fts5(
    id UNINDEXED,
    name,
    qualified_name,
    file_path,
    signature,
    docstring,
    tokenize = 'unicode61 tokenchars ''_'''
);

CREATE TABLE IF NOT EXISTS scip_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    tool_name       TEXT,
    tool_version    TEXT,
    commit_sha      TEXT,
    imported_at     INTEGER NOT NULL,
    covered_files   INTEGER NOT NULL,
    scip_edges      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS scip_files (
    file_path       TEXT PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS scip_edges (
    source_file     TEXT NOT NULL,
    source_line     INTEGER NOT NULL,
    target_file     TEXT NOT NULL,
    target_line     INTEGER NOT NULL,
    kind            TEXT NOT NULL,
    scip_symbol     TEXT NOT NULL,
    PRIMARY KEY (source_file, source_line, target_file, target_line, kind)
);

CREATE TABLE IF NOT EXISTS parse_warnings (
    branch          TEXT NOT NULL,
    file_path       TEXT NOT NULL,
    message         TEXT NOT NULL,
    at              INTEGER NOT NULL
);
"#;

/// Progress callback payload emitted while indexing.
#[derive(Clone, Debug)]
pub struct IndexProgress {
    pub phase: &'static str,
    pub files_done: u32,
    pub files_total: u32,
}

/// Summary returned after indexing the base branch.
#[derive(Clone, Debug)]
pub struct BranchIndexSummary {
    pub branch: String,
    pub commit_sha: String,
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
    pub dirty_count: u32,
    pub cache_hits: u32,
    pub parsed_files: u32,
    pub duration_ms: u64,
    pub skipped_unchanged: bool,
}

/// Aggregate snapshot of the store's stats (used to update Hub `project_codegraph_status`).
#[derive(Clone, Debug, Default)]
pub struct StoreStats {
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
    pub languages: BTreeMap<String, u32>,
    pub branches: Vec<IndexedBranch>,
    pub scip: Option<ScipStatus>,
    pub disk_bytes: u64,
    pub warnings: Vec<CodeGraphWarning>,
}

/// Loaded base graph ready for querying or overlaying.
pub(crate) struct BaseGraph {
    pub commit_sha: String,
    pub nodes: Vec<(SymbolNode, bool)>,
    pub edges: Vec<GraphEdgeRow>,
}

#[derive(Clone, Debug)]
pub struct CodeGraphStore {
    path: PathBuf,
}

impl CodeGraphStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn exists(&self) -> bool {
        tokio::fs::try_exists(&self.path).await.unwrap_or(false)
    }

    /// Exact disk usage across the SQLite DB, WAL, and SHM files.
    pub async fn disk_bytes(&self) -> u64 {
        let mut total = 0u64;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut os = self.path.clone().into_os_string();
            os.push(suffix);
            if let Ok(meta) = tokio::fs::metadata(PathBuf::from(os)).await {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }

    /// Completely delete the store files (0 bytes on disk).
    pub async fn clear(&self) -> std::io::Result<()> {
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let mut os = self.path.clone().into_os_string();
            os.push(suffix);
            match tokio::fs::remove_file(PathBuf::from(os)).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub(crate) async fn connect(&self) -> anyhow::Result<SqliteConnection> {
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let open = || {
            SqliteConnectOptions::new()
                .filename(&self.path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(Duration::from_secs(30))
        };
        let mut conn = SqliteConnection::connect_with(&open()).await?;
        // Rebuild cleanly if an older on-disk schema version is present (no backward-compat shims).
        let ver: Option<i64> = sqlx::query_scalar("SELECT version FROM schema_meta WHERE id = 1")
            .fetch_optional(&mut conn)
            .await
            .ok()
            .flatten();
        if ver != Some(SCHEMA_VERSION) {
            let has_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .fetch_one(&mut conn)
            .await
            .unwrap_or(0);
            if has_tables > 0 {
                drop(conn);
                let _ = self.clear().await;
                conn = SqliteConnection::connect_with(&open()).await?;
            }
            conn.execute(SCHEMA).await?;
            sqlx::query(
                "INSERT INTO schema_meta (id, version) VALUES (1, ?)
                 ON CONFLICT(id) DO UPDATE SET version = excluded.version",
            )
            .bind(SCHEMA_VERSION)
            .execute(&mut conn)
            .await?;
        }
        Ok(conn)
    }

    /// Index the project's base (`default_branch`) working tree (committed + uncommitted files).
    /// Files whose `(content_hash, file_path)` are in `blob_cache` are NEVER re-parsed.
    pub async fn index_base_branch<F, Fut, P>(
        &self,
        branch: &str,
        commit_sha: &str,
        files: &[FileInput],
        force: bool,
        mut load_bytes: F,
        mut on_progress: P,
    ) -> anyhow::Result<BranchIndexSummary>
    where
        F: FnMut(&FileInput) -> Fut,
        Fut: Future<Output = anyhow::Result<Vec<u8>>>,
        P: FnMut(IndexProgress),
    {
        let t0 = Instant::now();
        let state_hash = compute_tree_hash(commit_sha, files);
        let mut conn = self.connect().await?;

        if !force
            && let Some(row) = sqlx::query(
                "SELECT branch, state_hash, file_count, symbol_count, edge_count, dirty_count
                 FROM base_meta WHERE id = 1",
            )
            .fetch_optional(&mut conn)
            .await?
        {
            let existing_branch: String = row.try_get("branch")?;
            let existing_hash: String = row.try_get("state_hash")?;
            if existing_branch == branch && existing_hash == state_hash {
                let fc = row.try_get::<i64, _>("file_count")? as u32;
                return Ok(BranchIndexSummary {
                    branch: branch.to_owned(),
                    commit_sha: commit_sha.to_owned(),
                    file_count: fc,
                    symbol_count: row.try_get::<i64, _>("symbol_count")? as u32,
                    edge_count: row.try_get::<i64, _>("edge_count")? as u32,
                    dirty_count: row.try_get::<i64, _>("dirty_count")? as u32,
                    cache_hits: fc,
                    parsed_files: 0,
                    duration_ms: t0.elapsed().as_millis() as u64,
                    skipped_unchanged: true,
                });
            }
        }

        let total = files.len() as u32;
        on_progress(IndexProgress {
            phase: "extracting",
            files_done: 0,
            files_total: total,
        });

        let mut cached: HashMap<(String, String), FileExtraction> = HashMap::new();
        if !force {
            let rows =
                sqlx::query("SELECT content_hash, file_path, extraction_json FROM blob_cache")
                    .fetch_all(&mut conn)
                    .await?;
            for r in rows {
                let h: String = r.try_get("content_hash")?;
                let p: String = r.try_get("file_path")?;
                let json: String = r.try_get("extraction_json")?;
                if let Ok(ex) = serde_json::from_str::<FileExtraction>(&json) {
                    cached.insert((h, p), ex);
                }
            }
        }

        let mut extractions: Vec<FileExtraction> = Vec::with_capacity(files.len());
        let mut newly_cached: Vec<(String, FileExtraction)> = Vec::new();
        let mut file_records: Vec<(&FileInput, String)> = Vec::with_capacity(files.len());
        let mut dirty_paths: HashSet<String> = HashSet::new();
        let mut cache_hits = 0u32;
        let mut parsed_files = 0u32;
        let mut warnings: Vec<(String, String)> = Vec::new();

        for (i, file) in files.iter().enumerate() {
            if file.dirty {
                dirty_paths.insert(file.file_path.clone());
            }
            let key = (file.content_hash.clone(), file.file_path.clone());
            if let Some(ex) = cached.remove(&key) {
                cache_hits += 1;
                for w in &ex.warnings {
                    warnings.push((file.file_path.clone(), w.clone()));
                }
                file_records.push((file, ex.language.clone()));
                extractions.push(ex);
            } else {
                match load_bytes(file).await {
                    Ok(bytes) => {
                        if is_likely_binary(&bytes) {
                            continue;
                        }
                        let text = String::from_utf8_lossy(&bytes);
                        match extract_file(&file.file_path, &text, None) {
                            Ok(ex) => {
                                parsed_files += 1;
                                for w in &ex.warnings {
                                    warnings.push((file.file_path.clone(), w.clone()));
                                }
                                file_records.push((file, ex.language.clone()));
                                newly_cached.push((file.content_hash.clone(), ex.clone()));
                                extractions.push(ex);
                            }
                            Err(e) => {
                                warnings
                                    .push((file.file_path.clone(), format!("extract failed: {e}")));
                            }
                        }
                    }
                    Err(e) => {
                        warnings.push((file.file_path.clone(), format!("read failed: {e}")));
                    }
                }
            }

            if (i + 1) % 16 == 0 || i + 1 == files.len() {
                on_progress(IndexProgress {
                    phase: "extracting",
                    files_done: (i + 1) as u32,
                    files_total: total,
                });
            }
        }

        on_progress(IndexProgress {
            phase: "resolving",
            files_done: total,
            files_total: total,
        });

        let (scip_files, scip_edges) = load_scip_overlay(&mut conn).await?;
        let (nodes, edges) = resolve_graph(&extractions, &scip_edges, &scip_files);

        on_progress(IndexProgress {
            phase: "writing",
            files_done: total,
            files_total: total,
        });

        let now = now_ms();
        let file_count = file_records.len() as u32;
        let symbol_count = nodes.iter().filter(|n| n.kind != "file").count() as u32;
        let edge_count = edges.len() as u32;
        let dirty_count = file_records.iter().filter(|(f, _)| f.dirty).count() as u32;

        let mut tx = conn.begin().await?;

        for (hash, ex) in &newly_cached {
            let json = serde_json::to_string(ex)?;
            sqlx::query(
                "INSERT INTO blob_cache (content_hash, file_path, language, extraction_json, updated_at)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(content_hash, file_path) DO UPDATE SET
                   language = excluded.language,
                   extraction_json = excluded.extraction_json,
                   updated_at = excluded.updated_at",
            )
            .bind(hash)
            .bind(&ex.file_path)
            .bind(&ex.language)
            .bind(&json)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        for stmt in [
            "DELETE FROM base_files",
            "DELETE FROM nodes",
            "DELETE FROM edges",
            "DELETE FROM nodes_fts",
            "DELETE FROM parse_warnings",
        ] {
            sqlx::query(stmt).execute(&mut *tx).await?;
        }

        for (file, lang) in &file_records {
            sqlx::query(
                "INSERT INTO base_files (file_path, content_hash, language, size_bytes, dirty)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&file.file_path)
            .bind(&file.content_hash)
            .bind(lang)
            .bind(file.size_bytes as i64)
            .bind(i64::from(file.dirty))
            .execute(&mut *tx)
            .await?;
        }

        for n in &nodes {
            let is_dirty = dirty_paths.contains(&n.file_path);
            sqlx::query(
                "INSERT INTO nodes (id, file_path, language, kind, name, qualified_name,
                 start_line, end_line, start_col, end_col, visibility, is_exported, is_async,
                 is_test, dirty, signature, docstring)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&n.id)
            .bind(&n.file_path)
            .bind(&n.language)
            .bind(&n.kind)
            .bind(&n.name)
            .bind(&n.qualified_name)
            .bind(n.start_line as i64)
            .bind(n.end_line as i64)
            .bind(n.start_col as i64)
            .bind(n.end_col as i64)
            .bind(&n.visibility)
            .bind(i64::from(n.is_exported))
            .bind(i64::from(n.is_async))
            .bind(i64::from(n.is_test))
            .bind(i64::from(is_dirty))
            .bind(&n.signature)
            .bind(&n.docstring)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO nodes_fts (id, name, qualified_name, file_path, signature, docstring)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&n.id)
            .bind(&n.name)
            .bind(&n.qualified_name)
            .bind(&n.file_path)
            .bind(n.signature.as_deref().unwrap_or(""))
            .bind(n.docstring.as_deref().unwrap_or(""))
            .execute(&mut *tx)
            .await?;
        }

        for e in &edges {
            sqlx::query(
                "INSERT OR REPLACE INTO edges (source_id, target_id, kind, provenance, line)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&e.source_id)
            .bind(&e.target_id)
            .bind(&e.kind)
            .bind(e.provenance.as_str())
            .bind(e.line.map(i64::from))
            .execute(&mut *tx)
            .await?;
        }

        for (file_path, message) in warnings.into_iter().take(200) {
            sqlx::query(
                "INSERT INTO parse_warnings (branch, file_path, message, at) VALUES (?, ?, ?, ?)",
            )
            .bind(branch)
            .bind(&file_path)
            .bind(&message)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        sqlx::query(
            "INSERT INTO base_meta
             (id, branch, commit_sha, state_hash, indexed_at, file_count, symbol_count, edge_count, dirty_count)
             VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
               branch = excluded.branch,
               commit_sha = excluded.commit_sha,
               state_hash = excluded.state_hash,
               indexed_at = excluded.indexed_at,
               file_count = excluded.file_count,
               symbol_count = excluded.symbol_count,
               edge_count = excluded.edge_count,
               dirty_count = excluded.dirty_count",
        )
        .bind(branch)
        .bind(commit_sha)
        .bind(&state_hash)
        .bind(now)
        .bind(i64::from(file_count))
        .bind(i64::from(symbol_count))
        .bind(i64::from(edge_count))
        .bind(i64::from(dirty_count))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(BranchIndexSummary {
            branch: branch.to_owned(),
            commit_sha: commit_sha.to_owned(),
            file_count,
            symbol_count,
            edge_count,
            dirty_count,
            cache_hits,
            parsed_files,
            duration_ms: t0.elapsed().as_millis() as u64,
            skipped_unchanged: false,
        })
    }

    /// Pre-warm `blob_cache` for files on a non-default branch that differ from `base_files`
    /// without duplicating any `nodes`, `edges`, or `nodes_fts` rows.
    pub async fn warm_branch_overlay<F, Fut>(
        &self,
        branch: &str,
        commit_sha: &str,
        diff_files: &[FileInput],
        dirty_count: u32,
        mut load_bytes: F,
    ) -> anyhow::Result<u32>
    where
        F: FnMut(&FileInput) -> Fut,
        Fut: Future<Output = anyhow::Result<Vec<u8>>>,
    {
        let state_hash = compute_tree_hash(commit_sha, diff_files);
        let mut conn = self.connect().await?;

        if let Some(existing_hash) = sqlx::query_scalar::<_, String>(
            "SELECT state_hash FROM active_branches WHERE branch = ?",
        )
        .bind(branch)
        .fetch_optional(&mut conn)
        .await?
            && existing_hash == state_hash
        {
            return Ok(0);
        }

        let mut parsed = 0u32;
        let mut newly_cached: Vec<(String, FileExtraction)> = Vec::new();
        for f in diff_files {
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM blob_cache WHERE content_hash = ? AND file_path = ?",
            )
            .bind(&f.content_hash)
            .bind(&f.file_path)
            .fetch_optional(&mut conn)
            .await?;
            if exists.is_some() {
                continue;
            }
            if let Ok(bytes) = load_bytes(f).await
                && !is_likely_binary(&bytes)
            {
                let text = String::from_utf8_lossy(&bytes);
                if let Ok(ex) = extract_file(&f.file_path, &text, None) {
                    parsed += 1;
                    newly_cached.push((f.content_hash.clone(), ex));
                }
            }
        }

        let now = now_ms();
        let mut tx = conn.begin().await?;
        for (hash, ex) in &newly_cached {
            let json = serde_json::to_string(ex)?;
            sqlx::query(
                "INSERT INTO blob_cache (content_hash, file_path, language, extraction_json, updated_at)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(content_hash, file_path) DO UPDATE SET
                   language = excluded.language,
                   extraction_json = excluded.extraction_json,
                   updated_at = excluded.updated_at",
            )
            .bind(hash)
            .bind(&ex.file_path)
            .bind(&ex.language)
            .bind(&json)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        sqlx::query("DELETE FROM branch_diff_refs WHERE branch = ?")
            .bind(branch)
            .execute(&mut *tx)
            .await?;
        for f in diff_files {
            sqlx::query(
                "INSERT OR REPLACE INTO branch_diff_refs (branch, file_path, content_hash)
                 VALUES (?, ?, ?)",
            )
            .bind(branch)
            .bind(&f.file_path)
            .bind(&f.content_hash)
            .execute(&mut *tx)
            .await?;
        }

        sqlx::query(
            "INSERT INTO active_branches (branch, commit_sha, state_hash, indexed_at, changed_files, dirty_count)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(branch) DO UPDATE SET
               commit_sha = excluded.commit_sha,
               state_hash = excluded.state_hash,
               indexed_at = excluded.indexed_at,
               changed_files = excluded.changed_files,
               dirty_count = excluded.dirty_count",
        )
        .bind(branch)
        .bind(commit_sha)
        .bind(&state_hash)
        .bind(now)
        .bind(diff_files.len() as i64)
        .bind(i64::from(dirty_count))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(parsed)
    }

    /// Return the indexed base branch's `file_path -> (content_hash, dirty)` map.
    pub async fn base_file_hashes(&self) -> anyhow::Result<HashMap<String, (String, bool)>> {
        if !self.exists().await {
            return Ok(HashMap::new());
        }
        let mut conn = self.connect().await?;
        let rows = sqlx::query("SELECT file_path, content_hash, dirty FROM base_files")
            .fetch_all(&mut conn)
            .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for r in rows {
            out.insert(
                r.try_get("file_path")?,
                (
                    r.try_get("content_hash")?,
                    r.try_get::<i64, _>("dirty")? != 0,
                ),
            );
        }
        Ok(out)
    }

    /// Look up `(content_hash, file_path)` in `blob_cache`, parsing and persisting on miss.
    pub(crate) async fn get_or_extract_cached(
        &self,
        file_path: &str,
        content_hash: Option<&str>,
        content: &str,
    ) -> anyhow::Result<FileExtraction> {
        let Some(hash) = content_hash else {
            return extract_file(file_path, content, None);
        };
        if self.exists().await
            && let Ok(mut conn) = self.connect().await
        {
            if let Ok(Some(json)) = sqlx::query_scalar::<_, String>(
                "SELECT extraction_json FROM blob_cache WHERE content_hash = ? AND file_path = ?",
            )
            .bind(hash)
            .bind(file_path)
            .fetch_optional(&mut conn)
            .await
                && let Ok(ex) = serde_json::from_str::<FileExtraction>(&json)
            {
                return Ok(ex);
            }
            let ex = extract_file(file_path, content, None)?;
            if let Ok(json) = serde_json::to_string(&ex) {
                let _ = sqlx::query(
                    "INSERT INTO blob_cache (content_hash, file_path, language, extraction_json, updated_at)
                     VALUES (?, ?, ?, ?, ?)
                     ON CONFLICT(content_hash, file_path) DO UPDATE SET
                       language = excluded.language,
                       extraction_json = excluded.extraction_json,
                       updated_at = excluded.updated_at",
                )
                .bind(hash)
                .bind(&ex.file_path)
                .bind(&ex.language)
                .bind(&json)
                .bind(now_ms())
                .execute(&mut conn)
                .await;
            }
            return Ok(ex);
        }
        extract_file(file_path, content, None)
    }

    /// Record a non-fatal warning (e.g., when SCIP indexing is enabled but no indexer is on a node).
    pub async fn append_warning(
        &self,
        branch: &str,
        file_path: &str,
        message: &str,
    ) -> anyhow::Result<()> {
        let mut conn = self.connect().await?;
        sqlx::query(
            "INSERT INTO parse_warnings (branch, file_path, message, at) VALUES (?, ?, ?, ?)",
        )
        .bind(branch)
        .bind(file_path)
        .bind(message)
        .bind(now_ms())
        .execute(&mut conn)
        .await?;
        Ok(())
    }

    /// Clear previous warnings for a given logical `file_path` (e.g. `"scip"`).
    pub async fn clear_warnings_for_path(&self, file_path: &str) -> anyhow::Result<()> {
        if !self.exists().await {
            return Ok(());
        }
        let mut conn = self.connect().await?;
        sqlx::query("DELETE FROM parse_warnings WHERE file_path = ?")
            .bind(file_path)
            .execute(&mut conn)
            .await?;
        Ok(())
    }

    /// Commit SHA the current SCIP overlay was generated from (if any).
    pub async fn scip_commit_sha(&self) -> anyhow::Result<Option<String>> {
        if !self.exists().await {
            return Ok(None);
        }
        let mut conn = self.connect().await?;
        Ok(
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT commit_sha FROM scip_meta WHERE id = 1",
            )
            .fetch_optional(&mut conn)
            .await?
            .flatten(),
        )
    }

    /// Import a SCIP protobuf or JSON index and upgrade matching edges on the base branch.
    pub async fn import_scip(
        &self,
        bytes: &[u8],
        tool_override: Option<&str>,
        commit_sha: Option<&str>,
    ) -> anyhow::Result<ScipStatus> {
        let parsed = parse_scip(bytes)?;
        let (covered_files, scip_edges) = distill_scip_edges(&parsed);
        let now = now_ms();
        let tool_name = tool_override
            .map(str::to_owned)
            .or(parsed.tool_name.clone());
        let tool_version = parsed.tool_version.clone();

        let mut conn = self.connect().await?;
        let mut tx = conn.begin().await?;
        sqlx::query("DELETE FROM scip_files")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM scip_edges")
            .execute(&mut *tx)
            .await?;

        for f in &covered_files {
            sqlx::query("INSERT OR IGNORE INTO scip_files (file_path) VALUES (?)")
                .bind(f)
                .execute(&mut *tx)
                .await?;
        }
        for e in &scip_edges {
            sqlx::query(
                "INSERT OR REPLACE INTO scip_edges (source_file, source_line, target_file, target_line, kind, scip_symbol)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&e.source_file)
            .bind(i64::from(e.source_line))
            .bind(&e.target_file)
            .bind(i64::from(e.target_line))
            .bind(&e.kind)
            .bind(&e.scip_symbol)
            .execute(&mut *tx)
            .await?;
        }

        // Upgrade matching edges in the base branch immediately.
        let base_nodes = load_nodes_tx(&mut tx).await?;
        let mut applied_edges = 0u32;
        if !base_nodes.is_empty() {
            let mut by_file: HashMap<&str, Vec<usize>> = HashMap::new();
            for (idx, (n, _)) in base_nodes.iter().enumerate() {
                by_file.entry(n.file_path.as_str()).or_default().push(idx);
            }
            let plain: Vec<SymbolNode> = base_nodes.iter().map(|(n, _)| n.clone()).collect();
            for se in &scip_edges {
                let Some(src_i) = crate::resolve::find_enclosing_node(
                    &plain,
                    &by_file,
                    &se.source_file,
                    se.source_line,
                ) else {
                    continue;
                };
                let Some(dst_i) = crate::resolve::find_enclosing_node(
                    &plain,
                    &by_file,
                    &se.target_file,
                    se.target_line,
                ) else {
                    continue;
                };
                if src_i == dst_i {
                    continue;
                }
                sqlx::query(
                    "INSERT INTO edges (source_id, target_id, kind, provenance, line)
                     VALUES (?, ?, ?, 'scip', ?)
                     ON CONFLICT(source_id, target_id, kind) DO UPDATE SET
                       provenance = 'scip',
                       line = excluded.line",
                )
                .bind(&plain[src_i].id)
                .bind(&plain[dst_i].id)
                .bind(&se.kind)
                .bind(i64::from(se.source_line))
                .execute(&mut *tx)
                .await?;
                applied_edges += 1;
            }
            let total_edges: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM edges")
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query("UPDATE base_meta SET edge_count = ? WHERE id = 1")
                .bind(total_edges)
                .execute(&mut *tx)
                .await?;
        }

        let scip_edge_count = applied_edges.max(scip_edges.len() as u32);
        let status = ScipStatus {
            tool_name: tool_name.clone(),
            tool_version: tool_version.clone(),
            imported_at: now,
            covered_files: covered_files.len() as u32,
            scip_edges: scip_edge_count,
        };
        sqlx::query(
            "INSERT INTO scip_meta (id, tool_name, tool_version, commit_sha, imported_at, covered_files, scip_edges)
             VALUES (1, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
               tool_name = excluded.tool_name,
               tool_version = excluded.tool_version,
               commit_sha = excluded.commit_sha,
               imported_at = excluded.imported_at,
               covered_files = excluded.covered_files,
               scip_edges = excluded.scip_edges",
        )
        .bind(&status.tool_name)
        .bind(&status.tool_version)
        .bind(commit_sha)
        .bind(status.imported_at)
        .bind(i64::from(status.covered_files))
        .bind(i64::from(status.scip_edges))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(status)
    }

    /// Prune deleted branches and garbage-collect unreferenced `blob_cache` entries.
    pub async fn prune_stale_branches(
        &self,
        live_branches: &HashSet<String>,
    ) -> anyhow::Result<()> {
        if !self.exists().await {
            return Ok(());
        }
        let mut conn = self.connect().await?;
        let existing: Vec<String> = sqlx::query_scalar("SELECT branch FROM active_branches")
            .fetch_all(&mut conn)
            .await?;
        let mut tx = conn.begin().await?;
        for b in existing {
            if !live_branches.contains(&b) {
                sqlx::query("DELETE FROM active_branches WHERE branch = ?")
                    .bind(&b)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM branch_diff_refs WHERE branch = ?")
                    .bind(&b)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        sqlx::query(
            "DELETE FROM blob_cache WHERE NOT EXISTS (
                SELECT 1 FROM base_files bf
                WHERE bf.content_hash = blob_cache.content_hash
                  AND bf.file_path = blob_cache.file_path
            ) AND NOT EXISTS (
                SELECT 1 FROM branch_diff_refs dr
                WHERE dr.content_hash = blob_cache.content_hash
                  AND dr.file_path = blob_cache.file_path
            )",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Prune a single deleted branch and GC unreferenced `blob_cache` entries.
    pub async fn prune_branch(&self, branch: &str) -> anyhow::Result<()> {
        if !self.exists().await {
            return Ok(());
        }
        let mut conn = self.connect().await?;
        let mut tx = conn.begin().await?;
        sqlx::query("DELETE FROM active_branches WHERE branch = ?")
            .bind(branch)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM branch_diff_refs WHERE branch = ?")
            .bind(branch)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM blob_cache WHERE NOT EXISTS (
                SELECT 1 FROM base_files bf
                WHERE bf.content_hash = blob_cache.content_hash
                  AND bf.file_path = blob_cache.file_path
            ) AND NOT EXISTS (
                SELECT 1 FROM branch_diff_refs dr
                WHERE dr.content_hash = blob_cache.content_hash
                  AND dr.file_path = blob_cache.file_path
            )",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Collect accurate stats across the store (base branch + active overlaid branches + disk bytes).
    pub async fn stats(&self) -> anyhow::Result<StoreStats> {
        if !self.exists().await {
            return Ok(StoreStats::default());
        }
        let mut conn = self.connect().await?;
        let mut branches = Vec::new();
        let mut file_count = 0u32;
        let mut symbol_count = 0u32;
        let mut edge_count = 0u32;

        if let Some(r) = sqlx::query(
            "SELECT branch, commit_sha, indexed_at, file_count, symbol_count, edge_count, dirty_count
             FROM base_meta WHERE id = 1",
        )
        .fetch_optional(&mut conn)
        .await?
        {
            file_count = r.try_get::<i64, _>("file_count")? as u32;
            symbol_count = r.try_get::<i64, _>("symbol_count")? as u32;
            edge_count = r.try_get::<i64, _>("edge_count")? as u32;
            branches.push(IndexedBranch {
                branch: r.try_get("branch")?,
                commit_sha: r.try_get("commit_sha")?,
                indexed_at: r.try_get("indexed_at")?,
                file_count,
                symbol_count,
                edge_count,
                dirty_count: r.try_get::<i64, _>("dirty_count")? as u32,
                is_base: true,
            });
        }

        let active_rows = sqlx::query(
            "SELECT branch, commit_sha, indexed_at, changed_files, dirty_count
             FROM active_branches ORDER BY indexed_at DESC",
        )
        .fetch_all(&mut conn)
        .await?;
        for r in active_rows {
            branches.push(IndexedBranch {
                branch: r.try_get("branch")?,
                commit_sha: r.try_get("commit_sha")?,
                indexed_at: r.try_get("indexed_at")?,
                file_count: r.try_get::<i64, _>("changed_files")? as u32,
                symbol_count: 0,
                edge_count: 0,
                dirty_count: r.try_get::<i64, _>("dirty_count")? as u32,
                is_base: false,
            });
        }

        let mut languages = BTreeMap::new();
        let lang_rows =
            sqlx::query("SELECT language, COUNT(*) AS cnt FROM base_files GROUP BY language")
                .fetch_all(&mut conn)
                .await?;
        for r in lang_rows {
            languages.insert(r.try_get("language")?, r.try_get::<i64, _>("cnt")? as u32);
        }

        let scip = sqlx::query(
            "SELECT tool_name, tool_version, imported_at, covered_files, scip_edges FROM scip_meta WHERE id = 1",
        )
        .fetch_optional(&mut conn)
        .await?
        .map(|r| -> anyhow::Result<ScipStatus> {
            Ok(ScipStatus {
                tool_name: r.try_get("tool_name")?,
                tool_version: r.try_get("tool_version")?,
                imported_at: r.try_get("imported_at")?,
                covered_files: r.try_get::<i64, _>("covered_files")? as u32,
                scip_edges: r.try_get::<i64, _>("scip_edges")? as u32,
            })
        })
        .transpose()?;

        let warn_rows = sqlx::query(
            "SELECT branch, file_path, message, at FROM parse_warnings ORDER BY at DESC LIMIT 50",
        )
        .fetch_all(&mut conn)
        .await?;
        let mut warnings = Vec::with_capacity(warn_rows.len());
        for r in warn_rows {
            warnings.push(CodeGraphWarning {
                branch: r.try_get("branch")?,
                file_path: r.try_get("file_path")?,
                message: r.try_get("message")?,
                at: r.try_get("at")?,
            });
        }

        let disk_bytes = self.disk_bytes().await;
        Ok(StoreStats {
            file_count,
            symbol_count,
            edge_count,
            languages,
            branches,
            scip,
            disk_bytes,
            warnings,
        })
    }

    pub(crate) async fn load_base_graph(&self) -> anyhow::Result<Option<BaseGraph>> {
        if !self.exists().await {
            return Ok(None);
        }
        let mut conn = self.connect().await?;
        let Some(meta) = sqlx::query("SELECT commit_sha FROM base_meta WHERE id = 1")
            .fetch_optional(&mut conn)
            .await?
        else {
            return Ok(None);
        };
        let nodes = load_nodes_conn(&mut conn).await?;
        let edge_rows =
            sqlx::query("SELECT source_id, target_id, kind, provenance, line FROM edges")
                .fetch_all(&mut conn)
                .await?;
        let mut edges = Vec::with_capacity(edge_rows.len());
        for r in edge_rows {
            edges.push(GraphEdgeRow {
                source_id: r.try_get("source_id")?,
                target_id: r.try_get("target_id")?,
                kind: r.try_get("kind")?,
                provenance: EdgeProvenance::parse(&r.try_get::<String, _>("provenance")?),
                line: r.try_get::<Option<i64>, _>("line")?.map(|v| v as u32),
            });
        }
        Ok(Some(BaseGraph {
            commit_sha: meta.try_get("commit_sha")?,
            nodes,
            edges,
        }))
    }

    /// Run an FTS5 search over `nodes_fts` and return ranked node IDs.
    pub(crate) async fn fts_search(
        &self,
        fts_query: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        if !self.exists().await || fts_query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.connect().await?;
        let rows = sqlx::query(
            "SELECT id FROM nodes_fts WHERE nodes_fts MATCH ? ORDER BY bm25(nodes_fts) LIMIT ?",
        )
        .bind(fts_query)
        .bind(i64::from(limit))
        .fetch_all(&mut conn)
        .await;
        match rows {
            Ok(list) => Ok(list
                .into_iter()
                .filter_map(|r| r.try_get("id").ok())
                .collect()),
            Err(_) => Ok(Vec::new()),
        }
    }

    /// Recursive CTE query in SQLite for fast transitive callers when querying base with no overlay.
    pub(crate) async fn recursive_callers(
        &self,
        seed_ids: &[String],
        max_depth: u32,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, u32, String, EdgeProvenance, String)>> {
        if !self.exists().await || seed_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.connect().await?;
        let placeholders = vec!["?"; seed_ids.len()].join(",");
        let sql = format!(
            "WITH RECURSIVE reach(node_id, depth, edge_kind, provenance, via_id) AS (
                SELECT e.source_id, 1, e.kind, e.provenance, e.target_id
                FROM edges e
                WHERE e.target_id IN ({placeholders})
                  AND e.kind IN ('calls', 'imports', 'extends', 'implements', 'instantiates', 'references', 'decorates', 'tests')
                UNION ALL
                SELECT e.source_id, r.depth + 1, e.kind, e.provenance, e.target_id
                FROM edges e
                JOIN reach r ON e.target_id = r.node_id
                WHERE r.depth < ?
                  AND e.kind IN ('calls', 'imports', 'extends', 'implements', 'instantiates', 'references', 'decorates', 'tests')
            )
            SELECT node_id, MIN(depth) AS depth, edge_kind, provenance, via_id
            FROM reach
            WHERE node_id NOT IN ({placeholders})
            GROUP BY node_id
            ORDER BY depth ASC, node_id ASC
            LIMIT ?"
        );
        let mut q = sqlx::query(&sql);
        for id in seed_ids {
            q = q.bind(id);
        }
        q = q.bind(i64::from(max_depth));
        for id in seed_ids {
            q = q.bind(id);
        }
        q = q.bind(i64::from(limit));
        let rows = q.fetch_all(&mut conn).await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((
                r.try_get("node_id")?,
                r.try_get::<i64, _>("depth")? as u32,
                r.try_get("edge_kind")?,
                EdgeProvenance::parse(&r.try_get::<String, _>("provenance")?),
                r.try_get("via_id")?,
            ));
        }
        Ok(out)
    }
}

async fn load_scip_overlay(
    conn: &mut SqliteConnection,
) -> anyhow::Result<(HashSet<String>, Vec<ScipResolvedEdge>)> {
    let files: HashSet<String> = sqlx::query_scalar("SELECT file_path FROM scip_files")
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    let rows = sqlx::query(
        "SELECT source_file, source_line, target_file, target_line, kind, scip_symbol FROM scip_edges",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut edges = Vec::with_capacity(rows.len());
    for r in rows {
        edges.push(ScipResolvedEdge {
            source_file: r.try_get("source_file")?,
            source_line: r.try_get::<i64, _>("source_line")? as u32,
            target_file: r.try_get("target_file")?,
            target_line: r.try_get::<i64, _>("target_line")? as u32,
            kind: r.try_get("kind")?,
            scip_symbol: r.try_get("scip_symbol")?,
        });
    }
    Ok((files, edges))
}

fn row_to_node(r: &sqlx::sqlite::SqliteRow) -> Result<(SymbolNode, bool), sqlx::Error> {
    let dirty = r.try_get::<i64, _>("dirty")? != 0;
    let node = SymbolNode {
        id: r.try_get("id")?,
        file_path: r.try_get("file_path")?,
        language: r.try_get("language")?,
        kind: r.try_get("kind")?,
        name: r.try_get("name")?,
        qualified_name: r.try_get("qualified_name")?,
        start_line: r.try_get::<i64, _>("start_line")? as u32,
        end_line: r.try_get::<i64, _>("end_line")? as u32,
        start_col: r.try_get::<i64, _>("start_col")? as u32,
        end_col: r.try_get::<i64, _>("end_col")? as u32,
        visibility: r.try_get("visibility")?,
        is_exported: r.try_get::<i64, _>("is_exported")? != 0,
        is_async: r.try_get::<i64, _>("is_async")? != 0,
        is_test: r.try_get::<i64, _>("is_test")? != 0,
        signature: r.try_get("signature")?,
        docstring: r.try_get("docstring")?,
    };
    Ok((node, dirty))
}

async fn load_nodes_conn(conn: &mut SqliteConnection) -> anyhow::Result<Vec<(SymbolNode, bool)>> {
    let rows = sqlx::query(
        "SELECT id, file_path, language, kind, name, qualified_name, start_line, end_line,
         start_col, end_col, visibility, is_exported, is_async, is_test, dirty, signature, docstring
         FROM nodes",
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.iter().map(|r| Ok(row_to_node(r)?)).collect()
}

async fn load_nodes_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> anyhow::Result<Vec<(SymbolNode, bool)>> {
    let rows = sqlx::query(
        "SELECT id, file_path, language, kind, name, qualified_name, start_line, end_line,
         start_col, end_col, visibility, is_exported, is_async, is_test, dirty, signature, docstring
         FROM nodes",
    )
    .fetch_all(&mut **tx)
    .await?;
    rows.iter().map(|r| Ok(row_to_node(r)?)).collect()
}
