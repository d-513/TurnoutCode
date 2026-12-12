//! `api_sessions`: bearer session tokens from `POST /auth/login` (hash only).

use sqlx::SqliteExecutor;

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    created_at: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO api_sessions (token_hash, created_at, expires_at) VALUES (?, ?, ?)")
        .bind(token_hash)
        .bind(created_at)
        .bind(expires_at)
        .execute(e)
        .await?;
    Ok(())
}

/// `true` if the session exists and has not expired.
pub async fn is_valid(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("SELECT 1 FROM api_sessions WHERE token_hash = ? AND expires_at > ?")
            .bind(token_hash)
            .bind(now)
            .fetch_optional(e)
            .await?
            .is_some(),
    )
}

pub async fn delete(e: impl SqliteExecutor<'_>, token_hash: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM api_sessions WHERE token_hash = ?")
        .bind(token_hash)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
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
