//! `join_tokens`: one-time node join secrets (only `blake3(token)` is stored).

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::ids::{NodeId, UserId};

#[derive(Clone, Debug, PartialEq)]
pub struct JoinTokenGrant {
    pub node_id: NodeId,
    pub parent_node_id: Option<NodeId>,
    pub owner_user_id: Option<UserId>,
    pub name: String,
}

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    node_id: NodeId,
    parent_node_id: Option<NodeId>,
    owner_user_id: Option<UserId>,
    name: &str,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO join_tokens (token_hash, node_id, parent_node_id, owner_user_id, name, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(token_hash)
    .bind(node_id.to_string())
    .bind(parent_node_id.map(|p| p.to_string()))
    .bind(owner_user_id.map(|u| u.to_string()))
    .bind(name)
    .bind(expires_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Atomically mark an unused, unexpired token as used and return what it grants.
pub async fn consume(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    now: i64,
) -> Result<Option<JoinTokenGrant>, sqlx::Error> {
    let row = sqlx::query(
        "UPDATE join_tokens SET used_at = ? \
         WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? \
         RETURNING node_id, parent_node_id, owner_user_id, name",
    )
    .bind(now)
    .bind(token_hash)
    .bind(now)
    .fetch_optional(e)
    .await?;
    row.map(|r| {
        Ok(JoinTokenGrant {
            node_id: parse_col("node_id", &r.try_get::<String, _>("node_id")?)?,
            parent_node_id: parse_opt("parent_node_id", r.try_get("parent_node_id")?)?,
            owner_user_id: parse_opt("owner_user_id", r.try_get("owner_user_id")?)?,
            name: r.try_get("name")?,
        })
    })
    .transpose()
}

pub async fn delete_for_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM join_tokens WHERE node_id = ?")
        .bind(node_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Drop expired tokens and used tokens older than `now`.
pub async fn delete_expired(e: impl SqliteExecutor<'_>, now: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM join_tokens WHERE expires_at <= ?")
        .bind(now)
        .execute(e)
        .await?
        .rows_affected())
}

/// Is this an unused, unexpired token? (A sandbox fetching `turnoutd` before it joins.)
pub async fn is_usable(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM join_tokens WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_one(e)
    .await?;
    Ok(n > 0)
}
