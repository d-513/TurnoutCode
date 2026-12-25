//! `nodes` table (node tree via `parent_node_id`, scoped per user via `owner_user_id`).

use super::{json_col, parse_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{NodeId, ProjectId, UserId},
    model::{Node, NodeStatus},
};

const COLS: &str = "id, parent_node_id, name, endpoint_id, isolation_tier, capabilities_json, \
                    sandbox_backend, provider_instance, project_id, status, last_seen_at";

fn from_row(r: &SqliteRow) -> Result<Node, sqlx::Error> {
    Ok(Node {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        parent_node_id: parse_opt("parent_node_id", r.try_get("parent_node_id")?)?,
        name: r.try_get("name")?,
        endpoint_id: r.try_get("endpoint_id")?,
        isolation_tier: parse_col("isolation_tier", &r.try_get::<String, _>("isolation_tier")?)?,
        capabilities: json_col(
            "capabilities_json",
            &r.try_get::<String, _>("capabilities_json")?,
        )?,
        sandbox_backend: r.try_get("sandbox_backend")?,
        provider_instance: r.try_get("provider_instance")?,
        project_id: parse_opt("project_id", r.try_get("project_id")?)?,
        status: parse_col("status", &r.try_get::<String, _>("status")?)?,
        last_seen_at: r.try_get("last_seen_at")?,
    })
}

/// Insert or overwrite a node row, preserving `owner_user_id` if `owner` is `None`.
pub async fn upsert(
    e: impl SqliteExecutor<'_>,
    owner: Option<UserId>,
    n: &Node,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO nodes (id, owner_user_id, parent_node_id, name, endpoint_id, isolation_tier, \
         capabilities_json, sandbox_backend, provider_instance, project_id, status, last_seen_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET \
         owner_user_id = COALESCE(excluded.owner_user_id, nodes.owner_user_id), \
         parent_node_id = excluded.parent_node_id, \
         name = excluded.name, endpoint_id = excluded.endpoint_id, \
         isolation_tier = excluded.isolation_tier, capabilities_json = excluded.capabilities_json, \
         sandbox_backend = excluded.sandbox_backend, \
         provider_instance = excluded.provider_instance, project_id = excluded.project_id, \
         status = excluded.status, last_seen_at = excluded.last_seen_at",
    )
    .bind(n.id.to_string())
    .bind(owner.map(|u| u.to_string()))
    .bind(n.parent_node_id.map(|p| p.to_string()))
    .bind(&n.name)
    .bind(&n.endpoint_id)
    .bind(n.isolation_tier.as_str())
    .bind(to_json(&n.capabilities)?)
    .bind(&n.sandbox_backend)
    .bind(&n.provider_instance)
    .bind(n.project_id.map(|p| p.to_string()))
    .bind(n.status.as_str())
    .bind(n.last_seen_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(e: impl SqliteExecutor<'_>, id: NodeId) -> Result<Option<Node>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM nodes WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn get_owned(
    e: impl SqliteExecutor<'_>,
    id: NodeId,
    owner: UserId,
) -> Result<Option<Node>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM nodes WHERE id = ? AND owner_user_id = ?"
    ))
    .bind(id.to_string())
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn owner_of(
    e: impl SqliteExecutor<'_>,
    id: NodeId,
) -> Result<Option<UserId>, sqlx::Error> {
    let raw: Option<Option<String>> =
        sqlx::query_scalar("SELECT owner_user_id FROM nodes WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(e)
            .await?;
    parse_opt("owner_user_id", raw.flatten())
}

pub async fn get_by_endpoint(
    e: impl SqliteExecutor<'_>,
    endpoint_id: &str,
) -> Result<Option<Node>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM nodes WHERE endpoint_id = ?"))
        .bind(endpoint_id)
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<Node>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM nodes ORDER BY COALESCE(parent_node_id, id), parent_node_id IS NOT NULL, id"
    ))
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<Node>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM nodes WHERE owner_user_id = ? \
         ORDER BY COALESCE(parent_node_id, id), parent_node_id IS NOT NULL, id"
    ))
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_by_status(
    e: impl SqliteExecutor<'_>,
    status: NodeStatus,
) -> Result<Vec<Node>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM nodes WHERE status = ? ORDER BY id"
    ))
    .bind(status.as_str())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_by_status_with_owner(
    e: impl SqliteExecutor<'_>,
    status: NodeStatus,
) -> Result<Vec<(Node, Option<UserId>)>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, owner_user_id FROM nodes WHERE status = ? ORDER BY id"
    ))
    .bind(status.as_str())
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        let n = from_row(r)?;
        let owner = parse_opt("owner_user_id", r.try_get("owner_user_id")?)?;
        Ok((n, owner))
    })
    .collect()
}

pub async fn set_status(
    e: impl SqliteExecutor<'_>,
    id: NodeId,
    status: NodeStatus,
    now: i64,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("UPDATE nodes SET status = ?, last_seen_at = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(now)
            .bind(id.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}

pub async fn touch(e: impl SqliteExecutor<'_>, id: NodeId, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE nodes SET last_seen_at = ? WHERE id = ?")
        .bind(now)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn set_provider_instance(
    e: impl SqliteExecutor<'_>,
    id: NodeId,
    provider_instance: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE nodes SET provider_instance = ? WHERE id = ?")
        .bind(provider_instance)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Release an iroh `EndpointId` held by another node row (machine re-joined with a new
/// token), so the UNIQUE constraint does not reject the new node.
pub async fn clear_endpoint_except(
    e: impl SqliteExecutor<'_>,
    endpoint_id: &str,
    keep: NodeId,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE nodes SET endpoint_id = NULL, status = 'offline' WHERE endpoint_id = ? AND id != ?",
    )
    .bind(endpoint_id)
    .bind(keep.to_string())
    .execute(e)
    .await?;
    Ok(())
}

/// Mark `online` nodes whose last heartbeat is older than `cutoff` as `offline`.
/// Returns affected node ids.
pub async fn expire_stale(
    e: impl SqliteExecutor<'_>,
    cutoff: i64,
) -> Result<Vec<NodeId>, sqlx::Error> {
    sqlx::query("UPDATE nodes SET status = 'offline' WHERE status = 'online' AND last_seen_at < ? RETURNING id")
        .bind(cutoff)
        .fetch_all(e)
        .await?
        .iter()
        .map(|r| parse_col("id", &r.try_get::<String, _>("id")?))
        .collect()
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: NodeId) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM nodes WHERE id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Sandboxes made by a backend that still exist.
pub async fn count_for_backend(
    e: impl SqliteExecutor<'_>,
    backend: &str,
) -> Result<u32, sqlx::Error> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM nodes WHERE sandbox_backend = ?")
        .bind(backend)
        .fetch_one(e)
        .await?;
    Ok(n as u32)
}

/// Non-destroying sandboxes of one project on one backend, oldest first.
pub async fn list_for_project_backend(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    backend: &str,
) -> Result<Vec<Node>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM nodes WHERE isolation_tier = 'sandboxed' \
         AND project_id = ? AND sandbox_backend = ? AND status != 'destroying' ORDER BY id"
    ))
    .bind(project_id.to_string())
    .bind(backend)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}
