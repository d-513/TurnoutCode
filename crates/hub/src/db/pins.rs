//! `pins`: messages the user wants kept in view, also by agents that only get a transcript.

use super::parse_col;
use sqlx::SqliteExecutor;
use turnout_protocol::ids::{BlockId, SessionEventId};

/// In the order of the conversation (`model::in_order`).
pub async fn list(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Vec<SessionEventId>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT event_id FROM pins p JOIN session_events e ON e.id = p.event_id \
         LEFT JOIN session_events t ON t.id = e.turn \
         WHERE p.block_id = ? ORDER BY COALESCE(t.seq, 0), e.seq",
    )
    .bind(block.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|s| parse_col("event_id", s))
    .collect()
}

/// `false`: nothing to do.
pub async fn set(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    event: SessionEventId,
    on: bool,
) -> Result<bool, sqlx::Error> {
    let q = match on {
        true => "INSERT INTO pins (event_id, block_id) VALUES (?, ?) ON CONFLICT DO NOTHING",
        false => "DELETE FROM pins WHERE event_id = ? AND block_id = ?",
    };
    let done = sqlx::query(q)
        .bind(event.to_string())
        .bind(block.to_string())
        .execute(e)
        .await?;
    Ok(done.rows_affected() > 0)
}
