//! `archived_branches` (0038): branches the user put away. Not deleted (see `deleted.rs`).

use sqlx::{Row, SqliteExecutor};
use std::collections::HashMap;
use turnout_protocol::ids::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archived {
    pub archived_at: i64,
    /// Where the branch was; another tip means that work came since.
    pub tip: Option<String>,
}

pub async fn set(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
    tip: Option<&str>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO archived_branches (project_id, branch, archived_at, tip) \
         VALUES (?, ?, ?, ?)",
    )
    .bind(p.to_string())
    .bind(branch)
    .bind(now)
    .bind(tip)
    .execute(e)
    .await?;
    Ok(())
}

/// `true` if it was archived.
pub async fn clear(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM archived_branches WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<Option<Archived>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM archived_branches WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?;
    row.map(|r| {
        Ok(Archived {
            archived_at: r.try_get("archived_at")?,
            tip: r.try_get("tip")?,
        })
    })
    .transpose()
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
) -> Result<HashMap<String, Archived>, sqlx::Error> {
    sqlx::query("SELECT * FROM archived_branches WHERE project_id = ?")
        .bind(p.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| {
            Ok((
                r.try_get("branch")?,
                Archived {
                    archived_at: r.try_get("archived_at")?,
                    tip: r.try_get("tip")?,
                },
            ))
        })
        .collect()
}
