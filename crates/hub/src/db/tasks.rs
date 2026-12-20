//! `tasks`, `reviews` (0024, 0044): tasks round by round, and the chats Turnout starts to review them.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::{ids::BlockId, tasks::Task};

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    t: &Task,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO tasks (block_id, json) VALUES (?, ?)")
        .bind(block.to_string())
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

pub async fn insert_review(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    task: BlockId,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO reviews (block_id, task_block) VALUES (?, ?)")
        .bind(block.to_string())
        .bind(task.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// The task a reviewer chat reviews.
pub async fn review_of(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Option<BlockId>, sqlx::Error> {
    sqlx::query("SELECT task_block FROM reviews WHERE block_id = ?")
        .bind(block.to_string())
        .fetch_optional(e)
        .await?
        .map(|r| parse_col("task_block", &r.try_get::<String, _>("task_block")?))
        .transpose()
}
