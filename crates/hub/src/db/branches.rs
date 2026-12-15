//! `project_branches`: branches created in Turnout, with their parent.

use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::ids::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRow {
    pub branch: String,
    pub parent_branch: Option<String>,
    pub created_at: i64,
}

fn from_row(r: &SqliteRow) -> Result<BranchRow, sqlx::Error> {
    Ok(BranchRow {
        branch: r.try_get("branch")?,
        parent_branch: r.try_get("parent_branch")?,
        created_at: r.try_get("created_at")?,
    })
}

/// Remember a new branch. One that is already known stays as it is.
pub async fn insert(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    b: &BranchRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO project_branches (project_id, branch, parent_branch, created_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(project_id.to_string())
    .bind(&b.branch)
    .bind(&b.parent_branch)
    .bind(b.created_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Remember where a branch now starts from.
pub async fn set_parent(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    b: &BranchRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO project_branches (project_id, branch, parent_branch, created_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET parent_branch = excluded.parent_branch",
    )
    .bind(project_id.to_string())
    .bind(&b.branch)
    .bind(&b.parent_branch)
    .bind(b.created_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<BranchRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM project_branches WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<BranchRow>, sqlx::Error> {
    sqlx::query("SELECT * FROM project_branches WHERE project_id = ?")
        .bind(project_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn delete(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM project_branches WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(())
}
