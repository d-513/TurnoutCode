//! `session_events`: canonical per-block conversation log. The Hub is the `seq` authority:
//! appends assign `MAX(seq)+1` atomically and dedupe by event `id` (daemon retries).

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{BlockId, SessionEventId},
    model::{SessionEvent, SessionEventType, SessionPayload},
};

const COLS: &str = "id, block_id, seq, event_type, payload_json, created_at";

fn from_row(r: &SqliteRow) -> Result<SessionEvent, sqlx::Error> {
    Ok(SessionEvent {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        seq: r.try_get("seq")?,
        event_type: parse_col("event_type", &r.try_get::<String, _>("event_type")?)?,
        payload: json_col::<SessionPayload>(
            "payload_json",
            &r.try_get::<String, _>("payload_json")?,
        )?,
        created_at: r.try_get("created_at")?,
    })
}

/// Append with the next `seq`. Returns `None` if an event with `id` already exists.
pub async fn append(
    e: impl SqliteExecutor<'_>,
    id: SessionEventId,
    block_id: BlockId,
    payload: &SessionPayload,
    created_at: i64,
) -> Result<Option<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO session_events ({COLS}) \
         SELECT ?1, ?2, COALESCE(MAX(seq), 0) + 1, ?3, ?4, ?5 FROM session_events WHERE block_id = ?2 \
         ON CONFLICT(id) DO NOTHING RETURNING {COLS}"
    ))
    .bind(id.to_string())
    .bind(block_id.to_string())
    .bind(payload.event_type().as_str())
    .bind(to_json(payload)?)
    .bind(created_at)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn list(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? AND seq > ? ORDER BY seq LIMIT ?"
    ))
    .bind(block_id.to_string())
    .bind(after_seq)
    .bind(limit)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// The `n` most recent events (returned oldest first).
pub async fn recent(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    n: i64,
) -> Result<Vec<SessionEvent>, sqlx::Error> {
    let mut v: Vec<SessionEvent> = sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? ORDER BY seq DESC LIMIT ?"
    ))
    .bind(block_id.to_string())
    .bind(n)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect::<Result<_, _>>()?;
    v.reverse();
    Ok(v)
}

pub async fn latest_of_type(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    ty: SessionEventType,
) -> Result<Option<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? AND event_type = ? \
         ORDER BY seq DESC LIMIT 1"
    ))
    .bind(block_id.to_string())
    .bind(ty.as_str())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn list_of_type(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    ty: SessionEventType,
) -> Result<Vec<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? AND event_type = ? ORDER BY seq"
    ))
    .bind(block_id.to_string())
    .bind(ty.as_str())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}
