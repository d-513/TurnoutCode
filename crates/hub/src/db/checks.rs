//! `branch_checks` (0017): how the repo's check went on each branch.

use super::parse_col;
use sqlx::{Row, SqliteExecutor};
use std::collections::HashMap;
use turnout_protocol::{
    api::{BranchCheck, CheckResult},
    ids::ProjectId,
};

pub async fn started(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch_checks (project_id, branch, running_since) VALUES (?, ?, ?) \
         ON CONFLICT (project_id, branch) DO UPDATE SET running_since = excluded.running_since",
    )
    .bind(p.to_string())
    .bind(branch)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

/// A run ended without a result: what was there before stays.
pub async fn stopped(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE branch_checks SET running_since = NULL WHERE project_id = ? AND branch = ?",
    )
    .bind(p.to_string())
    .bind(branch)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn finished(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
    r: &CheckResult,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO branch_checks (project_id, branch, running_since, state, command, \
         exit_code, duration_ms, commit_sha, dirty, block_id, finished_at) \
         VALUES (?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(p.to_string())
    .bind(branch)
    .bind(r.state.as_str())
    .bind(&r.command)
    .bind(r.exit_code)
    .bind(r.duration_ms)
    .bind(&r.commit)
    .bind(r.dirty)
    .bind(r.block_id.to_string())
    .bind(r.finished_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
) -> Result<HashMap<String, BranchCheck>, sqlx::Error> {
    let rows = sqlx::query("SELECT * FROM branch_checks WHERE project_id = ?")
        .bind(p.to_string())
        .fetch_all(e)
        .await?;
    let mut out = HashMap::new();
    for r in rows {
        let last = match r.try_get::<Option<String>, _>("state")? {
            Some(state) => Some(CheckResult {
                state: parse_col("state", &state)?,
                command: r
                    .try_get::<Option<String>, _>("command")?
                    .unwrap_or_default(),
                exit_code: r.try_get("exit_code")?,
                duration_ms: r.try_get::<Option<i64>, _>("duration_ms")?.unwrap_or(0),
                commit: r
                    .try_get::<Option<String>, _>("commit_sha")?
                    .unwrap_or_default(),
                dirty: r.try_get::<Option<bool>, _>("dirty")?.unwrap_or(false),
                block_id: parse_col(
                    "block_id",
                    &r.try_get::<Option<String>, _>("block_id")?
                        .unwrap_or_default(),
                )?,
                finished_at: r.try_get::<Option<i64>, _>("finished_at")?.unwrap_or(0),
            }),
            None => None,
        };
        let check = BranchCheck {
            last,
            running_since: r.try_get("running_since")?,
        };
        if check.last.is_some() || check.running_since.is_some() {
            out.insert(r.try_get("branch")?, check);
        }
    }
    Ok(out)
}
