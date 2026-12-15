//! `branch_merges` (merges performed by the Hub) + `merge_requests` (the merge a
//! conflict-resolving chat performs when approved).

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    api::BranchMerge,
    ids::{BlockId, ProjectId},
};

/// A recorded merge plus the `head` tip that was merged.
pub struct Recorded {
    pub merge: BranchMerge,
    pub head_commit: String,
}

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    head_commit: &str,
    m: &BranchMerge,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch_merges (project_id, head, base, head_commit, commit_sha, merged_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(project_id.to_string())
    .bind(&m.head)
    .bind(&m.base)
    .bind(head_commit)
    .bind(&m.commit)
    .bind(m.merged_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Every merge of a project, oldest first.
pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<Recorded>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_merges WHERE project_id = ? ORDER BY id")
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
                },
            })
        })
        .collect()
}

/// The merge a conflict-resolving chat is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeRequest {
    pub block_id: BlockId,
    /// Branch the chat works on.
    pub head: String,
    pub base: String,
    pub message: Option<String>,
    /// `origin/<base>` into `base` (= `head`) instead of `head` into `base`.
    pub pull: bool,
    pub auto_finish: bool,
    /// Commit the agent was asked to merge (`None`: request from an older version).
    pub theirs: Option<String>,
    /// Files that conflicted.
    pub paths: Vec<String>,
    /// Times the agent was asked again.
    pub retries: i64,
}

fn request_from_row(r: &SqliteRow) -> Result<MergeRequest, sqlx::Error> {
    Ok(MergeRequest {
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        head: r.try_get("head")?,
        base: r.try_get("base")?,
        message: r.try_get("message")?,
        pull: r.try_get::<String, _>("kind")? == "pull",
        auto_finish: r.try_get("auto_finish")?,
        theirs: r.try_get("theirs")?,
        paths: json_col("paths", &r.try_get::<String, _>("paths")?)?,
        retries: r.try_get("retries")?,
    })
}

/// Insert or replace.
pub async fn save_request(e: impl SqliteExecutor<'_>, r: &MergeRequest) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO merge_requests \
         (block_id, head, base, message, kind, auto_finish, theirs, paths, retries) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(r.block_id.to_string())
    .bind(&r.head)
    .bind(&r.base)
    .bind(&r.message)
    .bind(if r.pull { "pull" } else { "merge" })
    .bind(r.auto_finish)
    .bind(&r.theirs)
    .bind(to_json(&r.paths)?)
    .bind(r.retries)
    .execute(e)
    .await?;
    Ok(())
}

/// The merge `block_id` was started for, if it was.
pub async fn request_for(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<MergeRequest>, sqlx::Error> {
    sqlx::query("SELECT * FROM merge_requests WHERE block_id = ?")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(request_from_row)
        .transpose()
}

/// The unfinished chat that resolves the conflicts of this merge.
pub async fn open_request(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    head: &str,
    base: &str,
    pull: bool,
) -> Result<Option<MergeRequest>, sqlx::Error> {
    sqlx::query(
        "SELECT r.* FROM merge_requests r JOIN blocks b ON b.id = r.block_id \
         WHERE b.project_id = ? AND r.head = ? AND r.base = ? AND r.kind = ? \
           AND b.status NOT IN ('completed', 'failed', 'stopped', 'merged') \
         ORDER BY b.created_at DESC LIMIT 1",
    )
    .bind(project_id.to_string())
    .bind(head)
    .bind(base)
    .bind(if pull { "pull" } else { "merge" })
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(request_from_row)
    .transpose()
}
