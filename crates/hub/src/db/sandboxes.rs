//! `sandbox_backends`: Incus and Proxmox servers the Hub drives (`crate::sandboxes`).

use super::{json_col, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::sandboxes::{BackendRoute, SandboxBackendKind};

#[derive(Clone, Debug, PartialEq)]
pub struct BackendRow {
    pub id: String,
    pub name: String,
    pub kind: SandboxBackendKind,
    pub route: BackendRoute,
    pub settings: serde_json::Value,
    pub secret_names: Vec<String>,
    pub sealed_secrets: Option<Vec<u8>>,
    pub created_at: i64,
}

const COLS: &str =
    "id, name, kind, route_json, settings_json, secret_names, sealed_secrets, created_at";

fn from_row(r: &SqliteRow) -> Result<BackendRow, sqlx::Error> {
    Ok(BackendRow {
        id: r.try_get("id")?,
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

pub async fn get(e: impl SqliteExecutor<'_>, id: &str) -> Result<Option<BackendRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM sandbox_backends WHERE id = ?"))
        .bind(id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

/// Insert or overwrite.
pub async fn upsert(e: impl SqliteExecutor<'_>, b: &BackendRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sandbox_backends (id, name, kind, route_json, settings_json, secret_names, \
         sealed_secrets, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, \
         route_json = excluded.route_json, settings_json = excluded.settings_json, \
         secret_names = excluded.secret_names, sealed_secrets = excluded.sealed_secrets",
    )
    .bind(&b.id)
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
