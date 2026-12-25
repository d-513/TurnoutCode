//! `git_hosts`: per-user accounts on Git hosts (see `crate::forge::hosts`). The token stays sealed here.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::ids::UserId;

#[derive(Clone)]
pub struct GitHostRow {
    pub id: String,
    pub owner_user_id: UserId,
    pub kind: String,
    pub base_url: String,
    pub host: String,
    pub encrypted_token: Option<Vec<u8>>,
    pub updated_at: i64,
}

const COLS: &str = "id, owner_user_id, kind, base_url, host, encrypted_token, updated_at";

fn from_row(r: &SqliteRow) -> Result<GitHostRow, sqlx::Error> {
    Ok(GitHostRow {
        id: r.try_get("id")?,
        owner_user_id: parse_col("owner_user_id", &r.try_get::<String, _>("owner_user_id")?)?,
        kind: r.try_get("kind")?,
        base_url: r.try_get("base_url")?,
        host: r.try_get("host")?,
        encrypted_token: r.try_get("encrypted_token")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn list_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<GitHostRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM git_hosts WHERE owner_user_id = ? ORDER BY host"
    ))
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn by_host(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    host: &str,
) -> Result<Option<GitHostRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM git_hosts WHERE owner_user_id = ? AND host = ?"
    ))
    .bind(owner.to_string())
    .bind(host)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// Insert, or replace the row of the same user + host.
pub async fn upsert(e: impl SqliteExecutor<'_>, r: &GitHostRow) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO git_hosts ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, base_url = excluded.base_url, \
         host = excluded.host, encrypted_token = excluded.encrypted_token, \
         updated_at = excluded.updated_at"
    ))
    .bind(&r.id)
    .bind(r.owner_user_id.to_string())
    .bind(&r.kind)
    .bind(&r.base_url)
    .bind(&r.host)
    .bind(&r.encrypted_token)
    .bind(r.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    id: &str,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM git_hosts WHERE id = ? AND owner_user_id = ?")
            .bind(id)
            .bind(owner.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}
