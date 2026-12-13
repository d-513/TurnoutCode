//! `projects` table.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{ids::ProjectId, model::Project};

const COLS: &str =
    "id, name, bare_repo_path, origin_url, github_owner, github_repo, default_branch, created_at";

fn from_row(r: &SqliteRow) -> Result<Project, sqlx::Error> {
    Ok(Project {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        name: r.try_get("name")?,
        bare_repo_path: r.try_get("bare_repo_path")?,
        origin_url: r.try_get("origin_url")?,
        github_owner: r.try_get("github_owner")?,
        github_repo: r.try_get("github_repo")?,
        default_branch: r.try_get("default_branch")?,
        created_at: r.try_get("created_at")?,
    })
}

pub async fn insert(e: impl SqliteExecutor<'_>, p: &Project) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO projects (id, name, bare_repo_path, origin_url, github_owner, github_repo, \
         default_branch, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(p.id.to_string())
    .bind(&p.name)
    .bind(&p.bare_repo_path)
    .bind(&p.origin_url)
    .bind(&p.github_owner)
    .bind(&p.github_repo)
    .bind(&p.default_branch)
    .bind(p.created_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM projects WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<Project>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM projects ORDER BY created_at, id"
    ))
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: ProjectId) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM projects WHERE id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

pub async fn set_name(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE projects SET name = ? WHERE id = ?")
        .bind(name)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn set_default_branch(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
    branch: &str,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("UPDATE projects SET default_branch = ? WHERE id = ?")
            .bind(branch)
            .bind(id.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}
