//! `deleted_branches` and `folder_removals` (0012), and taking a branch out of every other table.

use super::{leases, parse_col};
use sqlx::{Row, SqliteConnection, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{BlockId, NodeId, ProjectId},
    model::BranchLease,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Deleted {
    pub project_id: ProjectId,
    pub branch: String,
    pub head_commit: Option<String>,
    pub lease_epoch: i64,
}

fn from_row(r: &SqliteRow) -> Result<Deleted, sqlx::Error> {
    Ok(Deleted {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        head_commit: r.try_get("head_commit")?,
        lease_epoch: r.try_get("lease_epoch")?,
    })
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<Option<Deleted>, sqlx::Error> {
    sqlx::query("SELECT * FROM deleted_branches WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<Deleted>, sqlx::Error> {
    sqlx::query("SELECT * FROM deleted_branches")
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

/// A branch of that name exists again: its lease goes on where the old one ended, so that nodes
/// that still have the old one are fenced.
pub async fn revive(
    tx: &mut SqliteConnection,
    p: ProjectId,
    branch: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    let Some(d) = get(&mut *tx, p, branch).await? else {
        return Ok(());
    };
    let lease = BranchLease {
        project_id: p,
        branch: branch.to_owned(),
        holder_node_id: None,
        lease_epoch: d.lease_epoch,
        active_count: 0,
        latest_seq: 0,
        base_commit: None,
        updated_at: now,
    };
    leases::save(&mut *tx, &lease).await?;
    sqlx::query("DELETE FROM deleted_branches WHERE project_id = ? AND branch = ?")
        .bind(p.to_string())
        .bind(branch)
        .execute(tx)
        .await?;
    Ok(())
}

/// Remove `branch` from everywhere but `blocks` and remember that it was deleted. Branches made
/// from it become children of `parent`. Returns the chats that no longer wait for others: they
/// would have started by themselves.
pub async fn forget_branch(
    tx: &mut SqliteConnection,
    p: ProjectId,
    branch: &str,
    parent: &str,
    head: Option<&str>,
    now: i64,
) -> Result<Vec<BlockId>, sqlx::Error> {
    let before = get(&mut *tx, p, branch).await?;
    let lease = leases::get(&mut *tx, p, branch).await?;
    let epoch = match (&lease, &before) {
        (Some(l), _) => l.lease_epoch + 1,
        (None, Some(d)) => d.lease_epoch,
        (None, None) => 2,
    };
    let head = head
        .map(str::to_owned)
        .or(before.and_then(|d| d.head_commit));
    sqlx::query(
        "INSERT OR REPLACE INTO deleted_branches \
         (project_id, branch, head_commit, lease_epoch, deleted_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(p.to_string())
    .bind(branch)
    .bind(head)
    .bind(epoch)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    for q in [
        "DELETE FROM edit_sessions WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM branch_leases WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM lease_queue WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM cas_snapshots WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM project_branches WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM branch_merges WHERE project_id = ?1 AND ?2 IN (head, base)",
        "DELETE FROM branch_checks WHERE project_id = ?1 AND branch = ?2",
        "DELETE FROM reconciles WHERE project_id = ?1 \
         AND (branch = ?2 OR (kind = 'merge' AND source = ?2))",
        "DELETE FROM branch_follows WHERE project_id = ?1 AND ?2 IN (branch, base)",
        "DELETE FROM archived_branches WHERE project_id = ?1 AND branch = ?2",
    ] {
        sqlx::query(q)
            .bind(p.to_string())
            .bind(branch)
            .execute(&mut *tx)
            .await?;
    }
    for table in ["project_branches", "blocks"] {
        // A branch can't be its own parent.
        sqlx::query(&format!(
            "UPDATE {table} SET parent_branch = NULLIF(?3, branch) \
             WHERE project_id = ?1 AND parent_branch = ?2"
        ))
        .bind(p.to_string())
        .bind(branch)
        .bind(parent)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE blocks SET status = 'planned' WHERE project_id = ? AND branch = ? \
         AND status = 'blocked' RETURNING id",
    )
    .bind(p.to_string())
    .bind(branch)
    .fetch_all(tx)
    .await?
    .iter()
    .map(|r| parse_col("id", &r.try_get::<String, _>("id")?))
    .collect()
}

/// Delete the chats on a branch with all that belongs to them. Chats elsewhere that waited for
/// one of them are left to the user to start. Returns the deleted and the waiting ones.
pub async fn delete_chats(
    tx: &mut SqliteConnection,
    p: ProjectId,
    branch: &str,
) -> Result<(Vec<BlockId>, Vec<BlockId>), sqlx::Error> {
    let mut run = async |q: &str| -> Result<Vec<BlockId>, sqlx::Error> {
        sqlx::query(q)
            .bind(p.to_string())
            .bind(branch)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(|r| parse_col("id", &r.try_get::<String, _>("id")?))
            .collect()
    };
    let waiting = run(
        "UPDATE blocks SET status = 'planned' WHERE status = 'blocked' \
         AND NOT (project_id = ?1 AND branch = ?2) AND id IN ( \
           SELECT d.child_block_id FROM block_dependencies d \
           JOIN blocks b ON b.id = d.parent_block_id \
           WHERE b.project_id = ?1 AND b.branch = ?2) RETURNING id",
    )
    .await?;
    let deleted =
        run("DELETE FROM blocks WHERE project_id = ?1 AND branch = ?2 RETURNING id").await?;
    Ok((deleted, waiting))
}

// ---------------------------------------------------------------------------
// folder_removals
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Removal {
    pub node_id: NodeId,
    pub project_id: ProjectId,
    pub branch: String,
    pub branch_too: bool,
    pub force: bool,
}

fn removal_from_row(r: &SqliteRow) -> Result<Removal, sqlx::Error> {
    Ok(Removal {
        node_id: parse_col("node_id", &r.try_get::<String, _>("node_id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        branch_too: r.try_get("branch_too")?,
        force: r.try_get("force")?,
    })
}

/// A branch that is to go stays that, whatever is asked for later.
pub async fn add_removal(
    e: impl SqliteExecutor<'_>,
    r: &Removal,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO folder_removals (node_id, project_id, branch, branch_too, force, requested_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT DO UPDATE SET \
         branch_too = MAX(branch_too, excluded.branch_too), force = MAX(force, excluded.force)",
    )
    .bind(r.node_id.to_string())
    .bind(r.project_id.to_string())
    .bind(&r.branch)
    .bind(r.branch_too)
    .bind(r.force)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn removal(
    e: impl SqliteExecutor<'_>,
    node: NodeId,
    p: ProjectId,
    branch: &str,
) -> Result<Option<Removal>, sqlx::Error> {
    sqlx::query("SELECT * FROM folder_removals WHERE node_id = ? AND project_id = ? AND branch = ?")
        .bind(node.to_string())
        .bind(p.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(removal_from_row)
        .transpose()
}

pub async fn removals(e: impl SqliteExecutor<'_>) -> Result<Vec<Removal>, sqlx::Error> {
    sqlx::query("SELECT * FROM folder_removals ORDER BY requested_at")
        .fetch_all(e)
        .await?
        .iter()
        .map(removal_from_row)
        .collect()
}

pub async fn removals_on(
    e: impl SqliteExecutor<'_>,
    node: NodeId,
    p: ProjectId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM folder_removals WHERE node_id = ? AND project_id = ?)",
    )
    .bind(node.to_string())
    .bind(p.to_string())
    .fetch_one(e)
    .await
}

pub async fn drop_removal(e: impl SqliteExecutor<'_>, r: &Removal) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM folder_removals WHERE node_id = ? AND project_id = ? AND branch = ?")
        .bind(r.node_id.to_string())
        .bind(r.project_id.to_string())
        .bind(&r.branch)
        .execute(e)
        .await?;
    Ok(())
}

/// The folder of `branch` on `node` is gone: the next one starts from what the Hub has.
pub async fn folder_gone(
    tx: &mut SqliteConnection,
    node: NodeId,
    p: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    for q in [
        "DELETE FROM workspaces WHERE node_id = ?1 AND project_id = ?2 AND branch = ?3",
        "UPDATE branch_leases SET holder_node_id = NULL \
         WHERE holder_node_id = ?1 AND project_id = ?2 AND branch = ?3 AND active_count = 0",
        "UPDATE cas_snapshots SET created_by_node = NULL \
         WHERE created_by_node = ?1 AND project_id = ?2 AND branch = ?3",
        "DELETE FROM folder_removals WHERE node_id = ?1 AND project_id = ?2 AND branch = ?3",
    ] {
        sqlx::query(q)
            .bind(node.to_string())
            .bind(p.to_string())
            .bind(branch)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// The unfinished chat that merges or pulls `branch`, or merges something into it.
pub async fn open_merge(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT b.title FROM reconciles r JOIN blocks b ON b.id = r.block_id \
         WHERE r.project_id = ?1 AND (r.branch = ?2 OR (r.kind = 'merge' AND r.source = ?2)) \
         LIMIT 1",
    )
    .bind(p.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await
}
