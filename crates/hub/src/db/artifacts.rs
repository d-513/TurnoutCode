//! `artifacts`, `artifact_versions` (0015): the shared folder of each project, as it is now.

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use std::collections::HashSet;
use turnout_protocol::{
    artifacts::{Artifact, ArtifactKind},
    cas::BlobHash,
    ids::{BlockId, ProjectId, SessionEventId},
};

fn kind_str(k: ArtifactKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "other".into())
}

fn from_row(r: &SqliteRow) -> Result<Artifact, sqlx::Error> {
    let kind: String = r.try_get("kind")?;
    Ok(Artifact {
        path: r.try_get("path")?,
        hash: parse_col("hash", &r.try_get::<String, _>("hash")?)?,
        size: r.try_get("size")?,
        kind: serde_json::from_value(serde_json::Value::String(kind))
            .unwrap_or(ArtifactKind::Other),
        title: r.try_get("title")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        block_id: parse_opt("block_id", r.try_get("block_id")?)?,
        branch: r.try_get("branch")?,
        node_id: parse_opt("node_id", r.try_get("node_id")?)?,
    })
}

/// Sorted by path.
pub async fn list(e: impl SqliteExecutor<'_>, p: ProjectId) -> Result<Vec<Artifact>, sqlx::Error> {
    sqlx::query("SELECT * FROM artifacts WHERE project_id = ? ORDER BY path")
        .bind(p.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    path: &str,
) -> Result<Option<Artifact>, sqlx::Error> {
    sqlx::query("SELECT * FROM artifacts WHERE project_id = ? AND path = ?")
        .bind(p.to_string())
        .bind(path)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn upsert(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    a: &Artifact,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO artifacts (project_id, path, hash, size, kind, title, created_at, updated_at, \
         block_id, branch, node_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (project_id, path) DO UPDATE SET hash = excluded.hash, size = excluded.size, \
         kind = excluded.kind, title = excluded.title, updated_at = excluded.updated_at, \
         block_id = excluded.block_id, branch = excluded.branch, node_id = excluded.node_id",
    )
    .bind(p.to_string())
    .bind(&a.path)
    .bind(a.hash.to_string())
    .bind(a.size)
    .bind(kind_str(a.kind))
    .bind(&a.title)
    .bind(a.created_at)
    .bind(a.updated_at)
    .bind(a.block_id.map(|b| b.to_string()))
    .bind(&a.branch)
    .bind(a.node_id.map(|n| n.to_string()))
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    path: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM artifacts WHERE project_id = ? AND path = ?")
        .bind(p.to_string())
        .bind(path)
        .execute(e)
        .await?;
    Ok(())
}

/// A sandbox wrote a file with this content.
pub async fn add_from_sandbox(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    hash: &BlobHash,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR IGNORE INTO sandbox_files (project_id, hash) VALUES (?, ?)")
        .bind(p.to_string())
        .bind(hash.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Those of `hashes` that a sandbox wrote.
pub async fn from_sandbox(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    hashes: &[&BlobHash],
) -> Result<HashSet<BlobHash>, sqlx::Error> {
    let hashes: Vec<String> = hashes.iter().map(ToString::to_string).collect();
    sqlx::query_scalar::<_, String>(
        "SELECT hash FROM sandbox_files WHERE project_id = ? \
         AND hash IN (SELECT value FROM json_each(?))",
    )
    .bind(p.to_string())
    .bind(serde_json::json!(hashes).to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|h| parse_col("hash", h))
    .collect()
}

pub async fn version(e: impl SqliteExecutor<'_>, p: ProjectId) -> Result<i64, sqlx::Error> {
    Ok(
        sqlx::query_scalar("SELECT version FROM artifact_versions WHERE project_id = ?")
            .bind(p.to_string())
            .fetch_optional(e)
            .await?
            .unwrap_or(0),
    )
}

/// The version after one more change.
pub async fn bump(e: impl SqliteExecutor<'_>, p: ProjectId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO artifact_versions (project_id, version) VALUES (?, 1) \
         ON CONFLICT (project_id) DO UPDATE SET version = version + 1 RETURNING version",
    )
    .bind(p.to_string())
    .fetch_one(e)
    .await
}

/// Every blob any project's folder refers to.
pub async fn hashes(e: impl SqliteExecutor<'_>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT hash FROM artifacts")
        .fetch_all(e)
        .await
}

/// Whether the chat already says that it wrote (or deleted) `path` in this turn.
pub async fn told(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    turn: Option<SessionEventId>,
    path: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM session_events WHERE block_id = ? AND turn IS ? \
         AND event_type = 'artifact' AND json_extract(payload_json, '$.path') = ? LIMIT 1",
    )
    .bind(block.to_string())
    .bind(turn.map(|t| t.to_string()))
    .bind(path)
    .fetch_optional(e)
    .await?
    .is_some())
}
