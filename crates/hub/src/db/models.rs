//! `agent_models` (0041): the models an agent offered on a node.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::{
    ids::{NodeId, UserId},
    model::HarnessKind,
    models::{AgentModel, AgentModels},
};

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Result<AgentModels, sqlx::Error> {
    let harness: String = r.try_get("harness")?;
    let node: String = r.try_get("node_id")?;
    let json: String = r.try_get("models_json")?;
    Ok(AgentModels {
        harness: parse_col("harness", &harness)?,
        node_id: Some(parse_col("node_id", &node)?),
        models: json_col::<Vec<AgentModel>>("models_json", &json)?,
        updated_at: r.try_get("updated_at")?,
    })
}

/// `true` if the list is not what was known.
pub async fn set(
    e: &mut sqlx::SqliteConnection,
    node: NodeId,
    harness: HarnessKind,
    models: &[AgentModel],
    now: i64,
) -> Result<bool, sqlx::Error> {
    if get(&mut *e, node, harness)
        .await?
        .is_some_and(|c| c.models == models)
    {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO agent_models (node_id, harness, models_json, updated_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT (node_id, harness) DO UPDATE SET \
         models_json = excluded.models_json, updated_at = excluded.updated_at",
    )
    .bind(node.to_string())
    .bind(harness.as_str())
    .bind(to_json(&models)?)
    .bind(now)
    .execute(e)
    .await?;
    Ok(true)
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    node: NodeId,
    harness: HarnessKind,
) -> Result<Option<AgentModels>, sqlx::Error> {
    sqlx::query("SELECT * FROM agent_models WHERE node_id = ? AND harness = ?")
        .bind(node.to_string())
        .bind(harness.as_str())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

/// From whichever node of `owner` reported last.
pub async fn latest_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    harness: HarnessKind,
) -> Result<Option<AgentModels>, sqlx::Error> {
    sqlx::query(
        "SELECT m.* FROM agent_models m JOIN nodes n ON n.id = m.node_id \
         WHERE m.harness = ? AND n.owner_user_id = ? ORDER BY m.updated_at DESC LIMIT 1",
    )
    .bind(harness.as_str())
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

/// From whichever node reported last.
pub async fn latest(
    e: impl SqliteExecutor<'_>,
    harness: HarnessKind,
) -> Result<Option<AgentModels>, sqlx::Error> {
    sqlx::query("SELECT * FROM agent_models WHERE harness = ? ORDER BY updated_at DESC LIMIT 1")
        .bind(harness.as_str())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_pool;

    fn model(id: &str) -> AgentModel {
        AgentModel {
            id: id.into(),
            name: id.into(),
            description: None,
        }
    }

    #[tokio::test]
    async fn kept_per_node_and_agent_and_only_news_counts() {
        let pool = test_pool().await;
        let (a, b) = (NodeId::new(), NodeId::new());
        for (id, name) in [(a, "a"), (b, "b")] {
            sqlx::query("INSERT INTO nodes (id, name, isolation_tier, status, capabilities_json, last_seen_at) VALUES (?, ?, 'host', 'online', '{}', 0)")
                .bind(id.to_string())
                .bind(name)
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut c = pool.acquire().await.unwrap();
        let h = HarnessKind::Codex;
        assert!(set(&mut c, a, h, &[model("x")], 1).await.unwrap());
        assert!(!set(&mut c, a, h, &[model("x")], 2).await.unwrap());
        assert!(
            set(&mut c, a, h, &[model("x"), model("y")], 3)
                .await
                .unwrap()
        );
        assert!(set(&mut c, b, h, &[model("z")], 4).await.unwrap());
        assert_eq!(get(&mut *c, a, h).await.unwrap().unwrap().models.len(), 2);
        assert!(
            get(&mut *c, a, HarnessKind::ClaudeCode)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(latest(&mut *c, h).await.unwrap().unwrap().node_id, Some(b));
    }
}
