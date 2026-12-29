//! Cached per-commit CI/CD status and check details (`commit_ci` table).

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor, SqlitePool, sqlite::SqliteRow};
use std::collections::HashMap;
use turnout_protocol::{
    api::{CommitCi, CommitCiCheck, CommitCiState},
    ids::ProjectId,
};

const STATE_NONE: &str = "none";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitCiRow {
    pub sha: String,
    /// `None` when the commit was checked and the forge reported zero checks.
    pub ci: Option<CommitCi>,
    pub etag: Option<String>,
    pub updated_at: i64,
}

fn from_row(r: &SqliteRow) -> Result<CommitCiRow, sqlx::Error> {
    let sha: String = r.try_get("sha")?;
    let state_raw: String = r.try_get("state")?;
    let checks_json: String = r.try_get("checks_json")?;
    let etag: Option<String> = r.try_get("etag")?;
    let updated_at: i64 = r.try_get("updated_at")?;
    let ci = if state_raw == STATE_NONE {
        None
    } else {
        let state: CommitCiState = parse_col("state", &state_raw)?;
        let checks: Vec<CommitCiCheck> = json_col("checks_json", &checks_json)?;
        Some(CommitCi {
            state,
            checks,
            updated_at,
        })
    };
    Ok(CommitCiRow {
        sha,
        ci,
        etag,
        updated_at,
    })
}

/// Fetch cached CI snapshots for a batch of commit SHAs in one project.
pub async fn get_for_shas(
    db: &SqlitePool,
    project_id: ProjectId,
    shas: &[String],
) -> Result<HashMap<String, CommitCiRow>, sqlx::Error> {
    let mut out = HashMap::new();
    if shas.is_empty() {
        return Ok(out);
    }
    let pid = project_id.to_string();
    // Chunk below SQLite's bind parameter limit (999).
    for chunk in shas.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT sha, state, checks_json, etag, updated_at \
             FROM commit_ci WHERE project_id = ? AND sha IN ({placeholders})"
        );
        let mut q = sqlx::query(&sql).bind(&pid);
        for sha in chunk {
            q = q.bind(sha);
        }
        let rows = q.fetch_all(db).await?;
        for r in &rows {
            let row = from_row(r)?;
            out.insert(row.sha.clone(), row);
        }
    }
    Ok(out)
}

/// Store or replace the CI snapshot for `(project_id, sha)`.
pub async fn upsert<'e>(
    ex: impl SqliteExecutor<'e>,
    project_id: ProjectId,
    sha: &str,
    ci: Option<&CommitCi>,
    etag: Option<&str>,
    updated_at: i64,
) -> Result<(), sqlx::Error> {
    let (state, checks_json) = match ci {
        Some(c) => (c.state.as_str(), to_json(&c.checks)?),
        None => (STATE_NONE, "[]".to_owned()),
    };
    sqlx::query(
        "INSERT INTO commit_ci (project_id, sha, state, checks_json, etag, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(project_id, sha) DO UPDATE SET
             state = excluded.state,
             checks_json = excluded.checks_json,
             etag = excluded.etag,
             updated_at = excluded.updated_at",
    )
    .bind(project_id.to_string())
    .bind(sha)
    .bind(state)
    .bind(checks_json)
    .bind(etag)
    .bind(updated_at)
    .execute(ex)
    .await?;
    Ok(())
}

/// Bump `updated_at` after a `304 Not Modified` so TTL checks know this row was just verified.
pub async fn touch<'e>(
    ex: impl SqliteExecutor<'e>,
    project_id: ProjectId,
    sha: &str,
    updated_at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE commit_ci SET updated_at = ? WHERE project_id = ? AND sha = ?")
        .bind(updated_at)
        .bind(project_id.to_string())
        .bind(sha)
        .execute(ex)
        .await?;
    Ok(())
}
