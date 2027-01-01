//! A dashboard's data: one SQLite file each, collections of JSON records. What the backend asks for
//! arrives here as JSON and is checked here; names and values reach SQL only as bound parameters.

mod filter;

use filter::{Filter, Options};
use futures::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::{
    Connection, Executor, SqliteConnection,
    sqlite::{SqliteAutoVacuum, SqliteConnectOptions},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use turnout_protocol::{dashboards::MAX_DATA_BYTES, now_ms};

/// SQLite's default, so that the limit can be said in pages.
const PAGE_BYTES: u64 = 4096;
/// What one `find` may return, as stored.
const MAX_FOUND_BYTES: usize = 8 * 1024 * 1024;
/// How long ids of calls are remembered: a computer that was off longer may post something twice.
const REMEMBER_MS: i64 = 90 * 24 * 3600 * 1000;

const TABLES: &str = "
CREATE TABLE records (
  seq INTEGER PRIMARY KEY,
  collection TEXT NOT NULL,
  id TEXT NOT NULL,
  at INTEGER NOT NULL,
  data TEXT NOT NULL,
  UNIQUE (collection, id)
);
CREATE INDEX records_at ON records (collection, at);
CREATE TABLE calls (id TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX calls_at ON calls (at);
";

/// A dashboard's file. Made when something is first written.
#[derive(Clone, Debug)]
pub struct Store {
    pub path: PathBuf,
}

/// Why a question of the backend wasn't answered.
#[derive(Debug)]
pub(super) enum Fault {
    /// Thrown in the backend, which may catch it.
    Throw(String),
    /// Ends the call.
    Stop(String),
    /// Not the backend's doing.
    Ours(anyhow::Error),
}

impl Fault {
    pub fn too_long() -> Self {
        Self::Stop(format!(
            "took longer than {} s",
            super::engine::WALL.as_secs()
        ))
    }
}

impl From<sqlx::Error> for Fault {
    fn from(e: sqlx::Error) -> Self {
        match e.as_database_error().and_then(|e| e.code()).as_deref() {
            // SQLITE_FULL may have undone the transaction already, so the call can't go on.
            Some("13") => Self::Stop(format!(
                "its data is full (at most {} MiB): remove some records first",
                MAX_DATA_BYTES >> 20
            )),
            // SQLITE_INTERRUPT, by the progress handler.
            Some("9") => Self::too_long(),
            _ => Self::Ours(anyhow::Error::new(e).context("a dashboard's data")),
        }
    }
}

fn thrown<T>(why: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Throw(why.into()))
}

impl Store {
    /// What it takes on disk; 0 without a file.
    pub async fn bytes(&self) -> u64 {
        tokio::fs::metadata(&self.path).await.map_or(0, |m| m.len())
    }

    /// Delete all of it. Not while a call runs.
    pub async fn delete(&self) -> std::io::Result<()> {
        // The journal first: left alone, SQLite would play it into a new file of this name.
        let mut journal = self.path.clone().into_os_string();
        journal.push("-journal");
        for file in [PathBuf::from(journal), self.path.clone()] {
            match tokio::fs::remove_file(file).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// Start a call's transaction. Nothing is kept unless it ends with [`Data::commit`].
    pub(super) async fn begin(&self, deadline: Instant, work: Duration) -> Result<Data, Fault> {
        let mut data = Data {
            path: self.path.clone(),
            deadline,
            left: work,
            conn: None,
            tables: false,
            wrote: false,
        };
        if tokio::fs::try_exists(&self.path)
            .await
            .map_err(|e| Fault::Ours(e.into()))?
        {
            data.connect().await?;
        }
        Ok(data)
    }
}

/// The data within one call.
pub(super) struct Data {
    path: PathBuf,
    /// Of the call.
    deadline: Instant,
    /// What is left for questions: the Hub works for them, not the helper, whose CPU is limited.
    left: Duration,
    /// None: there is no file yet, and nothing was written.
    conn: Option<SqliteConnection>,
    /// The file has its tables (it is empty after a first call that failed).
    tables: bool,
    wrote: bool,
}

type Record = Map<String, Value>;

impl Data {
    async fn connect(&mut self) -> Result<(), Fault> {
        let options = SqliteConnectOptions::new()
            .filename(&self.path)
            .create_if_missing(true)
            .busy_timeout(Duration::from_secs(30))
            // Removed records give their space back, so the size shown is the size used.
            .auto_vacuum(SqliteAutoVacuum::Full)
            .pragma("max_page_count", (MAX_DATA_BYTES / PAGE_BYTES).to_string());
        let mut conn = SqliteConnection::connect_with(&options).await?;
        let deadline = self.deadline;
        conn.lock_handle()
            .await?
            .set_progress_handler(10_000, move || Instant::now() < deadline);
        // Takes the write lock now: a call reads what the one before it wrote.
        sqlx::query("BEGIN IMMEDIATE").execute(&mut conn).await?;
        self.tables = sqlx::query("SELECT 1 FROM sqlite_schema WHERE name = 'calls'")
            .fetch_optional(&mut conn)
            .await?
            .is_some();
        self.conn = Some(conn);
        Ok(())
    }

    /// To read: None as long as there is nothing.
    fn reader(&mut self) -> Option<&mut SqliteConnection> {
        self.conn.as_mut().filter(|_| self.tables)
    }

    async fn writer(&mut self) -> Result<&mut SqliteConnection, Fault> {
        if self.conn.is_none() {
            if let Some(dir) = self.path.parent() {
                let made = tokio::fs::create_dir_all(dir).await;
                made.map_err(|e| Fault::Ours(e.into()))?;
            }
            self.connect().await?;
            if self.tables {
                // What this call read ("nothing") is no longer so.
                return Err(Fault::Ours(anyhow::anyhow!(
                    "two first calls of a dashboard at once"
                )));
            }
        }
        let conn = self.conn.as_mut().expect("connected");
        if !self.tables {
            conn.execute(TABLES).await?;
            self.tables = true;
        }
        Ok(conn)
    }

    /// Whether a call with this id was committed.
    pub async fn ran(&mut self, call: &str) -> Result<bool, Fault> {
        let Some(conn) = self.reader() else {
            return Ok(false);
        };
        let row = sqlx::query("SELECT 1 FROM calls WHERE id = ?").bind(call);
        Ok(row.fetch_optional(conn).await?.is_some())
    }

    /// Keep what the call wrote, and its id. Says whether it changed data.
    pub async fn commit(mut self, call: Option<&str>) -> Result<bool, Fault> {
        let done = self.keep(call).await;
        self.close().await;
        done
    }

    async fn keep(&mut self, call: Option<&str>) -> Result<bool, Fault> {
        if let Some(id) = call {
            let now = now_ms();
            let conn = self.writer().await?;
            sqlx::query("INSERT INTO calls (id, at) VALUES (?, ?)")
                .bind(id)
                .bind(now)
                .execute(&mut *conn)
                .await?;
            sqlx::query("DELETE FROM calls WHERE at < ?")
                .bind(now - REMEMBER_MS)
                .execute(&mut *conn)
                .await?;
        }
        if let Some(conn) = &mut self.conn {
            conn.lock_handle().await?.remove_progress_handler();
            sqlx::query("COMMIT").execute(conn).await?;
        }
        Ok(self.wrote)
    }

    /// Undo everything that isn't committed, and let go of the file.
    pub async fn close(self) {
        if let Some(conn) = self.conn {
            // Closing rolls back. An error here changes nothing about that.
            let _ = conn.close().await;
        }
    }

    /// Answer `db.<collection>.<op>(...)`, as long as the call has time for it.
    pub async fn ask(&mut self, op: &str, args: Vec<Value>) -> Result<Value, Fault> {
        let from = Instant::now();
        let answer = self.answer(op, args).await;
        self.left = self.left.saturating_sub(from.elapsed());
        match self.left.is_zero() {
            true => Err(Fault::Stop(
                "its questions to db took too long in all: ask less often, or narrower, or keep less"
                    .into(),
            )),
            false => answer,
        }
    }

    async fn answer(&mut self, op: &str, args: Vec<Value>) -> Result<Value, Fault> {
        let mut args = args.into_iter();
        let mut arg = || args.next().unwrap_or_default();
        let c = match arg() {
            Value::String(c) if valid_collection(&c) => c,
            c => {
                return thrown(format!(
                    "{c} can't name a collection: use letters, digits, _ and -, starting with a letter"
                ));
            }
        };
        match op {
            "add" => self.add(&c, record(arg(), "add")?).await,
            "get" => {
                let found = self.get(&c, &id(arg())?).await?;
                Ok(found.map_or(Value::Null, Value::Object))
            }
            "set" => self.set(&c, id(arg())?, record(arg(), "set")?).await,
            "update" => self.update(&c, id(arg())?, record(arg(), "update")?).await,
            "remove" => {
                let id = id(arg())?;
                let sql = "DELETE FROM records WHERE collection = ? AND id = ?";
                Ok((self.write(sqlx::query(sql).bind(&c).bind(id)).await? > 0).into())
            }
            "clear" => {
                let sql = "DELETE FROM records WHERE collection = ?";
                Ok(self.write(sqlx::query(sql).bind(&c)).await?.into())
            }
            "find" => {
                let filter = Filter::parse(arg()).map_err(Fault::Throw)?;
                let options = Options::parse(arg()).map_err(Fault::Throw)?;
                self.find(&c, filter, options).await
            }
            "count" => {
                let filter = Filter::parse(arg()).map_err(Fault::Throw)?;
                self.count(&c, filter).await
            }
            _ => thrown(format!("a collection has no {op}")),
        }
    }

    /// Run a statement that changes records; how many it changed.
    async fn write<'q>(
        &mut self,
        query: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    ) -> Result<u64, Fault> {
        let conn = self.writer().await?;
        let n = query.execute(&mut *conn).await?.rows_affected();
        self.wrote |= n > 0;
        Ok(n)
    }

    async fn add(&mut self, c: &str, mut record: Record) -> Result<Value, Fault> {
        let id = match record.shift_remove("id") {
            None | Some(Value::Null) => uuid::Uuid::now_v7().simple().to_string(),
            Some(given) => self::id(given)?,
        };
        let at = take_at(&mut record)?.unwrap_or_else(now_ms);
        let sql = "INSERT INTO records (collection, id, at, data) VALUES (?, ?, ?, ?)
                   ON CONFLICT DO NOTHING";
        let data = Value::Object(record).to_string();
        let query = sqlx::query(sql).bind(c).bind(&id).bind(at).bind(data);
        if self.write(query).await? == 0 {
            return thrown(format!("{c} already has {id:?}"));
        }
        Ok(id.into())
    }

    async fn get(&mut self, c: &str, id: &str) -> Result<Option<Record>, Fault> {
        let Some(conn) = self.reader() else {
            return Ok(None);
        };
        let sql = "SELECT id, at, data FROM records WHERE collection = ? AND id = ?";
        let row = sqlx::query_as(sql).bind(c).bind(id).fetch_optional(conn);
        Ok(match row.await? {
            Some(row) => Some(whole(&row)?),
            None => None,
        })
    }

    /// Replace or add. `at` stays what it was unless the record says otherwise.
    async fn set(&mut self, c: &str, id: String, mut record: Record) -> Result<Value, Fault> {
        record.shift_remove("id");
        let at = take_at(&mut record)?;
        let sql = "INSERT INTO records (collection, id, at, data) VALUES (?1, ?2, ?3, ?4)
                   ON CONFLICT DO UPDATE SET at = coalesce(?5, at), data = excluded.data";
        let data = Value::Object(record).to_string();
        let query = sqlx::query(sql)
            .bind(c)
            .bind(&id)
            .bind(at.unwrap_or_else(now_ms))
            .bind(data)
            .bind(at);
        self.write(query).await?;
        Ok(id.into())
    }

    async fn update(&mut self, c: &str, id: String, patch: Record) -> Result<Value, Fault> {
        let Some(mut record) = self.get(c, &id).await? else {
            return thrown(format!("{c} has no {id:?}"));
        };
        record.extend(patch);
        record.insert("id".into(), id.clone().into());
        self.set(c, id, record.clone()).await?;
        Ok(Value::Object(record))
    }

    async fn find(&mut self, c: &str, filter: Filter, options: Options) -> Result<Value, Fault> {
        // By time is what pages ask for most: the index gives that order, so the rest isn't read.
        let (order, sorted) = match options.sort.as_slice() {
            [] => ("seq", true),
            [(by, false)] if by == "at" => ("at, seq", true),
            [(by, true)] if by == "at" => ("at DESC, seq DESC", true),
            _ => ("seq", false),
        };
        let limit = options.limit.unwrap_or(usize::MAX);
        // As stored, until it is known which ones are wanted: parsed they take many times as much.
        let mut found: Vec<(Vec<Value>, Row)> = Vec::new();
        let mut skip = if sorted { options.offset } else { 0 };
        let mut bytes = 0;
        let fits = |bytes: &mut usize, more: usize| {
            *bytes += more;
            if *bytes > MAX_FOUND_BYTES {
                return thrown(format!(
                    "found more than {} MiB in {c}: use limit or a narrower filter",
                    MAX_FOUND_BYTES >> 20
                ));
            }
            Ok(())
        };
        if limit == 0 {
            return Ok(json!([]));
        }
        self.scan(c, order, |record, row| {
            if !filter.holds(&record) {
                return Ok(true);
            }
            if skip > 0 {
                skip -= 1;
                return Ok(true);
            }
            if sorted {
                fits(&mut bytes, row.2.len())?;
            }
            let key = if sorted { vec![] } else { options.key(&record) };
            if !sorted {
                // Bound Hub-process RAM during unindexed sorts to avoid >200 MiB spikes.
                let scan_cap = MAX_FOUND_BYTES * 2;
                if bytes + row.2.len() > scan_cap {
                    return Err(Fault::Stop(
                        "query result too large to sort in memory".into(),
                    ));
                }
                bytes += row.2.len();
            }
            found.push((key, row));
            Ok(!(sorted && found.len() == limit))
        })
        .await?;
        if !sorted {
            found.sort_by(|a, b| options.order(&a.0, &b.0));
            found = found.into_iter().skip(options.offset).take(limit).collect();
            bytes = 0;
            for (_, row) in &found {
                fits(&mut bytes, row.2.len())?;
            }
        }
        let records = found.into_iter().map(|(_, row)| whole(&row));
        records.map(|r| r.map(Value::Object)).collect()
    }

    async fn count(&mut self, c: &str, filter: Filter) -> Result<Value, Fault> {
        let mut n = 0u64;
        if !filter.is_everything() {
            self.scan(c, "seq", |record, _| {
                n += u64::from(filter.holds(&record));
                Ok(true)
            })
            .await?;
        } else if let Some(conn) = self.reader() {
            let sql = "SELECT count(*) FROM records WHERE collection = ?";
            let count: i64 = sqlx::query_scalar(sql).bind(c).fetch_one(conn).await?;
            n = count as u64;
        }
        Ok(n.into())
    }

    /// Hand every record of a collection, and as it is stored, to `each` until that says false.
    async fn scan(
        &mut self,
        c: &str,
        order: &'static str,
        mut each: impl FnMut(Record, Row) -> Result<bool, Fault>,
    ) -> Result<(), Fault> {
        let deadline = self.deadline.min(Instant::now() + self.left);
        let Some(conn) = self.reader() else {
            return Ok(());
        };
        let sql = format!("SELECT id, at, data FROM records WHERE collection = ? ORDER BY {order}");
        let mut rows = sqlx::query_as::<_, Row>(&sql).bind(c).fetch(conn);
        let (mut n, mut bytes) = (0, 0);
        while let Some(row) = rows.try_next().await? {
            n += 1;
            bytes += row.2.len();
            if n == 128 || bytes > 1 << 20 {
                (n, bytes) = (0, 0);
                // Rows may come without ever waiting: let others run, and look at the time.
                tokio::task::yield_now().await;
                if Instant::now() > deadline {
                    return Err(Fault::too_long());
                }
            }
            if !each(whole(&row)?, row)? {
                break;
            }
        }
        Ok(())
    }
}

type Row = (String, i64, String);

fn whole((id, at, data): &Row) -> Result<Record, Fault> {
    let mut record = Map::new();
    record.insert("id".into(), id.as_str().into());
    record.insert("at".into(), (*at).into());
    let data: Record = serde_json::from_str(data).map_err(|e| Fault::Ours(e.into()))?;
    record.extend(data);
    Ok(record)
}

fn valid_collection(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn record(v: Value, op: &str) -> Result<Record, Fault> {
    match v {
        Value::Object(m) => Ok(m),
        _ => thrown(format!("{op}() takes an object")),
    }
}

/// A string, or a whole number as its digits.
fn id(v: Value) -> Result<String, Fault> {
    let id = match v {
        Value::String(s) => s,
        Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
        _ => return thrown("an id must be a string or a whole number"),
    };
    if id.is_empty() || id.len() > 500 {
        return thrown("an id must have 1 to 500 characters");
    }
    Ok(id)
}

fn take_at(record: &mut Record) -> Result<Option<i64>, Fault> {
    match record.shift_remove("at") {
        None | Some(Value::Null) => Ok(None),
        Some(at) => match at.as_f64() {
            Some(ms) if ms.abs() < 9e15 => Ok(Some(ms as i64)),
            _ => thrown("at must be a time in milliseconds, like now()"),
        },
    }
}

#[cfg(test)]
mod tests;
