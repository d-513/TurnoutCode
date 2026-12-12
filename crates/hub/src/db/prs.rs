//! `github_prs` + `github_sync_state` (written by W3's GitHub sync, read by the API).

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{ids::ProjectId, model::GithubPr};

const COLS: &str =
    "project_id, pr_number, branch, title, state, ci_status, unresolved_cnt, updated_at";

fn from_row(r: &SqliteRow) -> Result<GithubPr, sqlx::Error> {
    Ok(GithubPr {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        pr_number: r.try_get("pr_number")?,
        branch: r.try_get("branch")?,
        title: r.try_get("title")?,
        state: parse_col("state", &r.try_get::<String, _>("state")?)?,
        ci_status: parse_opt("ci_status", r.try_get("ci_status")?)?,
        unresolved_cnt: r.try_get("unresolved_cnt")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn upsert(e: impl SqliteExecutor<'_>, pr: &GithubPr) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO github_prs ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project_id, pr_number) DO UPDATE SET branch = excluded.branch, \
         title = excluded.title, state = excluded.state, ci_status = excluded.ci_status, \
         unresolved_cnt = excluded.unresolved_cnt, updated_at = excluded.updated_at"
    ))
    .bind(pr.project_id.to_string())
    .bind(pr.pr_number)
    .bind(&pr.branch)
    .bind(&pr.title)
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
) -> Result<Vec<GithubPr>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM github_prs WHERE project_id = ? ORDER BY pr_number DESC"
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
    pr_number: i64,
) -> Result<Option<GithubPr>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM github_prs WHERE project_id = ? AND pr_number = ?"
    ))
    .bind(project_id.to_string())
    .bind(pr_number)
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
) -> Result<Option<GithubPr>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM github_prs WHERE project_id = ? AND branch = ? \
         ORDER BY state IN ('open', 'draft') DESC, updated_at DESC, pr_number DESC LIMIT 1"
    ))
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncState {
    pub pulls_etag: Option<String>,
    pub last_polled_at: i64,
    pub last_fetch_at: i64,
}

pub async fn get_sync_state(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Option<SyncState>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT pulls_etag, last_polled_at, last_fetch_at FROM github_sync_state WHERE project_id = ?",
    )
    .bind(project_id.to_string())
    .fetch_optional(e)
    .await?;
    row.map(|r| {
        Ok(SyncState {
            pulls_etag: r.try_get("pulls_etag")?,
            last_polled_at: r.try_get("last_polled_at")?,
            last_fetch_at: r.try_get("last_fetch_at")?,
        })
    })
    .transpose()
}

pub async fn save_sync_state(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    s: &SyncState,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO github_sync_state (project_id, pulls_etag, last_polled_at, last_fetch_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT(project_id) DO UPDATE SET pulls_etag = excluded.pulls_etag, \
         last_polled_at = excluded.last_polled_at, last_fetch_at = excluded.last_fetch_at",
    )
    .bind(project_id.to_string())
    .bind(&s.pulls_etag)
    .bind(s.last_polled_at)
    .bind(s.last_fetch_at)
    .execute(e)
    .await?;
    Ok(())
}
