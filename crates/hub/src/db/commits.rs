//! `pending_commits` (0018): commits that wait for the end of an agent's turn.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{api::PendingCommit, ids::ProjectId};

#[derive(Clone, Debug, PartialEq)]
pub struct PendingRow {
    pub project_id: ProjectId,
    pub branch: String,
    pub commit: PendingCommit,
}

fn from_row(r: &SqliteRow) -> Result<PendingRow, sqlx::Error> {
    Ok(PendingRow {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        commit: PendingCommit {
            message: r.try_get("message")?,
            push: r.try_get("push")?,
            queued_at: r.try_get("queued_at")?,
        },
    })
}

/// Replaces the branch's one, if it has one.
pub async fn put(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    c: &PendingCommit,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO pending_commits (project_id, branch, message, push, queued_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .bind(&c.message)
    .bind(c.push)
    .bind(c.queued_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<PendingCommit>, sqlx::Error> {
    sqlx::query("SELECT * FROM pending_commits WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(|r| from_row(r).map(|p| p.commit))
        .transpose()
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<PendingRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM pending_commits ORDER BY queued_at")
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<PendingRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM pending_commits WHERE project_id = ?")
        .bind(project_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

/// Whether there was one.
pub async fn delete(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM pending_commits WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(r.rows_affected() > 0)
}
