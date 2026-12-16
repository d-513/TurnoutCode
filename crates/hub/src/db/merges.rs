//! `branch_merges` (merges the Hub made or saw in Git history), `seen_heads`, `reconciles` (unfinished Reconcile steps) and
//! `branch_follows` (branches kept up to date with another).

use super::{json_col, parse_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    api::BranchMerge,
    ids::{BlockId, ProjectId, SessionEventId},
};

/// A recorded merge plus the `head` tip that was merged.
pub struct Recorded {
    pub merge: BranchMerge,
    pub head_commit: String,
}

/// A merge the Hub made. It replaces one that was seen in Git history first.
pub async fn insert(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    head_commit: &str,
    m: &BranchMerge,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch_merges (project_id, head, base, head_commit, commit_sha, merged_at, \
         block_id) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (project_id, head, base, head_commit) DO UPDATE SET \
         commit_sha = excluded.commit_sha, merged_at = excluded.merged_at, \
         block_id = coalesce(excluded.block_id, branch_merges.block_id)",
    )
    .bind(project_id.to_string())
    .bind(&m.head)
    .bind(&m.base)
    .bind(head_commit)
    .bind(&m.commit)
    .bind(m.merged_at)
    .bind(m.block_id.map(|b| b.to_string()))
    .execute(e)
    .await?;
    Ok(())
}

/// A merge seen in Git history; `false` if it was known.
pub async fn insert_seen(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    head_commit: &str,
    m: &BranchMerge,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO branch_merges (project_id, head, base, head_commit, commit_sha, merged_at, \
         block_id) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(project_id.to_string())
    .bind(&m.head)
    .bind(&m.base)
    .bind(head_commit)
    .bind(&m.commit)
    .bind(m.merged_at)
    .bind(m.block_id.map(|b| b.to_string()))
    .execute(e)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Whether `head` at `head_commit` is known to have gone into some branch.
pub async fn merged_at_tip(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    head: &str,
    head_commit: &str,
) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM branch_merges WHERE project_id = ? AND head = ? AND head_commit = ?",
    )
    .bind(project_id.to_string())
    .bind(head)
    .bind(head_commit)
    .fetch_one(e)
    .await?;
    Ok(n > 0)
}

/// Every merge of a project, oldest first.
pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<Recorded>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_merges WHERE project_id = ? ORDER BY merged_at, id")
        .bind(project_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| {
            Ok(Recorded {
                head_commit: r.try_get("head_commit")?,
                merge: BranchMerge {
                    head: r.try_get("head")?,
                    base: r.try_get("base")?,
                    commit: r.try_get("commit_sha")?,
                    merged_at: r.try_get("merged_at")?,
                    block_id: parse_opt("block_id", r.try_get("block_id")?)?,
                },
            })
        })
        .collect()
}

/// `seen_heads`: where the branches were when the Hub last looked.
pub async fn seen_heads(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<std::collections::BTreeMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT branch, sha FROM seen_heads WHERE project_id = ?")
            .bind(project_id.to_string())
            .fetch_all(e)
            .await?;
    Ok(rows.into_iter().collect())
}

pub async fn set_seen_heads(
    tx: &mut sqlx::SqliteConnection,
    project_id: ProjectId,
    heads: &std::collections::BTreeMap<String, String>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM seen_heads WHERE project_id = ?")
        .bind(project_id.to_string())
        .execute(&mut *tx)
        .await?;
    for (branch, sha) in heads {
        sqlx::query("INSERT INTO seen_heads (project_id, branch, sha) VALUES (?, ?, ?)")
            .bind(project_id.to_string())
            .bind(branch)
            .bind(sha)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// What a Reconcile step brings into its branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `source` (a branch) into `branch`.
    Merge,
    /// `origin/<branch>` into `branch`.
    Pull,
    /// The branch's own commits on top of `origin/<branch>`; the agent rebases.
    Replay,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Pull => "pull",
            Self::Replay => "replay",
        }
    }

    fn parse(s: &str) -> Result<Self, sqlx::Error> {
        Ok(match s {
            "merge" => Self::Merge,
            "pull" => Self::Pull,
            "replay" => Self::Replay,
            other => {
                return Err(sqlx::Error::Decode(
                    format!("reconcile kind {other}").into(),
                ));
            }
        })
    }
}

/// An unfinished Reconcile step (`reconciles`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconcile {
    pub block_id: BlockId,
    /// The message that started it.
    pub event_id: Option<SessionEventId>,
    pub project_id: ProjectId,
    /// Receives.
    pub branch: String,
    pub kind: Kind,
    /// A branch for [`Kind::Merge`], else `branch`.
    pub source: String,
    /// What has to be in `branch` for it to be done.
    pub theirs: String,
    pub paths: Vec<String>,
    pub message: String,
    pub approve: bool,
    /// Brought in afterwards.
    pub queue: Vec<String>,
    pub created_at: i64,
}

impl Reconcile {
    /// What comes in, as people call it.
    pub fn source_name(&self) -> String {
        match self.kind {
            Kind::Merge => self.source.clone(),
            Kind::Pull | Kind::Replay => format!("origin/{}", self.branch),
        }
    }
}

fn reconcile_from_row(r: &SqliteRow) -> Result<Reconcile, sqlx::Error> {
    Ok(Reconcile {
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        event_id: parse_opt("event_id", r.try_get("event_id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        kind: Kind::parse(&r.try_get::<String, _>("kind")?)?,
        source: r.try_get("source")?,
        theirs: r.try_get("theirs")?,
        paths: json_col("paths", &r.try_get::<String, _>("paths")?)?,
        message: r.try_get("message")?,
        approve: r.try_get("approve")?,
        queue: json_col("queue", &r.try_get::<String, _>("queue")?)?,
        created_at: r.try_get("created_at")?,
    })
}

/// Insert or replace.
pub async fn save(e: impl SqliteExecutor<'_>, r: &Reconcile) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO reconciles (block_id, event_id, project_id, branch, kind, source, \
         theirs, paths, message, approve, queue, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(r.block_id.to_string())
    .bind(r.event_id.map(|e| e.to_string()))
    .bind(r.project_id.to_string())
    .bind(&r.branch)
    .bind(r.kind.as_str())
    .bind(&r.source)
    .bind(&r.theirs)
    .bind(to_json(&r.paths)?)
    .bind(&r.message)
    .bind(r.approve)
    .bind(to_json(&r.queue)?)
    .bind(r.created_at)
    .execute(e)
    .await?;
    Ok(())
}

/// The unfinished step of a chat.
pub async fn of_chat(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<Reconcile>, sqlx::Error> {
    sqlx::query("SELECT * FROM reconciles WHERE block_id = ?")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(reconcile_from_row)
        .transpose()
}

/// What is being brought into `branch`.
pub async fn into(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<Option<Reconcile>, sqlx::Error> {
    sqlx::query("SELECT * FROM reconciles WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(reconcile_from_row)
        .transpose()
}

pub async fn reconciles_in(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
) -> Result<Vec<Reconcile>, sqlx::Error> {
    sqlx::query("SELECT * FROM reconciles WHERE project_id = ?")
        .bind(p.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(reconcile_from_row)
        .collect()
}

pub async fn list_all(e: impl SqliteExecutor<'_>) -> Result<Vec<Reconcile>, sqlx::Error> {
    sqlx::query("SELECT * FROM reconciles ORDER BY created_at")
        .fetch_all(e)
        .await?
        .iter()
        .map(reconcile_from_row)
        .collect()
}

pub async fn delete(e: impl SqliteExecutor<'_>, block_id: BlockId) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM reconciles WHERE block_id = ?")
        .bind(block_id.to_string())
        .execute(e)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// "Keep up to date with `base`" (`branch_follows`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Follow {
    pub project_id: ProjectId,
    pub branch: String,
    pub base: String,
    /// Tip of `base` that conflicted.
    pub tried: Option<String>,
    pub conflicts: Vec<String>,
}

fn follow_from_row(r: &SqliteRow) -> Result<Follow, sqlx::Error> {
    Ok(Follow {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        base: r.try_get("base")?,
        tried: r.try_get("tried")?,
        conflicts: json_col("conflicts", &r.try_get::<String, _>("conflicts")?)?,
    })
}

pub async fn save_follow(e: impl SqliteExecutor<'_>, f: &Follow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO branch_follows (project_id, branch, base, tried, conflicts) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(f.project_id.to_string())
    .bind(&f.branch)
    .bind(&f.base)
    .bind(&f.tried)
    .bind(to_json(&f.conflicts)?)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete_follow(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM branch_follows WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn follows_in(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
) -> Result<Vec<Follow>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_follows WHERE project_id = ?")
        .bind(p.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(follow_from_row)
        .collect()
}

pub async fn all_follows(e: impl SqliteExecutor<'_>) -> Result<Vec<Follow>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_follows")
        .fetch_all(e)
        .await?
        .iter()
        .map(follow_from_row)
        .collect()
}
