//! `harness_profiles` (encrypted blobs, see `crate::crypto`) + `harness_profile_bindings`,
//! scoped per user via `owner_user_id`.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{HarnessProfileId, UserId},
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
    owner: UserId,
    id: HarnessProfileId,
    name: &str,
    encrypted_blob: &[u8],
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO harness_profiles (id, owner_user_id, name, encrypted_blob, updated_at) \
         VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, encrypted_blob = excluded.encrypted_blob, \
         updated_at = excluded.updated_at",
    )
    .bind(id.to_string())
    .bind(owner.to_string())
    .bind(name)
    .bind(encrypted_blob)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_meta(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query(
        "SELECT id, name, updated_at FROM harness_profiles WHERE owner_user_id = ? ORDER BY name",
    )
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(meta_from_row)
    .collect()
}

/// All profiles across all users (startup migration helper `adopt_agent_logins`).
pub async fn list_all_with_owner(
    e: impl SqliteExecutor<'_>,
) -> Result<Vec<(UserId, HarnessProfileMeta)>, sqlx::Error> {
    sqlx::query("SELECT owner_user_id, id, name, updated_at FROM harness_profiles ORDER BY name")
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| {
            let owner = parse_col("owner_user_id", &r.try_get::<String, _>("owner_user_id")?)?;
            let meta = meta_from_row(r)?;
            Ok((owner, meta))
        })
        .collect()
}

pub async fn get_meta_by_name(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    name: &str,
) -> Result<Option<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query(
        "SELECT id, name, updated_at FROM harness_profiles WHERE owner_user_id = ? AND name = ?",
    )
    .bind(owner.to_string())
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

pub async fn delete(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    id: HarnessProfileId,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM harness_profiles WHERE id = ? AND owner_user_id = ?")
            .bind(id.to_string())
            .bind(owner.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}

pub async fn bind(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    harness: HarnessKind,
    profile_id: HarnessProfileId,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO harness_profile_bindings (owner_user_id, harness, profile_id) VALUES (?, ?, ?) \
         ON CONFLICT(owner_user_id, harness) DO UPDATE SET profile_id = excluded.profile_id",
    )
    .bind(owner.to_string())
    .bind(harness.as_str())
    .bind(profile_id.to_string())
    .execute(e)
    .await?;
    Ok(())
}

pub async fn unbind(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    harness: HarnessKind,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM harness_profile_bindings WHERE owner_user_id = ? AND harness = ?")
        .bind(owner.to_string())
        .bind(harness.as_str())
        .execute(e)
        .await?;
    Ok(())
}

/// The agents a profile is bound to.
pub async fn bound_to(
    e: impl SqliteExecutor<'_>,
    profile: HarnessProfileId,
) -> Result<Vec<HarnessKind>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT harness FROM harness_profile_bindings WHERE profile_id = ? ORDER BY harness",
    )
    .bind(profile.to_string())
    .fetch_all(e)
    .await?;
    names.iter().map(|s| parse_col("harness", s)).collect()
}

pub async fn binding_for(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    harness: HarnessKind,
) -> Result<Option<HarnessProfileId>, sqlx::Error> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT profile_id FROM harness_profile_bindings WHERE owner_user_id = ? AND harness = ?",
    )
    .bind(owner.to_string())
    .bind(harness.as_str())
    .fetch_optional(e)
    .await?;
    id.map(|s| parse_col("profile_id", &s)).transpose()
}

pub async fn get_meta(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    id: HarnessProfileId,
) -> Result<Option<HarnessProfileMeta>, sqlx::Error> {
    sqlx::query(
        "SELECT id, name, updated_at FROM harness_profiles WHERE id = ? AND owner_user_id = ?",
    )
    .bind(id.to_string())
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(meta_from_row)
    .transpose()
}
