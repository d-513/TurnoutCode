//! `harness_profiles` (encrypted blobs, see `crate::crypto`) + `harness_profile_bindings`.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{HarnessProfileId, NodeId},
    model::{HarnessKind, HarnessProfileMeta},
};

fn meta_from_row(r: &SqliteRow) -> Result<HarnessProfileMeta, sqlx::Error> {
    Ok(HarnessProfileMeta {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        name: r.try_get("name")?,
        updated_at: r.try_get("updated_at")?,
    })
}

/// Insert or replace by `id`.
pub async fn upsert(
    e: impl SqliteExecutor<'_>,
    id: HarnessProfileId,
    name: &str,
    encrypted_blob: &[u8],
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO harness_profiles (id, name, encrypted_blob, updated_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, encrypted_blob = excluded.encrypted_blob, \
         updated_at = excluded.updated_at",
    )
    .bind(id.to_string())
    .bind(name)
    .bind(encrypted_blob)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_meta(e: impl SqliteExecutor<'_>) -> Result<Vec<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query("SELECT id, name, updated_at FROM harness_profiles ORDER BY name")
        .fetch_all(e)
        .await?
        .iter()
        .map(meta_from_row)
        .collect()
}

pub async fn get_meta_by_name(
    e: impl SqliteExecutor<'_>,
    name: &str,
) -> Result<Option<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query("SELECT id, name, updated_at FROM harness_profiles WHERE name = ?")
        .bind(name)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(meta_from_row)
        .transpose()
}

pub async fn get_blob(
    e: impl SqliteExecutor<'_>,
    id: HarnessProfileId,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar("SELECT encrypted_blob FROM harness_profiles WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(e)
        .await
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: HarnessProfileId) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM harness_profiles WHERE id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

pub async fn bind(
    e: impl SqliteExecutor<'_>,
    harness: HarnessKind,
    profile_id: HarnessProfileId,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO harness_profile_bindings (harness, profile_id) VALUES (?, ?) \
         ON CONFLICT(harness) DO UPDATE SET profile_id = excluded.profile_id",
    )
    .bind(harness.as_str())
    .bind(profile_id.to_string())
    .execute(e)
    .await?;
    Ok(())
}

pub async fn unbind(e: impl SqliteExecutor<'_>, harness: HarnessKind) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM harness_profile_bindings WHERE harness = ?")
        .bind(harness.as_str())
        .execute(e)
        .await?;
    Ok(())
}

/// Whether a chat on `node` runs an agent the profile is bound to.
pub async fn used_on_node(
    e: impl SqliteExecutor<'_>,
    profile: HarnessProfileId,
    node: NodeId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM blocks b JOIN harness_profile_bindings h \
         ON h.harness = b.harness WHERE h.profile_id = ? AND b.target_node_id = ?)",
    )
    .bind(profile.to_string())
    .bind(node.to_string())
    .fetch_one(e)
    .await
}

pub async fn binding_for(
    e: impl SqliteExecutor<'_>,
    harness: HarnessKind,
) -> Result<Option<HarnessProfileId>, sqlx::Error> {
    let id: Option<String> =
        sqlx::query_scalar("SELECT profile_id FROM harness_profile_bindings WHERE harness = ?")
            .bind(harness.as_str())
            .fetch_optional(e)
            .await?;
    id.map(|s| parse_col("profile_id", &s)).transpose()
}

pub async fn get_meta(
    e: impl SqliteExecutor<'_>,
    id: HarnessProfileId,
) -> Result<Option<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query("SELECT id, name, updated_at FROM harness_profiles WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(meta_from_row)
        .transpose()
}
