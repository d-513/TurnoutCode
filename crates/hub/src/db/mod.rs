//! SQLite pool + migrations + typed repositories. OWNER: W2.
//!
//! Repositories use **runtime** `sqlx::query` + manual row mapping (no compile-time
//! `query!` macros), so the hub builds without a live `DATABASE_URL` / `.sqlx` cache while
//! several workstreams edit the schema in parallel. Every repository function runs exactly
//! one statement and takes any `SqliteExecutor` (pool, `&mut *conn`, or `&mut *tx`);
//! multi-statement atomicity is the caller's job (see `scheduler`).
//!
//! Enums are stored as `turnout_protocol::model` `as_str()` strings, IDs as UUID strings,
//! timestamps as Unix ms.

pub mod agents;
pub mod apps;
pub mod archive;
pub mod artifacts;
pub mod blocks;
pub mod branches;
pub mod checks;
pub mod codegraph;
pub mod collab;
pub mod commands;
pub mod commit_ci;
pub mod commits;
pub mod credentials;
pub mod dashboards;
pub mod deleted;
pub mod edits;
pub mod events;
pub mod git_hosts;
pub mod harness;
pub mod join_tokens;
pub mod leases;
pub mod merges;
pub mod models;
pub mod nodes;
pub mod oauth;
pub mod pins;
pub mod projects;
pub mod prs;
pub mod sandboxes;
pub mod sessions;
pub mod settings;
pub mod tasks;
pub mod undo;
pub mod users;
pub mod voice;
pub mod workspaces;

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::str::FromStr;

/// Hub migrations embedded at compile time from `migrations/hub`.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/hub");

pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    Ok(SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await?)
}

pub async fn migrate(pool: &SqlitePool) -> anyhow::Result<()> {
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// In-memory migrated pool for tests.
///
/// Every SQLite `:memory:` connection is its own database, so the pool is pinned to a
/// single never-recycled connection. Consequence for callers: never hold a transaction
/// while issuing a query through the pool (it would wait forever for the only connection).
pub async fn test_pool() -> SqlitePool {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .expect("memory url")
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .min_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(opts)
        .await
        .expect("memory db");
    migrate(&pool).await.expect("migrate");
    pool
}

/// Start a write transaction that takes the SQLite write lock up front (avoids
/// `SQLITE_BUSY` on read->write upgrades under WAL).
pub async fn begin_write(
    pool: &SqlitePool,
) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

pub(crate) fn parse_col<T>(col: &'static str, s: &str) -> Result<T, sqlx::Error>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    s.parse::<T>().map_err(|e| sqlx::Error::ColumnDecode {
        index: col.into(),
        source: Box::new(e),
    })
}

pub(crate) fn parse_opt<T>(col: &'static str, s: Option<String>) -> Result<Option<T>, sqlx::Error>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    s.map(|s| parse_col(col, &s)).transpose()
}

pub(crate) fn json_col<T: serde::de::DeserializeOwned>(
    col: &'static str,
    s: &str,
) -> Result<T, sqlx::Error> {
    serde_json::from_str(s).map_err(|e| sqlx::Error::ColumnDecode {
        index: col.into(),
        source: Box::new(e),
    })
}

pub(crate) fn to_json<T: serde::Serialize>(v: &T) -> Result<String, sqlx::Error> {
    serde_json::to_string(v).map_err(|e| sqlx::Error::Encode(Box::new(e)))
}
