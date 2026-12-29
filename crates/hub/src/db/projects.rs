//! `projects` table (scoped per user via `owner_user_id`).

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{ProjectId, UserId},
    model::Project,
};

const COLS: &str = "id, name, bare_repo_path, origin_url, default_branch, default_use_browser, default_desktop_mode, created_at";

/// `forge` is left to `crate::forge::annotate`: it depends on the configured Git hosts.
fn from_row(r: &SqliteRow) -> Result<Project, sqlx::Error> {
    let origin_url: Option<String> = r.try_get("origin_url")?;
    Ok(Project {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        name: r.try_get("name")?,
        bare_repo_path: r.try_get("bare_repo_path")?,
        forge: None,
        repo: origin_url
            .as_deref()
            .and_then(crate::forge::origin::repo_path),
        origin_url,
        default_branch: r.try_get("default_branch")?,
        default_use_browser: r.try_get("default_use_browser")?,
        default_desktop_mode: parse_col(
            "default_desktop_mode",
            &r.try_get::<String, _>("default_desktop_mode")?,
        )?,
        created_at: r.try_get("created_at")?,
    })
}

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    p: &Project,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO projects (id, owner_user_id, name, bare_repo_path, origin_url, \
         default_branch, default_use_browser, default_desktop_mode, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(p.id.to_string())
    .bind(owner.to_string())
    .bind(&p.name)
    .bind(&p.bare_repo_path)
    .bind(&p.origin_url)
    .bind(&p.default_branch)
    .bind(p.default_use_browser)
    .bind(p.default_desktop_mode.as_str())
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

pub async fn get_owned(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
    owner: UserId,
) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM projects WHERE id = ? AND owner_user_id = ?"
    ))
    .bind(id.to_string())
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn is_owned(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
    owner: UserId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id = ? AND owner_user_id = ?)")
        .bind(id.to_string())
        .bind(owner.to_string())
        .fetch_one(e)
        .await
}

pub async fn owner_of(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
) -> Result<Option<UserId>, sqlx::Error> {
    let raw: Option<Option<String>> =
        sqlx::query_scalar("SELECT owner_user_id FROM projects WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(e)
            .await?;
    parse_opt("owner_user_id", raw.flatten())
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

pub async fn list_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<Project>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM projects WHERE owner_user_id = ? ORDER BY created_at, id"
    ))
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_with_owner(
    e: impl SqliteExecutor<'_>,
) -> Result<Vec<(Project, Option<UserId>)>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, owner_user_id FROM projects ORDER BY created_at, id"
    ))
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        let p = from_row(r)?;
        let owner = parse_opt("owner_user_id", r.try_get("owner_user_id")?)?;
        Ok((p, owner))
    })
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

/// A new origin (or none). Pull requests and the forge poll's memory were the old one's.
pub async fn set_origin(
    db: &sqlx::SqlitePool,
    id: ProjectId,
    origin_url: Option<&str>,
) -> Result<(), sqlx::Error> {
    let id = id.to_string();
    let mut tx = db.begin().await?;
    sqlx::query("UPDATE projects SET origin_url = ? WHERE id = ?")
        .bind(origin_url)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM pull_requests WHERE project_id = ?")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM origin_sync_state WHERE project_id = ?")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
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

pub async fn set_capabilities(
    e: impl SqliteExecutor<'_>,
    id: ProjectId,
    default_use_browser: bool,
    default_desktop_mode: turnout_protocol::desktop::DesktopMode,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE projects SET default_use_browser = ?, default_desktop_mode = ? WHERE id = ?",
    )
    .bind(default_use_browser)
    .bind(default_desktop_mode.as_str())
    .bind(id.to_string())
    .execute(e)
    .await?;
    Ok(())
}
