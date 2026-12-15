//! `undo_points` and `message_states` (0020): where branches were, with their uncommitted work.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    cas::CasManifest,
    ids::{BlockId, ProjectId, SessionEventId},
    model::UndoReason,
};

#[derive(Clone, Debug, PartialEq)]
pub struct UndoRow {
    pub id: String,
    pub project_id: ProjectId,
    pub branch: String,
    pub commit: String,
    pub manifest: Option<CasManifest>,
    pub reason: UndoReason,
    pub by: Option<String>,
    pub created_at: i64,
}

fn manifest(r: &SqliteRow) -> Result<Option<CasManifest>, sqlx::Error> {
    r.try_get::<Option<String>, _>("manifest_json")?
        .map(|j| json_col("manifest_json", &j))
        .transpose()
}

fn undo_from_row(r: &SqliteRow) -> Result<UndoRow, sqlx::Error> {
    Ok(UndoRow {
        id: r.try_get("id")?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        commit: r.try_get("commit_sha")?,
        manifest: manifest(r)?,
        reason: parse_col("reason", &r.try_get::<String, _>("reason")?)?,
        by: r.try_get("by_name")?,
        created_at: r.try_get("created_at")?,
    })
}

/// Fails if the branch has one at that very millisecond.
pub async fn insert(e: impl SqliteExecutor<'_>, u: &UndoRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO undo_points (id, project_id, branch, commit_sha, manifest_json, reason, \
         by_name, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&u.id)
    .bind(u.project_id.to_string())
    .bind(&u.branch)
    .bind(&u.commit)
    .bind(u.manifest.as_ref().map(to_json).transpose()?)
    .bind(u.reason.as_str())
    .bind(&u.by)
    .bind(u.created_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Newest first.
pub async fn list(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Vec<UndoRow>, sqlx::Error> {
    sqlx::query(
        "SELECT * FROM undo_points WHERE project_id = ? AND branch = ? ORDER BY created_at DESC",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_all(e)
    .await?
    .iter()
    .map(undo_from_row)
    .collect()
}

pub async fn get(e: impl SqliteExecutor<'_>, id: &str) -> Result<Option<UndoRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM undo_points WHERE id = ?")
        .bind(id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(undo_from_row)
        .transpose()
}

/// Those made before `before`, of every project.
pub async fn older_than(
    e: impl SqliteExecutor<'_>,
    before: i64,
) -> Result<Vec<UndoRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM undo_points WHERE created_at < ?")
        .bind(before)
        .fetch_all(e)
        .await?
        .iter()
        .map(undo_from_row)
        .collect()
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM undo_points WHERE id = ?")
        .bind(id)
        .execute(e)
        .await?;
    Ok(())
}

/// The manifests of all undo points and message states, as JSON.
pub async fn manifests(e: impl SqliteExecutor<'_>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT manifest_json FROM undo_points WHERE manifest_json IS NOT NULL \
         UNION ALL SELECT manifest_json FROM message_states WHERE manifest_json IS NOT NULL",
    )
    .fetch_all(e)
    .await
}

// ---------------------------------------------------------------------------
// message_states
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct MessageState {
    pub event_id: SessionEventId,
    pub block_id: BlockId,
    pub project_id: ProjectId,
    pub branch: String,
    pub commit: String,
    pub manifest: Option<CasManifest>,
    pub created_at: i64,
}

fn state_from_row(r: &SqliteRow) -> Result<MessageState, sqlx::Error> {
    Ok(MessageState {
        event_id: parse_col("event_id", &r.try_get::<String, _>("event_id")?)?,
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        commit: r.try_get("commit_sha")?,
        manifest: manifest(r)?,
        created_at: r.try_get("created_at")?,
    })
}

/// The first time a message goes to an agent counts: a retry doesn't change it.
pub async fn remember(e: impl SqliteExecutor<'_>, s: &MessageState) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR IGNORE INTO message_states (event_id, block_id, project_id, branch, \
         commit_sha, manifest_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(s.event_id.to_string())
    .bind(s.block_id.to_string())
    .bind(s.project_id.to_string())
    .bind(&s.branch)
    .bind(&s.commit)
    .bind(s.manifest.as_ref().map(to_json).transpose()?)
    .bind(s.created_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn message(
    e: impl SqliteExecutor<'_>,
    event_id: SessionEventId,
) -> Result<Option<MessageState>, sqlx::Error> {
    sqlx::query("SELECT * FROM message_states WHERE event_id = ?")
        .bind(event_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(state_from_row)
        .transpose()
}

/// Messages given to agents on `branch` after `after`, oldest first.
pub async fn messages_since(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    after: i64,
) -> Result<Vec<MessageState>, sqlx::Error> {
    sqlx::query(
        "SELECT * FROM message_states WHERE project_id = ? AND branch = ? AND created_at > ? \
         ORDER BY created_at",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .bind(after)
    .fetch_all(e)
    .await?
    .iter()
    .map(state_from_row)
    .collect()
}

pub async fn forget_messages_before(
    e: impl SqliteExecutor<'_>,
    before: i64,
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM message_states WHERE created_at < ?")
            .bind(before)
            .execute(e)
            .await?
            .rows_affected(),
    )
}
