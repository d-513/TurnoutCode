//! `agent_commands` (0039): the slash commands an agent offered on a node.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::{
    commands::{AgentCommand, AgentCommands},
    ids::{NodeId, UserId},
    model::HarnessKind,
};

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Result<AgentCommands, sqlx::Error> {
    let harness: String = r.try_get("harness")?;
    let node: String = r.try_get("node_id")?;
    let json: String = r.try_get("commands_json")?;
    Ok(AgentCommands {
        harness: parse_col("harness", &harness)?,
        node_id: Some(parse_col("node_id", &node)?),
        commands: json_col::<Vec<AgentCommand>>("commands_json", &json)?,
        updated_at: r.try_get("updated_at")?,
    })
}

/// `true` if the list is not what was known.
pub async fn set(
    e: &mut sqlx::SqliteConnection,
    node: NodeId,
    harness: HarnessKind,
    commands: &[AgentCommand],
    now: i64,
) -> Result<bool, sqlx::Error> {
    if get(&mut *e, node, harness)
        .await?
        .is_some_and(|c| c.commands == commands)
    {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO agent_commands (node_id, harness, commands_json, updated_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT (node_id, harness) DO UPDATE SET \
         commands_json = excluded.commands_json, updated_at = excluded.updated_at",
    )
    .bind(node.to_string())
    .bind(harness.as_str())
    .bind(to_json(&commands)?)
    .bind(now)
    .execute(e)
    .await?;
    Ok(true)
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    node: NodeId,
    harness: HarnessKind,
) -> Result<Option<AgentCommands>, sqlx::Error> {
    sqlx::query("SELECT * FROM agent_commands WHERE node_id = ? AND harness = ?")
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
) -> Result<Option<AgentCommands>, sqlx::Error> {
    sqlx::query(
        "SELECT c.* FROM agent_commands c JOIN nodes n ON n.id = c.node_id \
         WHERE c.harness = ? AND n.owner_user_id = ? ORDER BY c.updated_at DESC LIMIT 1",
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
) -> Result<Option<AgentCommands>, sqlx::Error> {
    sqlx::query("SELECT * FROM agent_commands WHERE harness = ? ORDER BY updated_at DESC LIMIT 1")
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

    fn cmd(name: &str) -> AgentCommand {
        AgentCommand {
            name: name.into(),
            description: String::new(),
            hint: None,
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
        let h = HarnessKind::ClaudeCode;
        assert!(set(&mut c, a, h, &[cmd("compact")], 1).await.unwrap());
        assert!(!set(&mut c, a, h, &[cmd("compact")], 2).await.unwrap());
        assert!(
            set(&mut c, a, h, &[cmd("compact"), cmd("init")], 3)
                .await
                .unwrap()
        );
        assert!(set(&mut c, b, h, &[cmd("goal")], 4).await.unwrap());
        assert_eq!(get(&mut *c, a, h).await.unwrap().unwrap().commands.len(), 2);
        assert!(get(&mut *c, a, HarnessKind::Codex).await.unwrap().is_none());
        // The latest report, from any node.
        assert_eq!(latest(&mut *c, h).await.unwrap().unwrap().node_id, Some(b));
    }
}
