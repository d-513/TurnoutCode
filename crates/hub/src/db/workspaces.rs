//! `workspaces`: (node, project, branch) -> path + deterministic port slot.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{NodeId, ProjectId},
    model::Workspace,
};

const COLS: &str = "node_id, project_id, branch, path, slot_id, kind, updated_at";

fn from_row(r: &SqliteRow) -> Result<Workspace, sqlx::Error> {
    Ok(Workspace {
        node_id: parse_col("node_id", &r.try_get::<String, _>("node_id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        path: r.try_get("path")?,
        slot_id: r.try_get("slot_id")?,
        kind: parse_col("kind", &r.try_get::<String, _>("kind")?)?,
        updated_at: r.try_get("updated_at")?,
    })
}

/// Insert or update. A different branch already holding `slot_id` on the node is an error
/// (UNIQUE (node_id, slot_id)); callers allocate with [`next_free_slot`].
pub async fn upsert(e: impl SqliteExecutor<'_>, w: &Workspace) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO workspaces (node_id, project_id, branch, path, slot_id, kind, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(node_id, project_id, branch) DO UPDATE SET path = excluded.path, \
         slot_id = excluded.slot_id, kind = excluded.kind, updated_at = excluded.updated_at",
    )
    .bind(w.node_id.to_string())
    .bind(w.project_id.to_string())
    .bind(&w.branch)
    .bind(&w.path)
    .bind(w.slot_id)
    .bind(w.kind.as_str())
    .bind(w.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<Workspace>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM workspaces WHERE node_id = ? AND project_id = ? AND branch = ?"
    ))
    .bind(node_id.to_string())
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// Most recently updated workspace for a branch on any node.
pub async fn latest_for_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Option<Workspace>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM workspaces WHERE project_id = ? AND branch = ? \
         ORDER BY updated_at DESC LIMIT 1"
    ))
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn list_for_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<Vec<Workspace>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM workspaces WHERE node_id = ? ORDER BY slot_id"
    ))
    .bind(node_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<Workspace>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM workspaces WHERE project_id = ? ORDER BY branch"
    ))
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// Smallest slot >= 1 not used by any workspace on `node_id`.
pub async fn next_free_slot(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<i64, sqlx::Error> {
    let used: Vec<i64> =
        sqlx::query_scalar("SELECT slot_id FROM workspaces WHERE node_id = ? ORDER BY slot_id")
            .bind(node_id.to_string())
            .fetch_all(e)
            .await?;
    let mut slot = 1;
    for s in used {
        if s == slot {
            slot += 1;
        } else if s > slot {
            break;
        }
    }
    Ok(slot)
}

/// Remove a workspace row that conflicts with `(node_id, slot_id)` but belongs to another
/// branch (the daemon is authoritative about its local slots).
pub async fn delete_slot_conflict(
    e: impl SqliteExecutor<'_>,
    w: &Workspace,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM workspaces WHERE node_id = ? AND slot_id = ? \
         AND NOT (project_id = ? AND branch = ?)",
    )
    .bind(w.node_id.to_string())
    .bind(w.slot_id)
    .bind(w.project_id.to_string())
    .bind(&w.branch)
    .execute(e)
    .await?;
    Ok(())
}
