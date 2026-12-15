//! A branch renamed in a folder (`scheduler/collab.rs::rename_branch`): every row that names it.

use sqlx::SqliteConnection;
use turnout_protocol::{ids::ProjectId, now_ms};

/// `(table, column)` of everything that names a branch of a project. Pull requests are not
/// among them: they belong to the branch name on the Git host.
const NAMED: &[(&str, &str)] = &[
    ("blocks", "branch"),
    ("blocks", "parent_branch"),
    ("project_branches", "branch"),
    ("project_branches", "parent_branch"),
    ("branch_leases", "branch"),
    ("lease_holds", "branch"),
    ("lease_queue", "branch"),
    ("branch_locks", "branch"),
    ("cas_snapshots", "branch"),
    ("workspaces", "branch"),
    ("branch_merges", "head"),
    ("branch_merges", "base"),
    ("folder_removals", "branch"),
];

/// Call `from` `to` everywhere. A branch that came from origin gets a row of its own, since
/// origin doesn't know the new name.
pub async fn rename_branch(
    tx: &mut SqliteConnection,
    p: ProjectId,
    from: &str,
    to: &str,
    parent: &str,
) -> Result<(), sqlx::Error> {
    for (table, column) in NAMED {
        let sql = format!("UPDATE {table} SET {column} = ? WHERE project_id = ? AND {column} = ?");
        sqlx::query(&sql)
            .bind(to)
            .bind(p.to_string())
            .bind(from)
            .execute(&mut *tx)
            .await?;
    }
    for column in ["head", "base"] {
        let sql = format!(
            "UPDATE merge_requests SET {column} = ? WHERE {column} = ? \
             AND block_id IN (SELECT id FROM blocks WHERE project_id = ?)"
        );
        sqlx::query(&sql)
            .bind(to)
            .bind(from)
            .bind(p.to_string())
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO project_branches (project_id, branch, parent_branch, created_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(p.to_string())
    .bind(to)
    .bind(parent)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    Ok(())
}
