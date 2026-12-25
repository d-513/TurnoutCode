//! `hub_settings`: key/value overrides of global Hub config (see `crate::settings`).

use sqlx::SqliteExecutor;
use std::collections::BTreeMap;

pub async fn all(e: impl SqliteExecutor<'_>) -> Result<BTreeMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM hub_settings")
        .fetch_all(e)
        .await?;
    Ok(rows.into_iter().collect())
}

pub async fn get(e: impl SqliteExecutor<'_>, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT value FROM hub_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(e)
        .await
}

pub async fn set(
    e: impl SqliteExecutor<'_>,
    key: &str,
    value: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO hub_settings (key, value, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl SqliteExecutor<'_>, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM hub_settings WHERE key = ?")
        .bind(key)
        .execute(e)
        .await?;
    Ok(())
}
