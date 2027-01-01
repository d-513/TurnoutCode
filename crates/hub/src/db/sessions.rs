//! `api_sessions`: bearer session tokens from `POST /auth/login` or OIDC callback (hash only).

use super::parse_col;
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::ids::UserId;

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    user_id: UserId,
    created_at: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO api_sessions (token_hash, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
    )
    .bind(token_hash)
    .bind(user_id.to_string())
    .bind(created_at)
    .bind(expires_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Resolve a live session hash to its owning `UserId`.
pub async fn resolve_user(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    now: i64,
) -> Result<Option<UserId>, sqlx::Error> {
    let row =
        sqlx::query("SELECT user_id FROM api_sessions WHERE token_hash = ? AND expires_at > ?")
            .bind(token_hash)
            .bind(now)
            .fetch_optional(e)
            .await?;
    row.map(|r| parse_col("user_id", &r.try_get::<String, _>("user_id")?))
        .transpose()
}

pub async fn delete(e: impl SqliteExecutor<'_>, token_hash: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM api_sessions WHERE token_hash = ?")
        .bind(token_hash)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

pub async fn delete_for_user(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM api_sessions WHERE user_id = ?")
        .bind(user_id.to_string())
        .execute(e)
        .await?
        .rows_affected())
}

pub async fn delete_for_user_except(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
    keep_token_hash: &str,
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM api_sessions WHERE user_id = ? AND token_hash != ?")
            .bind(user_id.to_string())
            .bind(keep_token_hash)
            .execute(e)
            .await?
            .rows_affected(),
    )
}

pub async fn delete_expired(e: impl SqliteExecutor<'_>, now: i64) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM api_sessions WHERE expires_at <= ?")
            .bind(now)
            .execute(e)
            .await?
            .rows_affected(),
    )
}
