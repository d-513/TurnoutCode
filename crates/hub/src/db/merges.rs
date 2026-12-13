//! `branch_merges` (merges performed by the Hub) + `merge_requests` (the merge a
//! conflict-resolving chat performs when approved).

use sqlx::{Row, SqliteExecutor};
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

pub async fn insert_request(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
    head: &str,
    base: &str,
    message: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO merge_requests (block_id, head, base, message) VALUES (?, ?, ?, ?)")
        .bind(block_id.to_string())
        .bind(head)
        .bind(base)
        .bind(message)
        .execute(e)
        .await?;
    Ok(())
}

/// `(head, base, message)` for a merge chat created by the merge endpoint.
pub async fn request_for(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<(String, String, Option<String>)>, sqlx::Error> {
    sqlx::query("SELECT head, base, message FROM merge_requests WHERE block_id = ?")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .map(|r| {
            Ok((
                r.try_get("head")?,
                r.try_get("base")?,
                r.try_get("message")?,
            ))
        })
        .transpose()
}
