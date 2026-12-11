//! SQLite pool + migrations + typed repositories. OWNER: W2.
//!
//! Queries: prefer `sqlx::query!` / `query_as!` (compile-time checked against
//! `DATABASE_URL`, created by `make db`). Map TEXT enums with `turnout_protocol::model`
//! `as_str()` / `FromStr`, IDs with `.to_string()` / `parse()`.
//! Add one submodule per aggregate (projects, nodes, blocks, leases, events, prs, ...).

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
        .busy_timeout(std::time::Duration::from_secs(5));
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
pub async fn test_pool() -> SqlitePool {
    let pool = connect("sqlite::memory:").await.expect("memory db");
    migrate(&pool).await.expect("migrate");
    pool
}
