//! `voice_settings`: per-user cloud transcription provider (see `crate::voice`).

use sqlx::SqliteExecutor;
use turnout_protocol::ids::UserId;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct VoiceRow {
    pub provider: String,
    pub model: String,
    pub language: Option<String>,
    pub sealed_key: Option<Vec<u8>>,
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
) -> Result<Option<VoiceRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT provider, model, language, sealed_key FROM voice_settings WHERE user_id = ?",
    )
    .bind(user_id.to_string())
    .fetch_optional(e)
    .await
}

pub async fn set(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
    row: &VoiceRow,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO voice_settings (user_id, provider, model, language, sealed_key, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(user_id) DO UPDATE SET provider = excluded.provider, model = excluded.model, \
         language = excluded.language, sealed_key = excluded.sealed_key, updated_at = excluded.updated_at",
    )
    .bind(user_id.to_string())
    .bind(&row.provider)
    .bind(&row.model)
    .bind(&row.language)
    .bind(&row.sealed_key)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn clear(e: impl SqliteExecutor<'_>, user_id: UserId) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM voice_settings WHERE user_id = ?")
        .bind(user_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}
