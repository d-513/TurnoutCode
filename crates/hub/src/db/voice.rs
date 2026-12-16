//! `voice_settings`: the one cloud transcription provider (see `crate::voice`).

use sqlx::SqliteExecutor;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct VoiceRow {
    pub provider: String,
    pub model: String,
    pub language: Option<String>,
    pub sealed_key: Option<Vec<u8>>,
}

pub async fn get(e: impl SqliteExecutor<'_>) -> Result<Option<VoiceRow>, sqlx::Error> {
    sqlx::query_as("SELECT provider, model, language, sealed_key FROM voice_settings WHERE id = 1")
        .fetch_optional(e)
        .await
}

pub async fn set(e: impl SqliteExecutor<'_>, row: &VoiceRow, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO voice_settings (id, provider, model, language, sealed_key, updated_at) \
         VALUES (1, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET provider = excluded.provider, model = excluded.model, \
         language = excluded.language, sealed_key = excluded.sealed_key, updated_at = excluded.updated_at",
    )
    .bind(&row.provider)
    .bind(&row.model)
    .bind(&row.language)
    .bind(&row.sealed_key)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn clear(e: impl SqliteExecutor<'_>) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM voice_settings").execute(e).await?;
    Ok(())
}
