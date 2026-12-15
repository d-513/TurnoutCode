//! `edit_sessions` (0011): branches the user is editing by hand.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::ids::ProjectId;

#[derive(Clone, Debug, PartialEq)]
pub struct EditRow {
    pub id: String,
    pub project_id: ProjectId,
    pub branch: String,
    pub opened_at: i64,
    pub seen_at: i64,
}

fn from_row(r: &SqliteRow) -> Result<EditRow, sqlx::Error> {
    Ok(EditRow {
        id: r.try_get("id")?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        opened_at: r.try_get("opened_at")?,
        seen_at: r.try_get("seen_at")?,
    })
}

/// Fails if the branch has one.
pub async fn insert(e: impl SqliteExecutor<'_>, s: &EditRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO edit_sessions (id, project_id, branch, opened_at, seen_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&s.id)
    .bind(s.project_id.to_string())
    .bind(&s.branch)
    .bind(s.opened_at)
    .bind(s.seen_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(e: impl SqliteExecutor<'_>, id: &str) -> Result<Option<EditRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM edit_sessions WHERE id = ?")
        .bind(id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn on(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<EditRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM edit_sessions WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn touch(e: impl SqliteExecutor<'_>, id: &str, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE edit_sessions SET seen_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn touch_all(e: impl SqliteExecutor<'_>, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE edit_sessions SET seen_at = ?")
        .bind(now)
        .execute(e)
        .await?;
    Ok(())
}

/// Not heard of since `before`.
pub async fn silent(e: impl SqliteExecutor<'_>, before: i64) -> Result<Vec<EditRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM edit_sessions WHERE seen_at < ?")
        .bind(before)
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn delete_on(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM edit_sessions WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(())
}
