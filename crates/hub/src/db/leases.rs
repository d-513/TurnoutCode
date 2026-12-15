//! `branch_leases`, `lease_queue`, `lease_holds` (0003), `branch_locks` (0009) and `cas_snapshots`.
//! `active_count` also counts [`super::edits`].

use super::{json_col, parse_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    cas::CasManifest,
    ids::{BlockId, NodeId, ProjectId},
    model::{BranchLease, CasSnapshotMeta},
};

const COLS: &str = "project_id, branch, holder_node_id, lease_epoch, active_count, latest_seq, base_commit, updated_at";

fn from_row(r: &SqliteRow) -> Result<BranchLease, sqlx::Error> {
    Ok(BranchLease {
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        holder_node_id: parse_opt("holder_node_id", r.try_get("holder_node_id")?)?,
        lease_epoch: r.try_get("lease_epoch")?,
        active_count: r.try_get("active_count")?,
        latest_seq: r.try_get("latest_seq")?,
        base_commit: r.try_get("base_commit")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<BranchLease>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM branch_leases WHERE project_id = ? AND branch = ?"
    ))
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<BranchLease>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM branch_leases WHERE project_id = ? ORDER BY branch"
    ))
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_held_by(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<Vec<BranchLease>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM branch_leases WHERE holder_node_id = ? ORDER BY project_id, branch"
    ))
    .bind(node_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// Projects of which the node has a branch.
pub async fn projects_on(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<Vec<ProjectId>, sqlx::Error> {
    sqlx::query("SELECT DISTINCT project_id FROM branch_leases WHERE holder_node_id = ?")
        .bind(node_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| parse_col("project_id", &r.try_get::<String, _>("project_id")?))
        .collect()
}

/// The node that has the branch.
pub async fn holder(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<NodeId>, sqlx::Error> {
    let l = get(e, project_id, branch).await?;
    Ok(l.and_then(|l| l.holder_node_id))
}

/// Create the lease row (epoch 1, no holder) if missing.
pub async fn ensure(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch_leases (project_id, branch, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(project_id, branch) DO NOTHING",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

/// Upsert every column.
pub async fn save(e: impl SqliteExecutor<'_>, l: &BranchLease) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO branch_leases ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project_id, branch) DO UPDATE SET holder_node_id = excluded.holder_node_id, \
         lease_epoch = excluded.lease_epoch, active_count = excluded.active_count, \
         latest_seq = excluded.latest_seq, base_commit = excluded.base_commit, \
         updated_at = excluded.updated_at"
    ))
    .bind(l.project_id.to_string())
    .bind(&l.branch)
    .bind(l.holder_node_id.map(|n| n.to_string()))
    .bind(l.lease_epoch)
    .bind(l.active_count)
    .bind(l.latest_seq)
    .bind(&l.base_commit)
    .bind(l.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Recompute `active_count` from `lease_holds`, `branch_locks` and `edit_sessions`.
pub async fn refresh_active_count(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE branch_leases SET active_count = (SELECT COUNT(*) FROM lease_holds h \
         WHERE h.project_id = branch_leases.project_id AND h.branch = branch_leases.branch) \
         + (SELECT COUNT(*) FROM branch_locks l \
         WHERE l.project_id = branch_leases.project_id AND l.branch = branch_leases.branch) \
         + (SELECT COUNT(*) FROM edit_sessions s \
         WHERE s.project_id = branch_leases.project_id AND s.branch = branch_leases.branch), \
         updated_at = ? WHERE project_id = ? AND branch = ?",
    )
    .bind(now)
    .bind(project_id.to_string())
    .bind(branch)
    .execute(e)
    .await?;
    Ok(())
}

/// Take the branch off its node. Whatever nodes still have of it counts no more: work from there
/// arrives as a branch of its own.
pub async fn fence(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE branch_leases SET holder_node_id = NULL, lease_epoch = lease_epoch + 1, \
         updated_at = ? WHERE project_id = ? AND branch = ?",
    )
    .bind(now)
    .bind(project_id.to_string())
    .bind(branch)
    .execute(e)
    .await?;
    Ok(())
}

/// Null holder references to a removed node.
pub async fn clear_holder_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE branch_leases SET holder_node_id = NULL WHERE holder_node_id = ?")
        .bind(node_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// lease_holds (one row per block currently holding a branch lease)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct LeaseHold {
    pub block_id: BlockId,
    pub project_id: ProjectId,
    pub branch: String,
    pub node_id: NodeId,
    pub lease_epoch: i64,
    pub acquired_at: i64,
}

fn hold_from_row(r: &SqliteRow) -> Result<LeaseHold, sqlx::Error> {
    Ok(LeaseHold {
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        node_id: parse_col("node_id", &r.try_get::<String, _>("node_id")?)?,
        lease_epoch: r.try_get("lease_epoch")?,
        acquired_at: r.try_get("acquired_at")?,
    })
}

pub async fn insert_hold(e: impl SqliteExecutor<'_>, h: &LeaseHold) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO lease_holds (block_id, project_id, branch, node_id, lease_epoch, acquired_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(block_id) DO UPDATE SET project_id = excluded.project_id, \
         branch = excluded.branch, node_id = excluded.node_id, lease_epoch = excluded.lease_epoch, \
         acquired_at = excluded.acquired_at",
    )
    .bind(h.block_id.to_string())
    .bind(h.project_id.to_string())
    .bind(&h.branch)
    .bind(h.node_id.to_string())
    .bind(h.lease_epoch)
    .bind(h.acquired_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get_hold(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<LeaseHold>, sqlx::Error> {
    sqlx::query("SELECT * FROM lease_holds WHERE block_id = ?")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(hold_from_row)
        .transpose()
}

/// Returns the removed hold (if any).
pub async fn delete_hold(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<LeaseHold>, sqlx::Error> {
    sqlx::query("DELETE FROM lease_holds WHERE block_id = ? RETURNING *")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(hold_from_row)
        .transpose()
}

/// Every chat using the branch: those on it, and the one that has it open.
pub async fn users_of_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Vec<LeaseHold>, sqlx::Error> {
    sqlx::query(
        "SELECT block_id, project_id, branch, node_id, lease_epoch, acquired_at FROM lease_holds \
         WHERE project_id = ?1 AND branch = ?2 UNION ALL \
         SELECT block_id, project_id, branch, node_id, lease_epoch, acquired_at FROM branch_locks \
         WHERE project_id = ?1 AND branch = ?2 ORDER BY acquired_at",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_all(e)
    .await?
    .iter()
    .map(hold_from_row)
    .collect()
}

pub async fn delete_holds_for_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Vec<LeaseHold>, sqlx::Error> {
    sqlx::query("DELETE FROM lease_holds WHERE project_id = ? AND branch = ? RETURNING *")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_all(e)
        .await?
        .iter()
        .map(hold_from_row)
        .collect()
}

// ---------------------------------------------------------------------------
// branch_locks (a branch opened by a chat that is on another one)
// ---------------------------------------------------------------------------

/// Fails if another chat has it.
pub async fn insert_lock(e: impl SqliteExecutor<'_>, l: &LeaseHold) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch_locks (block_id, project_id, branch, node_id, lease_epoch, acquired_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(l.block_id.to_string())
    .bind(l.project_id.to_string())
    .bind(&l.branch)
    .bind(l.node_id.to_string())
    .bind(l.lease_epoch)
    .bind(l.acquired_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn lock_on(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<LeaseHold>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_locks WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(hold_from_row)
        .transpose()
}

pub async fn locks_of(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Vec<LeaseHold>, sqlx::Error> {
    sqlx::query("SELECT * FROM branch_locks WHERE block_id = ? ORDER BY acquired_at")
        .bind(block_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(hold_from_row)
        .collect()
}

pub async fn delete_lock(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM branch_locks WHERE project_id = ? AND branch = ?")
        .bind(project_id.to_string())
        .bind(branch)
        .execute(e)
        .await?;
    Ok(())
}

/// Returns the removed ones.
pub async fn delete_locks_on_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<Vec<LeaseHold>, sqlx::Error> {
    sqlx::query("DELETE FROM branch_locks WHERE node_id = ? RETURNING *")
        .bind(node_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(hold_from_row)
        .collect()
}

// ---------------------------------------------------------------------------
// lease_queue (FIFO across nodes)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct QueueEntry {
    pub id: i64,
    pub project_id: ProjectId,
    pub branch: String,
    pub block_id: BlockId,
    pub target_node_id: NodeId,
    pub enqueued_at: i64,
}

fn queue_from_row(r: &SqliteRow) -> Result<QueueEntry, sqlx::Error> {
    Ok(QueueEntry {
        id: r.try_get("id")?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        target_node_id: parse_col("target_node_id", &r.try_get::<String, _>("target_node_id")?)?,
        enqueued_at: r.try_get("enqueued_at")?,
    })
}

/// FIFO queue for a branch (oldest first).
pub async fn queue_for_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Vec<QueueEntry>, sqlx::Error> {
    sqlx::query("SELECT * FROM lease_queue WHERE project_id = ? AND branch = ? ORDER BY id")
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_all(e)
        .await?
        .iter()
        .map(queue_from_row)
        .collect()
}

pub async fn queue_entry_for_block(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<Option<QueueEntry>, sqlx::Error> {
    sqlx::query("SELECT * FROM lease_queue WHERE block_id = ? ORDER BY id LIMIT 1")
        .bind(block_id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(queue_from_row)
        .transpose()
}

pub async fn enqueue(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    block_id: BlockId,
    target_node_id: NodeId,
    now: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO lease_queue (project_id, branch, block_id, target_node_id, enqueued_at) \
         VALUES (?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .bind(block_id.to_string())
    .bind(target_node_id.to_string())
    .bind(now)
    .fetch_one(e)
    .await
}

pub async fn dequeue_block(
    e: impl SqliteExecutor<'_>,
    block_id: BlockId,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM lease_queue WHERE block_id = ?")
        .bind(block_id.to_string())
        .execute(e)
        .await?
        .rows_affected())
}

pub async fn dequeue_node(e: impl SqliteExecutor<'_>, node_id: NodeId) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM lease_queue WHERE target_node_id = ?")
            .bind(node_id.to_string())
            .execute(e)
            .await?
            .rows_affected(),
    )
}

// ---------------------------------------------------------------------------
// cas_snapshots
// ---------------------------------------------------------------------------

pub async fn insert_snapshot(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    lease_epoch: i64,
    manifest: &CasManifest,
    created_by_node: Option<NodeId>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO cas_snapshots (project_id, branch, seq, lease_epoch, base_commit, \
         manifest_json, created_by_node, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(project_id.to_string())
    .bind(&manifest.branch)
    .bind(manifest.seq)
    .bind(lease_epoch)
    .bind(&manifest.base_commit)
    .bind(to_json(manifest)?)
    .bind(created_by_node.map(|n| n.to_string()))
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

/// Latest snapshot (highest seq) for a branch.
pub async fn latest_snapshot(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<(CasSnapshotMeta, CasManifest)>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT * FROM cas_snapshots WHERE project_id = ? AND branch = ? ORDER BY seq DESC LIMIT 1",
    )
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?;
    row.map(|r| {
        let meta = CasSnapshotMeta {
            project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
            branch: r.try_get("branch")?,
            seq: r.try_get("seq")?,
            lease_epoch: r.try_get("lease_epoch")?,
            base_commit: r.try_get("base_commit")?,
            created_by_node: parse_opt("created_by_node", r.try_get("created_by_node")?)?,
            created_at: r.try_get("created_at")?,
        };
        let manifest = json_col("manifest_json", &r.try_get::<String, _>("manifest_json")?)?;
        Ok((meta, manifest))
    })
    .transpose()
}

/// The newest snapshot of every branch, without its manifest.
pub async fn latest_snapshots(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<CasSnapshotMeta>, sqlx::Error> {
    // SQLite: with MAX(), the other columns are from the row that has the maximum.
    sqlx::query(
        "SELECT branch, MAX(seq) AS seq, lease_epoch, base_commit, created_by_node, created_at \
         FROM cas_snapshots WHERE project_id = ? GROUP BY branch",
    )
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        Ok(CasSnapshotMeta {
            project_id,
            branch: r.try_get("branch")?,
            seq: r.try_get("seq")?,
            lease_epoch: r.try_get("lease_epoch")?,
            base_commit: r.try_get("base_commit")?,
            created_by_node: parse_opt("created_by_node", r.try_get("created_by_node")?)?,
            created_at: r.try_get("created_at")?,
        })
    })
    .collect()
}

/// Branches whose uncommitted work is only on the Hub, in no folder. It belongs to the commit it
/// was made on, so they must stay there.
pub async fn parked_branches(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT s.branch FROM cas_snapshots s \
         LEFT JOIN branch_leases l ON l.project_id = s.project_id AND l.branch = s.branch \
         WHERE s.project_id = ? AND l.holder_node_id IS NULL \
         AND (json_extract(s.manifest_json, '$.files') <> '{}' \
              OR json_array_length(s.manifest_json, '$.deleted') > 0 \
              OR json_extract(s.manifest_json, '$.unfinished') IS NOT NULL)",
    )
    .bind(project_id.to_string())
    .fetch_all(e)
    .await
}

/// The manifests of all snapshots, as JSON.
pub async fn manifests(e: impl SqliteExecutor<'_>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT manifest_json FROM cas_snapshots")
        .fetch_all(e)
        .await
}

/// Null `created_by_node` references to a removed node.
pub async fn clear_snapshot_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE cas_snapshots SET created_by_node = NULL WHERE created_by_node = ?")
        .bind(node_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn holds_for_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<Vec<LeaseHold>, sqlx::Error> {
    sqlx::query("SELECT * FROM lease_holds WHERE node_id = ? ORDER BY acquired_at")
        .bind(node_id.to_string())
        .fetch_all(e)
        .await?
        .iter()
        .map(hold_from_row)
        .collect()
}

/// Targeted holder update (does not touch `latest_seq`/`base_commit`, which CAS commits
/// write concurrently).
pub async fn set_holder(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
    holder: Option<NodeId>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE branch_leases SET holder_node_id = ?, updated_at = ? WHERE project_id = ? AND branch = ?",
    )
    .bind(holder.map(|h| h.to_string()))
    .bind(now)
    .bind(project_id.to_string())
    .bind(branch)
    .execute(e)
    .await?;
    Ok(())
}
