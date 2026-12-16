//! `session_events`: canonical per-block conversation log. The Hub is the `seq` authority:
//! appends assign the next one atomically and dedupe by event `id` (daemon retries).

use super::{json_col, parse_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{BlockId, SessionEventId},
    model::{SessionEvent, SessionEventType, SessionPayload, in_order},
};

const COLS: &str = "id, block_id, seq, event_type, payload_json, created_at, turn";
/// What an agent is given as a message: the user's, and what other chats wrote to it. (What it
/// wrote itself, in the same payload, is only a record.)
const MESSAGE: &str = "(event_type = 'user_prompt' OR (event_type = 'agent_message' AND \
                       json_extract(payload_json, '$.to') = block_id))";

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
        turn: parse_opt("turn", r.try_get("turn")?)?,
    })
}

/// Append with the next `seq`. Returns `None` if an event with `id` already exists, or if the
/// message of the user it belongs to (`turn`) doesn't any more.
pub async fn append(
    e: impl SqliteExecutor<'_>,
    id: SessionEventId,
    block_id: BlockId,
    payload: &SessionPayload,
    created_at: i64,
    turn: Option<SessionEventId>,
) -> Result<Option<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO session_events ({COLS}) \
         SELECT ?1, ?2, 1 + MAX( \
             COALESCE((SELECT MAX(seq) FROM session_events WHERE block_id = ?2), 0), \
             COALESCE((SELECT seq_floor FROM blocks WHERE id = ?2), 0)), ?3, ?4, ?5, ?6 \
         WHERE ?6 IS NULL OR ?6 = ?1 \
            OR EXISTS(SELECT 1 FROM session_events WHERE id = ?6 AND block_id = ?2) \
         ON CONFLICT(id) DO NOTHING RETURNING {COLS}"
    ))
    .bind(id.to_string())
    .bind(block_id.to_string())
    .bind(payload.event_type().as_str())
    .bind(to_json(payload)?)
    .bind(created_at)
    .bind(turn.map(|t| t.to_string()))
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    id: SessionEventId,
) -> Result<Option<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? AND id = ?"
    ))
    .bind(block_id.to_string())
    .bind(id.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// Their seqs are not used again.
pub async fn remove(
    tx: &mut sqlx::SqliteConnection,
    block_id: BlockId,
    events: &[SessionEventId],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE blocks SET seq_floor = MAX(seq_floor, \
         COALESCE((SELECT MAX(seq) FROM session_events WHERE block_id = ?1), 0)) WHERE id = ?1",
    )
    .bind(block_id.to_string())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM session_events WHERE block_id = ? AND id IN (SELECT value FROM json_each(?))",
    )
    .bind(block_id.to_string())
    .bind(to_json(&events)?)
    .execute(tx)
    .await?;
    Ok(())
}

/// All of it, in the order of the conversation.
pub async fn conversation(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Vec<SessionEvent>, sqlx::Error> {
    Ok(in_order(list(e, block_id, 0, i64::MAX).await?))
}

/// By `seq`.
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

/// The newest message the agent is given: see [`MESSAGE`].
pub async fn latest_message(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events WHERE block_id = ? AND {MESSAGE} \
         ORDER BY seq DESC LIMIT 1"
    ))
    .bind(block_id.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// Rewrites what an event says (not what kind it is).
pub async fn set_payload(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    id: SessionEventId,
    payload: &SessionPayload,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE session_events SET payload_json = ? WHERE id = ? AND block_id = ?")
        .bind(to_json(payload)?)
        .bind(id.to_string())
        .bind(block_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// The messages to the agent after `seq`, oldest first: see [`MESSAGE`].
pub async fn prompts_after(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    seq: i64,
) -> Result<Vec<SessionEvent>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM session_events \
         WHERE block_id = ? AND {MESSAGE} AND seq > ? ORDER BY seq"
    ))
    .bind(block_id.to_string())
    .bind(seq)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// The last message that was given to an agent: what happens now belongs to it.
pub async fn given(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<SessionEventId>, sqlx::Error> {
    let id = sqlx::query_scalar(
        "SELECT e.id FROM session_events e JOIN blocks b ON b.id = e.block_id \
         WHERE b.id = ? AND (e.event_type = 'user_prompt' OR (e.event_type = 'agent_message' \
               AND json_extract(e.payload_json, '$.to') = e.block_id)) \
           AND e.seq <= b.delivered_seq \
         ORDER BY e.seq DESC LIMIT 1",
    )
    .bind(block_id.to_string())
    .fetch_optional(e)
    .await?;
    parse_opt("id", id)
}

/// `seq` of the last message that an agent has said anything about (0: none).
pub async fn answered(e: impl SqliteExecutor<'_>, block_id: BlockId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(MAX(p.seq), 0) FROM session_events a JOIN session_events p ON p.id = a.turn \
         WHERE a.block_id = ? AND a.event_type = 'agent_msg'",
    )
    .bind(block_id.to_string())
    .fetch_one(e)
    .await
}

/// The type of a file that the chat showed ([`SessionPayload::Media`]); `None`: it showed no
/// such file, so it isn't served for it.
pub async fn media_mime(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    hash: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT json_extract(payload_json, '$.mime') FROM session_events \
         WHERE block_id = ? AND event_type = 'media' AND json_extract(payload_json, '$.hash') = ? \
         LIMIT 1",
    )
    .bind(block_id.to_string())
    .bind(hash)
    .fetch_optional(e)
    .await
}

/// Every blob that a chat showed: the vault keeps them.
pub async fn media_hashes(e: impl SqliteExecutor<'_>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT json_extract(payload_json, '$.hash') FROM session_events \
         WHERE event_type = 'media' AND json_extract(payload_json, '$.hash') IS NOT NULL",
    )
    .fetch_all(e)
    .await
}
