//! `pull_requests`: written by the forge sync (`crate::forge`), read by the API.

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{ids::ProjectId, model::PullRequest};

const COLS: &str =
    "project_id, number, forge, branch, title, url, state, ci_status, unresolved_cnt, updated_at";

fn from_row(r: &SqliteRow) -> Result<PullRequest, sqlx::Error> {
    Ok(PullRequest {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        number: r.try_get("number")?,
        forge: parse_col("forge", &r.try_get::<String, _>("forge")?)?,
        branch: r.try_get("branch")?,
        title: r.try_get("title")?,
        url: r.try_get("url")?,
        state: parse_col("state", &r.try_get::<String, _>("state")?)?,
        ci_status: parse_opt("ci_status", r.try_get("ci_status")?)?,
        unresolved_cnt: r.try_get("unresolved_cnt")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn upsert(e: impl SqliteExecutor<'_>, pr: &PullRequest) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO pull_requests ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project_id, number) DO UPDATE SET forge = excluded.forge, \
         branch = excluded.branch, title = excluded.title, url = excluded.url, state = excluded.state, ci_status = excluded.ci_status, \
         unresolved_cnt = excluded.unresolved_cnt, updated_at = excluded.updated_at"
    ))
    .bind(pr.project_id.to_string())
    .bind(pr.number)
    .bind(pr.forge.as_str())
    .bind(&pr.branch)
    .bind(&pr.title)
    .bind(&pr.url)
    .bind(pr.state.as_str())
    .bind(pr.ci_status.map(|c| c.as_str()))
    .bind(pr.unresolved_cnt)
    .bind(pr.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<PullRequest>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM pull_requests WHERE project_id = ? ORDER BY number DESC"
    ))
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    number: i64,
) -> Result<Option<PullRequest>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM pull_requests WHERE project_id = ? AND number = ?"
    ))
    .bind(project_id.to_string())
    .bind(number)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// The PR for a branch: open/draft PRs win over closed/merged, then most recent.
pub async fn for_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<PullRequest>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM pull_requests WHERE project_id = ? AND branch = ? \
         ORDER BY state IN ('open', 'draft') DESC, updated_at DESC, number DESC LIMIT 1"
    ))
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}
