//! `git_hosts`: accounts on Git hosts (see `crate::forge::hosts`). The token stays sealed here.

use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};

#[derive(Clone)]
pub struct GitHostRow {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    pub host: String,
    pub encrypted_token: Option<Vec<u8>>,
    pub updated_at: i64,
}

const COLS: &str = "id, kind, base_url, host, encrypted_token, updated_at";

fn from_row(r: &SqliteRow) -> Result<GitHostRow, sqlx::Error> {
    Ok(GitHostRow {
        id: r.try_get("id")?,
        kind: r.try_get("kind")?,
        base_url: r.try_get("base_url")?,
        host: r.try_get("host")?,
        encrypted_token: r.try_get("encrypted_token")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<GitHostRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM git_hosts ORDER BY host"))
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn get(e: impl SqliteExecutor<'_>, id: &str) -> Result<Option<GitHostRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM git_hosts WHERE id = ?"))
        .bind(id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn by_host(
    e: impl SqliteExecutor<'_>,
    host: &str,
) -> Result<Option<GitHostRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM git_hosts WHERE host = ?"))
        .bind(host)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

/// Insert, or replace the row of the same host.
pub async fn upsert(e: impl SqliteExecutor<'_>, r: &GitHostRow) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO git_hosts ({COLS}) VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, base_url = excluded.base_url, \
         host = excluded.host, encrypted_token = excluded.encrypted_token, \
         updated_at = excluded.updated_at"
    ))
    .bind(&r.id)
    .bind(&r.kind)
    .bind(&r.base_url)
    .bind(&r.host)
    .bind(&r.encrypted_token)
    .bind(r.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM git_hosts WHERE id = ?")
        .bind(id)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}
