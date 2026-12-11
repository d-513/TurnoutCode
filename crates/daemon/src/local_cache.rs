//! `~/.turnout/local_cache.db` + outbox (offline mode). OWNER: W4.
//! Use runtime-checked `sqlx::query` / `query_as` (NOT the `query!` macros: `DATABASE_URL`
//! points at the Hub schema).

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::path::Path;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/daemon");

pub async fn open(path: &Path) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal);
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}
