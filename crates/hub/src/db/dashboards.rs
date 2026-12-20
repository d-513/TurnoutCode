//! `dashboard_state`, `dashboard_chats` (0045): what the user decided about each dashboard, and the
//! chats dashboards started.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    dashboards::DashboardMode,
    ids::{BlockId, ProjectId},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub name: String,
    /// What the user chose, if they did.
    pub mode: Option<DashboardMode>,
    /// What it was chosen for (`Found::mode_seen`).
    pub mode_hash: Option<String>,
    pub tell: bool,
    /// The description, prompt and branches it was chosen for.
    pub tell_hash: Option<String>,
    pub turns: i64,
    pub paused: bool,
    pub gone_at: Option<i64>,
}

fn from_row(r: &SqliteRow) -> Result<State, sqlx::Error> {
    let mode = r.try_get::<String, _>("mode")?.parse();
    let mode = mode.map_err(|e: String| sqlx::Error::Decode(e.into()))?;
    let mode_hash: Option<String> = r.try_get("mode_hash")?;
    Ok(State {
        name: r.try_get("name")?,
        // A row is also made for other things, with the column's default.
        mode: mode_hash.is_some().then_some(mode),
        mode_hash,
        tell: r.try_get("tell")?,
        tell_hash: r.try_get("tell_hash")?,
        turns: r.try_get("turns")?,
        paused: r.try_get("paused")?,
        gone_at: r.try_get("gone_at")?,
    })
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
) -> Result<Option<State>, sqlx::Error> {
    sqlx::query("SELECT * FROM dashboard_state WHERE project_id = ? AND name = ?")
        .bind(p.to_string())
        .bind(name)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn list(e: impl SqliteExecutor<'_>, p: ProjectId) -> Result<Vec<State>, sqlx::Error> {
    sqlx::query("SELECT * FROM dashboard_state WHERE project_id = ? ORDER BY name")
        .bind(p.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

/// The user chose a mode, for what hashes to `hash`.
pub async fn set_mode(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
    mode: DashboardMode,
    hash: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dashboard_state (project_id, name, mode, mode_hash) VALUES (?, ?, ?, ?) \
         ON CONFLICT (project_id, name) DO UPDATE SET mode = excluded.mode, \
         mode_hash = excluded.mode_hash",
    )
    .bind(p.to_string())
    .bind(name)
    .bind(mode.as_str())
    .bind(hash)
    .execute(e)
    .await?;
    Ok(())
}

/// The user turned telling chats on or off, for what hashes to `hash`.
pub async fn set_tell(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
    tell: bool,
    hash: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dashboard_state (project_id, name, tell, tell_hash) VALUES (?, ?, ?, ?) \
         ON CONFLICT (project_id, name) DO UPDATE SET tell = excluded.tell, \
         tell_hash = excluded.tell_hash",
    )
    .bind(p.to_string())
    .bind(name)
    .bind(tell)
    .bind(hash)
    .execute(e)
    .await?;
    Ok(())
}

/// The user said continue.
pub async fn resume(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE dashboard_state SET turns = 0, paused = 0 WHERE project_id = ? AND name = ?",
    )
    .bind(p.to_string())
    .bind(name)
    .execute(e)
    .await?;
    Ok(())
}

/// One more chat started or message sent; how many since the user said continue.
pub async fn add_turn(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO dashboard_state (project_id, name, turns) VALUES (?, ?, 1) \
         ON CONFLICT (project_id, name) DO UPDATE SET turns = turns + 1 RETURNING turns",
    )
    .bind(p.to_string())
    .bind(name)
    .fetch_one(e)
    .await
}

pub async fn set_paused(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
    paused: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE dashboard_state SET paused = ? WHERE project_id = ? AND name = ?")
        .bind(paused)
        .bind(p.to_string())
        .bind(name)
        .execute(e)
        .await?;
    Ok(())
}

/// When its folder vanished (`None`: it is there). Only for one that has a row.
pub async fn set_gone(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
    gone_at: Option<i64>,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "UPDATE dashboard_state SET gone_at = ? WHERE project_id = ? AND name = ? \
         AND gone_at IS NOT ?",
    )
    .bind(gone_at)
    .bind(p.to_string())
    .bind(name)
    .bind(gone_at)
    .execute(e)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn delete(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM dashboard_state WHERE project_id = ? AND name = ?")
        .bind(p.to_string())
        .bind(name)
        .execute(e)
        .await?;
    Ok(())
}

/// Dashboards whose folder has been gone since before `cutoff`.
pub async fn gone_before(
    e: impl SqliteExecutor<'_>,
    cutoff: i64,
) -> Result<Vec<(ProjectId, String)>, sqlx::Error> {
    sqlx::query("SELECT project_id, name FROM dashboard_state WHERE gone_at < ?")
        .bind(cutoff)
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| {
            Ok((
                parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
                r.try_get("name")?,
            ))
        })
        .collect()
}

// ---- chats a dashboard started ----------------------------------------------------------------

pub async fn add_chat(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    p: ProjectId,
    name: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dashboard_chats (block_id, project_id, name, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(block.to_string())
    .bind(p.to_string())
    .bind(name)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

/// The dashboard that started `block`, if one did.
pub async fn started_by(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Option<(ProjectId, String)>, sqlx::Error> {
    let r = sqlx::query("SELECT project_id, name FROM dashboard_chats WHERE block_id = ?")
        .bind(block.to_string())
        .fetch_optional(e)
        .await?;
    r.map(|r| {
        Ok((
            parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
            r.try_get("name")?,
        ))
    })
    .transpose()
}

/// Chats the dashboard started that are still at work or waiting to.
pub async fn running_chats(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM dashboard_chats d JOIN blocks b ON b.id = d.block_id \
         WHERE d.project_id = ? AND d.name = ? \
         AND b.status IN ('planned', 'blocked', 'queued_for_lease', 'running')",
    )
    .bind(p.to_string())
    .bind(name)
    .fetch_one(e)
    .await
}

/// Whether the chat was started by this very dashboard.
pub async fn started_here(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    p: ProjectId,
    name: &str,
) -> Result<bool, sqlx::Error> {
    Ok(started_by(e, block)
        .await?
        .is_some_and(|(pp, n)| pp == p && n == name))
}

/// Its folder vanished (the first time only counts: 30 days later its data goes).
pub async fn mark_gone(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    name: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dashboard_state (project_id, name, gone_at) VALUES (?, ?, ?) \
         ON CONFLICT (project_id, name) DO UPDATE SET gone_at = coalesce(gone_at, excluded.gone_at)",
    )
    .bind(p.to_string())
    .bind(name)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}
