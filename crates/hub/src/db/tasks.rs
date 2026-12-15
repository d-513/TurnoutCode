//! `tasks`, `trials`, `reviews` (0024): tasks round by round, Try N×, and the chats Turnout
//! starts to review them.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::{
    ids::{BlockId, TrialId},
    tasks::{Task, Trial},
};

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    t: &Task,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO tasks (block_id, trial_id, json) VALUES (?, ?, ?)")
        .bind(block.to_string())
        .bind(t.trial.as_ref().map(|p| p.id.to_string()))
        .bind(to_json(t)?)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn get(e: impl SqliteExecutor<'_>, block: BlockId) -> Result<Option<Task>, sqlx::Error> {
    sqlx::query("SELECT json FROM tasks WHERE block_id = ?")
        .bind(block.to_string())
        .fetch_optional(e)
        .await?
        .map(|r| json_col("json", &r.try_get::<String, _>("json")?))
        .transpose()
}

/// Write `t` if the task is still in the state and round of `was`: of two events that race, only
/// the first moves it on.
pub async fn update(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    was: &Task,
    t: &Task,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE tasks SET json = ? WHERE block_id = ? \
         AND json_extract(json, '$.state') = ? AND json_extract(json, '$.round') = ?",
    )
    .bind(to_json(t)?)
    .bind(block.to_string())
    .bind(was.state.as_str())
    .bind(was.round)
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn insert_trial(e: impl SqliteExecutor<'_>, t: &Trial) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO trials (id, project_id, json, created_at) VALUES (?, ?, ?, ?)")
        .bind(t.id.to_string())
        .bind(t.project_id.to_string())
        .bind(to_json(t)?)
        .bind(t.created_at)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn trial(e: impl SqliteExecutor<'_>, id: TrialId) -> Result<Option<Trial>, sqlx::Error> {
    sqlx::query("SELECT json FROM trials WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .map(|r| json_col("json", &r.try_get::<String, _>("json")?))
        .transpose()
}

/// Like [`update`]: only from the state `was` is in.
pub async fn update_trial(
    e: impl SqliteExecutor<'_>,
    was: &Trial,
    t: &Trial,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query(
            "UPDATE trials SET json = ? WHERE id = ? AND json_extract(json, '$.state') = ?",
        )
        .bind(to_json(t)?)
        .bind(t.id.to_string())
        .bind(was.state.as_str())
        .execute(e)
        .await?
        .rows_affected()
            > 0,
    )
}

/// What a reviewer chat reviews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reviews {
    Task(BlockId),
    Trial(TrialId),
}

pub async fn insert_review(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    of: Reviews,
) -> Result<(), sqlx::Error> {
    let (task, trial) = match of {
        Reviews::Task(b) => (Some(b.to_string()), None),
        Reviews::Trial(t) => (None, Some(t.to_string())),
    };
    sqlx::query("INSERT INTO reviews (block_id, task_block, trial_id) VALUES (?, ?, ?)")
        .bind(block.to_string())
        .bind(task)
        .bind(trial)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn review_of(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Option<Reviews>, sqlx::Error> {
    let Some(r) = sqlx::query("SELECT task_block, trial_id FROM reviews WHERE block_id = ?")
        .bind(block.to_string())
        .fetch_optional(e)
        .await?
    else {
        return Ok(None);
    };
    if let Some(t) = r.try_get::<Option<String>, _>("task_block")? {
        return Ok(Some(Reviews::Task(parse_col("task_block", &t)?)));
    }
    match r.try_get::<Option<String>, _>("trial_id")? {
        Some(t) => Ok(Some(Reviews::Trial(parse_col("trial_id", &t)?))),
        None => Ok(None),
    }
}
