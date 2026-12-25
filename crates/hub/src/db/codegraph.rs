//! `project_codegraph_config` and `project_codegraph_status` tables.

use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use std::collections::BTreeMap;
use turnout_protocol::codegraph::{
    CodeGraphConfig, CodeGraphState, CodeGraphStatus, CodeGraphWarning, DEFAULT_MAX_FILE_BYTES,
    IndexedBranch, ScipStatus,
};
use turnout_protocol::ids::ProjectId;
use turnout_protocol::now_ms;

fn config_from_row(r: &SqliteRow) -> Result<CodeGraphConfig, sqlx::Error> {
    let globs_raw: String = r.try_get("exclude_globs_json")?;
    let exclude_globs: Vec<String> = serde_json::from_str(&globs_raw).unwrap_or_default();
    Ok(CodeGraphConfig {
        enabled: r.try_get::<i64, _>("enabled")? != 0,
        cross_project: r.try_get::<i64, _>("cross_project")? != 0,
        index_all_branches: r.try_get::<i64, _>("index_all_branches")? != 0,
        max_file_bytes: r.try_get::<i64, _>("max_file_bytes")?.max(1024) as u64,
        exclude_globs,
    })
}

/// Returns default (disabled) config when no row exists so disabled projects store nothing.
pub async fn get_config(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<CodeGraphConfig, sqlx::Error> {
    let row = sqlx::query(
        "SELECT enabled, cross_project, index_all_branches, max_file_bytes, exclude_globs_json
         FROM project_codegraph_config WHERE project_id = ?",
    )
    .bind(project_id.to_string())
    .fetch_optional(e)
    .await?;
    match row {
        Some(r) => config_from_row(&r),
        None => Ok(CodeGraphConfig {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            ..CodeGraphConfig::default()
        }),
    }
}

pub async fn has_explicit_config(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<bool, sqlx::Error> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM project_codegraph_config WHERE project_id = ?")
            .bind(project_id.to_string())
            .fetch_optional(e)
            .await?;
    Ok(exists.is_some())
}

pub async fn upsert_config(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    cfg: &CodeGraphConfig,
) -> Result<(), sqlx::Error> {
    let globs = serde_json::to_string(&cfg.exclude_globs).unwrap_or_else(|_| "[]".into());
    sqlx::query(
        "INSERT INTO project_codegraph_config
         (project_id, enabled, cross_project, index_all_branches, max_file_bytes, exclude_globs_json, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(project_id) DO UPDATE SET
           enabled = excluded.enabled,
           cross_project = excluded.cross_project,
           index_all_branches = excluded.index_all_branches,
           max_file_bytes = excluded.max_file_bytes,
           exclude_globs_json = excluded.exclude_globs_json,
           updated_at = excluded.updated_at",
    )
    .bind(project_id.to_string())
    .bind(i64::from(cfg.enabled))
    .bind(i64::from(cfg.cross_project))
    .bind(i64::from(cfg.index_all_branches))
    .bind(cfg.max_file_bytes as i64)
    .bind(globs)
    .bind(now_ms())
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_enabled(
    e: impl SqliteExecutor<'_>,
) -> Result<Vec<(ProjectId, CodeGraphConfig)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT project_id, enabled, cross_project, index_all_branches, max_file_bytes, exclude_globs_json
         FROM project_codegraph_config WHERE enabled = 1",
    )
    .fetch_all(e)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id_str: String = r.try_get("project_id")?;
        if let Ok(id) = id_str.parse::<ProjectId>() {
            out.push((id, config_from_row(&r)?));
        }
    }
    Ok(out)
}

pub async fn get_status(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    config: CodeGraphConfig,
) -> Result<CodeGraphStatus, sqlx::Error> {
    let row = sqlx::query(
        "SELECT status, phase, files_done, files_total, file_count, symbol_count, edge_count,
                languages_json, branches_json, scip_json, disk_bytes, last_indexed_at,
                last_duration_ms, last_error, warnings_json
         FROM project_codegraph_status WHERE project_id = ?",
    )
    .bind(project_id.to_string())
    .fetch_optional(e)
    .await?;

    let Some(r) = row else {
        return Ok(CodeGraphStatus {
            project_id,
            state: if config.enabled {
                CodeGraphState::Idle
            } else {
                CodeGraphState::Disabled
            },
            config,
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
        });
    };

    let state = if !config.enabled {
        CodeGraphState::Disabled
    } else {
        CodeGraphState::parse(&r.try_get::<String, _>("status")?)
    };
    let languages: BTreeMap<String, u32> =
        serde_json::from_str(&r.try_get::<String, _>("languages_json")?).unwrap_or_default();
    let branches: Vec<IndexedBranch> =
        serde_json::from_str(&r.try_get::<String, _>("branches_json")?).unwrap_or_default();
    let scip: Option<ScipStatus> = r
        .try_get::<Option<String>, _>("scip_json")?
        .and_then(|s| serde_json::from_str(&s).ok());
    let warnings: Vec<CodeGraphWarning> =
        serde_json::from_str(&r.try_get::<String, _>("warnings_json")?).unwrap_or_default();

    Ok(CodeGraphStatus {
        project_id,
        config,
        state,
        phase: r.try_get("phase")?,
        files_done: r.try_get::<i64, _>("files_done")? as u32,
        files_total: r.try_get::<i64, _>("files_total")? as u32,
        file_count: r.try_get::<i64, _>("file_count")? as u32,
        symbol_count: r.try_get::<i64, _>("symbol_count")? as u32,
        edge_count: r.try_get::<i64, _>("edge_count")? as u32,
        languages,
        branches,
        scip,
        disk_bytes: r.try_get::<i64, _>("disk_bytes")?.max(0) as u64,
        last_indexed_at: r.try_get("last_indexed_at")?,
        last_duration_ms: r
            .try_get::<Option<i64>, _>("last_duration_ms")?
            .map(|v| v.max(0) as u64),
        last_error: r.try_get("last_error")?,
        warnings,
    })
}

pub async fn upsert_status(
    e: impl SqliteExecutor<'_>,
    status: &CodeGraphStatus,
) -> Result<(), sqlx::Error> {
    let languages_json = serde_json::to_string(&status.languages).unwrap_or_else(|_| "{}".into());
    let branches_json = serde_json::to_string(&status.branches).unwrap_or_else(|_| "[]".into());
    let scip_json = status
        .scip
        .as_ref()
        .and_then(|s| serde_json::to_string(s).ok());
    let warnings_json = serde_json::to_string(&status.warnings).unwrap_or_else(|_| "[]".into());

    sqlx::query(
        "INSERT INTO project_codegraph_status
         (project_id, status, phase, files_done, files_total, file_count, symbol_count, edge_count,
          languages_json, branches_json, scip_json, disk_bytes, last_indexed_at, last_duration_ms,
          last_error, warnings_json, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(project_id) DO UPDATE SET
           status = excluded.status,
           phase = excluded.phase,
           files_done = excluded.files_done,
           files_total = excluded.files_total,
           file_count = excluded.file_count,
           symbol_count = excluded.symbol_count,
           edge_count = excluded.edge_count,
           languages_json = excluded.languages_json,
           branches_json = excluded.branches_json,
           scip_json = excluded.scip_json,
           disk_bytes = excluded.disk_bytes,
           last_indexed_at = excluded.last_indexed_at,
           last_duration_ms = excluded.last_duration_ms,
           last_error = excluded.last_error,
           warnings_json = excluded.warnings_json,
           updated_at = excluded.updated_at",
    )
    .bind(status.project_id.to_string())
    .bind(status.state.as_str())
    .bind(&status.phase)
    .bind(i64::from(status.files_done))
    .bind(i64::from(status.files_total))
    .bind(i64::from(status.file_count))
    .bind(i64::from(status.symbol_count))
    .bind(i64::from(status.edge_count))
    .bind(languages_json)
    .bind(branches_json)
    .bind(scip_json)
    .bind(status.disk_bytes as i64)
    .bind(status.last_indexed_at)
    .bind(status.last_duration_ms.map(|v| v as i64))
    .bind(&status.last_error)
    .bind(warnings_json)
    .bind(now_ms())
    .execute(e)
    .await?;
    Ok(())
}
