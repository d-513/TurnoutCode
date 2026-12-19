//! `app_nodes` (0042): the node last chosen for a branch's applications.

use sqlx::SqliteExecutor;
use turnout_protocol::ids::{NodeId, ProjectId};

pub async fn node(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
) -> Result<Option<NodeId>, sqlx::Error> {
    let id: Option<String> =
        sqlx::query_scalar("SELECT node_id FROM app_nodes WHERE project_id = ? AND branch = ?")
            .bind(p.to_string())
            .bind(branch)
            .fetch_optional(e)
            .await?;
    Ok(id.and_then(|i| i.parse().ok()))
}

pub async fn set_node(
    e: impl SqliteExecutor<'_>,
    p: ProjectId,
    branch: &str,
    node: NodeId,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO app_nodes (project_id, branch, node_id, updated_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT(project_id, branch) DO UPDATE SET node_id = excluded.node_id, \
         updated_at = excluded.updated_at",
    )
    .bind(p.to_string())
    .bind(branch)
    .bind(node.to_string())
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn remembers_one_node_per_branch() {
        let pool = db::test_pool().await;
        let (p, a, b) = (ProjectId::new(), NodeId::new(), NodeId::new());
        sqlx::query(
            "INSERT INTO projects (id, name, bare_repo_path, created_at) VALUES (?, 'p', 'x', 0)",
        )
        .bind(p.to_string())
        .execute(&pool)
        .await
        .unwrap();
        for (id, name) in [(a, "a"), (b, "b")] {
            sqlx::query("INSERT INTO nodes (id, name, isolation_tier, status, capabilities_json, last_seen_at) VALUES (?, ?, 'host', 'online', '{}', 0)")
                .bind(id.to_string())
                .bind(name)
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(node(&pool, p, "main").await.unwrap(), None);
        set_node(&pool, p, "main", a, 1).await.unwrap();
        set_node(&pool, p, "main", b, 2).await.unwrap();
        set_node(&pool, p, "dev", a, 3).await.unwrap();
        assert_eq!(node(&pool, p, "main").await.unwrap(), Some(b));
        assert_eq!(node(&pool, p, "dev").await.unwrap(), Some(a));
    }
}
