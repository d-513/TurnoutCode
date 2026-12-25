//! `sandbox_backends`: Incus and connected Docker/Podman servers the Hub drives
//! (`crate::sandboxes`), plus `built_in_backend_settings` overrides for built-in executors.
//! Scoped per user via `owner_user_id`.

use super::{json_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::UserId,
    sandboxes::{BackendRoute, SandboxBackendKind},
};

#[derive(Clone, Debug, PartialEq)]
pub struct BackendRow {
    pub id: String,
    pub owner_user_id: Option<UserId>,
    pub name: String,
    pub kind: SandboxBackendKind,
    pub route: BackendRoute,
    pub settings: serde_json::Value,
    pub secret_names: Vec<String>,
    pub sealed_secrets: Option<Vec<u8>>,
    pub created_at: i64,
}

const COLS: &str = "id, owner_user_id, name, kind, route_json, settings_json, secret_names, \
                    sealed_secrets, created_at";

fn from_row(r: &SqliteRow) -> Result<BackendRow, sqlx::Error> {
    Ok(BackendRow {
        id: r.try_get("id")?,
        owner_user_id: parse_opt("owner_user_id", r.try_get("owner_user_id")?)?,
        name: r.try_get("name")?,
        kind: r
            .try_get::<String, _>("kind")?
            .parse()
            .map_err(|e: String| sqlx::Error::Decode(e.into()))?,
        route: json_col("route_json", &r.try_get::<String, _>("route_json")?)?,
        settings: json_col("settings_json", &r.try_get::<String, _>("settings_json")?)?,
        secret_names: json_col("secret_names", &r.try_get::<String, _>("secret_names")?)?,
        sealed_secrets: r.try_get("sealed_secrets")?,
        created_at: r.try_get("created_at")?,
    })
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<BackendRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM sandbox_backends ORDER BY created_at, id"
    ))
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<BackendRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM sandbox_backends WHERE owner_user_id = ? ORDER BY created_at, id"
    ))
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn get(e: impl SqliteExecutor<'_>, id: &str) -> Result<Option<BackendRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM sandbox_backends WHERE id = ?"))
        .bind(id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn get_owned(
    e: impl SqliteExecutor<'_>,
    id: &str,
    owner: UserId,
) -> Result<Option<BackendRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM sandbox_backends WHERE id = ? AND owner_user_id = ?"
    ))
    .bind(id)
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// Insert or overwrite.
pub async fn upsert(e: impl SqliteExecutor<'_>, b: &BackendRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sandbox_backends (id, owner_user_id, name, kind, route_json, settings_json, \
         secret_names, sealed_secrets, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, \
         route_json = excluded.route_json, settings_json = excluded.settings_json, \
         secret_names = excluded.secret_names, sealed_secrets = excluded.sealed_secrets",
    )
    .bind(&b.id)
    .bind(b.owner_user_id.map(|u| u.to_string()))
    .bind(&b.name)
    .bind(b.kind.as_str())
    .bind(to_json(&b.route)?)
    .bind(to_json(&b.settings)?)
    .bind(to_json(&b.secret_names)?)
    .bind(&b.sealed_secrets)
    .bind(b.created_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM sandbox_backends WHERE id = ?")
        .bind(id)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

pub async fn get_built_in_settings(
    e: impl SqliteExecutor<'_>,
    backend_id: &str,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT settings_json FROM built_in_backend_settings WHERE backend_id = ?",
    )
    .bind(backend_id)
    .fetch_optional(e)
    .await?;
    raw.as_deref()
        .map(|s| json_col("settings_json", s))
        .transpose()
}

pub async fn list_built_in_settings(
    e: impl SqliteExecutor<'_>,
) -> Result<std::collections::HashMap<String, serde_json::Value>, sqlx::Error> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT backend_id, settings_json FROM built_in_backend_settings")
            .fetch_all(e)
            .await?;
    let mut out = std::collections::HashMap::with_capacity(rows.len());
    for (id, raw) in rows {
        out.insert(id, json_col("settings_json", &raw)?);
    }
    Ok(out)
}

pub async fn list_built_in_settings_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<std::collections::HashMap<String, serde_json::Value>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT backend_id, settings_json FROM built_in_backend_settings WHERE owner_user_id = ?",
    )
    .bind(owner.to_string())
    .fetch_all(e)
    .await?;
    let mut out = std::collections::HashMap::with_capacity(rows.len());
    for (id, raw) in rows {
        out.insert(id, json_col("settings_json", &raw)?);
    }
    Ok(out)
}

pub async fn upsert_built_in_settings(
    e: impl SqliteExecutor<'_>,
    owner: Option<UserId>,
    backend_id: &str,
    settings: &serde_json::Value,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO built_in_backend_settings (backend_id, owner_user_id, settings_json, updated_at) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(backend_id) DO UPDATE SET \
         owner_user_id = COALESCE(excluded.owner_user_id, built_in_backend_settings.owner_user_id), \
         settings_json = excluded.settings_json, updated_at = excluded.updated_at",
    )
    .bind(backend_id)
    .bind(owner.map(|u| u.to_string()))
    .bind(to_json(settings)?)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}
