//! `agent_chats`, `agent_families`, `agent_waits`, `held_reports`: chats that agents start
//! ([`turnout_protocol::agents`], `scheduler/agents.rs`).

use super::{parse_col, parse_opt};
use sqlx::{Row, SqliteExecutor};
use turnout_protocol::{
    ids::{BlockId, ProjectId, SessionEventId},
    model::AgentMessageKind,
};

/// A chat that another chat started.
#[derive(Clone, Debug)]
pub struct AgentChat {
    pub parent: BlockId,
    /// The user's chat at the top of the family.
    pub root: BlockId,
    pub depth: u32,
    pub detached: bool,
    /// Stays a chat that can be written to after its task; `false`: one-shot (never detached).
    pub persistent: bool,
    /// The branch `spawn` made for a one-shot, until Turnout deleted it.
    pub made_branch: Option<String>,
    /// The chat that started it was told that this branch is kept.
    pub told_kept: bool,
    /// What it said with `report` this turn.
    pub report: Option<String>,
}

impl AgentChat {
    /// A one-shot subagent: it does its task, reports and is finished.
    pub fn one_shot(&self) -> bool {
        !self.persistent && !self.detached
    }
}

/// A new row of `agent_chats`.
pub struct Link<'a> {
    pub block: BlockId,
    pub parent: BlockId,
    pub root: BlockId,
    pub depth: u32,
    pub detached: bool,
    pub persistent: bool,
    pub made_branch: Option<&'a str>,
    pub call: &'a str,
    pub now: i64,
}

pub async fn link(e: impl SqliteExecutor<'_>, l: Link<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO agent_chats (block_id, parent, root, depth, detached, persistent, \
         made_branch, spawn_call, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(l.block.to_string())
    .bind(l.parent.to_string())
    .bind(l.root.to_string())
    .bind(l.depth)
    .bind(l.detached)
    .bind(l.persistent || l.detached)
    .bind(l.made_branch)
    .bind(l.call)
    .bind(l.now)
    .execute(e)
    .await?;
    Ok(())
}

/// One-shot subagents whose branch is still there, with their project and that branch. Whether
/// they are finished is the caller's to check.
pub async fn made_branches(
    e: impl SqliteExecutor<'_>,
) -> Result<Vec<(BlockId, ProjectId, String)>, sqlx::Error> {
    sqlx::query(
        "SELECT a.block_id, b.project_id, a.made_branch FROM agent_chats a \
         JOIN blocks b ON b.id = a.block_id \
         WHERE a.made_branch IS NOT NULL AND a.persistent = 0 AND a.detached = 0 \
         AND b.status IN ('completed', 'failed', 'stopped', 'merged') \
         ORDER BY a.created_at, a.block_id",
    )
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        Ok((
            parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
            parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
            r.try_get("made_branch")?,
        ))
    })
    .collect()
}

/// The branch made for `block` is gone: nothing more to do for it.
pub async fn branch_gone(e: impl SqliteExecutor<'_>, block: BlockId) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_chats SET made_branch = NULL WHERE block_id = ?")
        .bind(block.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// `true` the first time: the chat that started `block` is to be told its branch is kept.
pub async fn tell_kept(e: impl SqliteExecutor<'_>, block: BlockId) -> Result<bool, sqlx::Error> {
    let r =
        sqlx::query("UPDATE agent_chats SET told_kept = 1 WHERE block_id = ? AND told_kept = 0")
            .bind(block.to_string())
            .execute(e)
            .await?;
    Ok(r.rows_affected() > 0)
}

/// The chat that `parent` started with this call.
pub async fn by_call(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
    call: &str,
) -> Result<Option<BlockId>, sqlx::Error> {
    let id = sqlx::query_scalar::<_, String>(
        "SELECT block_id FROM agent_chats WHERE parent = ? AND spawn_call = ?",
    )
    .bind(parent.to_string())
    .bind(call)
    .fetch_optional(e)
    .await?;
    parse_opt("block_id", id)
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Option<AgentChat>, sqlx::Error> {
    sqlx::query(
        "SELECT parent, root, depth, detached, persistent, made_branch, told_kept, report \
         FROM agent_chats WHERE block_id = ?",
    )
    .bind(block.to_string())
    .fetch_optional(e)
    .await?
    .map(|r| {
        Ok(AgentChat {
            parent: parse_col("parent", &r.try_get::<String, _>("parent")?)?,
            root: parse_col("root", &r.try_get::<String, _>("root")?)?,
            depth: r.try_get("depth")?,
            detached: r.try_get("detached")?,
            persistent: r.try_get("persistent")?,
            made_branch: r.try_get("made_branch")?,
            told_kept: r.try_get("told_kept")?,
            report: r.try_get("report")?,
        })
    })
    .transpose()
}

pub async fn set_report(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    report: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_chats SET report = ? WHERE block_id = ?")
        .bind(report)
        .bind(block.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// The chats a chat started, oldest first, with whether they are detached.
pub async fn children(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
) -> Result<Vec<(BlockId, bool)>, sqlx::Error> {
    sqlx::query(
        "SELECT block_id, detached FROM agent_chats WHERE parent = ? ORDER BY created_at, block_id",
    )
    .bind(parent.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        Ok((
            parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
            r.try_get("detached")?,
        ))
    })
    .collect()
}

/// Every chat that came from the user's chat `root`, oldest first (not `root` itself).
pub async fn family(
    e: impl SqliteExecutor<'_>,
    root: BlockId,
) -> Result<Vec<BlockId>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT block_id FROM agent_chats WHERE root = ? ORDER BY created_at, block_id",
    )
    .bind(root.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|s| parse_col("block_id", s))
    .collect()
}

/// The user's chat at the top of the family `block` belongs to (itself, if it is one).
pub async fn root_of(e: impl SqliteExecutor<'_>, block: BlockId) -> Result<BlockId, sqlx::Error> {
    let r = sqlx::query_scalar::<_, String>("SELECT root FROM agent_chats WHERE block_id = ?")
        .bind(block.to_string())
        .fetch_optional(e)
        .await?;
    Ok(parse_opt("root", r)?.unwrap_or(block))
}

/// `(agent_turns, paused)`.
pub async fn family_state(
    e: impl SqliteExecutor<'_>,
    root: BlockId,
) -> Result<(u32, bool), sqlx::Error> {
    let r = sqlx::query("SELECT agent_turns, paused FROM agent_families WHERE root = ?")
        .bind(root.to_string())
        .fetch_optional(e)
        .await?;
    Ok(match r {
        Some(r) => (r.try_get("agent_turns")?, r.try_get("paused")?),
        None => (0, false),
    })
}

/// One more turn that an agent started; returns the count.
pub async fn add_turn(e: impl SqliteExecutor<'_>, root: BlockId) -> Result<u32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agent_families (root, agent_turns) VALUES (?, 1) \
         ON CONFLICT(root) DO UPDATE SET agent_turns = agent_turns + 1 RETURNING agent_turns",
    )
    .bind(root.to_string())
    .fetch_one(e)
    .await
}

/// `false`: nothing changed.
pub async fn set_paused(
    e: impl SqliteExecutor<'_>,
    root: BlockId,
    paused: bool,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO agent_families (root, paused) VALUES (?1, ?2) \
         ON CONFLICT(root) DO UPDATE SET paused = ?2 WHERE paused != ?2",
    )
    .bind(root.to_string())
    .bind(paused)
    .execute(e)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// The user wrote in the family, or lets it go on: the count starts again.
pub async fn reset_turns(e: impl SqliteExecutor<'_>, root: BlockId) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_families SET agent_turns = 0 WHERE root = ?")
        .bind(root.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// A `wait` that has not been answered yet.
#[derive(Clone, Debug)]
pub struct Wait {
    pub id: String,
    pub any_of: bool,
    pub children: Vec<BlockId>,
}

/// Replaces what `parent` waited for before.
pub async fn replace_wait(
    db: &sqlx::SqlitePool,
    wait_id: &str,
    parent: BlockId,
    children: &[BlockId],
    any_of: bool,
    now: i64,
) -> Result<(), sqlx::Error> {
    let mut tx = super::begin_write(db).await?;
    sqlx::query("DELETE FROM agent_waits WHERE parent = ?")
        .bind(parent.to_string())
        .execute(&mut *tx)
        .await?;
    for c in children {
        sqlx::query(
            "INSERT INTO agent_waits (wait_id, parent, child, any_of, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(wait_id)
        .bind(parent.to_string())
        .bind(c.to_string())
        .bind(any_of)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

pub async fn open_waits(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
) -> Result<Vec<Wait>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT wait_id, child, any_of FROM agent_waits WHERE parent = ? AND fired_at IS NULL \
         ORDER BY created_at, child",
    )
    .bind(parent.to_string())
    .fetch_all(e)
    .await?;
    let mut waits: Vec<Wait> = Vec::new();
    for r in rows {
        let id: String = r.try_get("wait_id")?;
        let child = parse_col("child", &r.try_get::<String, _>("child")?)?;
        match waits.iter_mut().find(|w| w.id == id) {
            Some(w) => w.children.push(child),
            None => waits.push(Wait {
                id,
                any_of: r.try_get("any_of")?,
                children: vec![child],
            }),
        }
    }
    Ok(waits)
}

pub async fn fire_wait(
    e: impl SqliteExecutor<'_>,
    wait_id: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_waits SET fired_at = ? WHERE wait_id = ? AND fired_at IS NULL")
        .bind(now)
        .bind(wait_id)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn clear_waits(e: impl SqliteExecutor<'_>, parent: BlockId) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM agent_waits WHERE parent = ?")
        .bind(parent.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn hold_report(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
    child: BlockId,
    kind: AgentMessageKind,
    text: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO held_reports (parent, child, kind, text, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(parent, child) DO UPDATE SET kind = ?3, text = ?4, created_at = ?5",
    )
    .bind(parent.to_string())
    .bind(child.to_string())
    .bind(kind.as_str())
    .bind(text)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

/// A report that waits.
#[derive(Clone, Debug)]
pub struct Held {
    pub child: BlockId,
    pub kind: AgentMessageKind,
    pub text: String,
}

/// Reports held for `parent`, oldest first.
pub async fn held(e: impl SqliteExecutor<'_>, parent: BlockId) -> Result<Vec<Held>, sqlx::Error> {
    sqlx::query(
        "SELECT child, kind, text FROM held_reports WHERE parent = ? ORDER BY created_at, child",
    )
    .bind(parent.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(|r| {
        Ok(Held {
            child: parse_col("child", &r.try_get::<String, _>("child")?)?,
            kind: parse_col("kind", &r.try_get::<String, _>("kind")?)?,
            text: r.try_get("text")?,
        })
    })
    .collect()
}

/// Adds `extra` to a report that still waits. `false`: there is none.
pub async fn append_held(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
    child: BlockId,
    extra: &str,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE held_reports SET text = text || ? WHERE parent = ? AND child = ?")
        .bind(extra)
        .bind(parent.to_string())
        .bind(child.to_string())
        .execute(e)
        .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn drop_held(
    e: impl SqliteExecutor<'_>,
    parent: BlockId,
    child: BlockId,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM held_reports WHERE parent = ? AND child = ?")
        .bind(parent.to_string())
        .bind(child.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// The first message of a chat started with `context: fork` brings the parent's conversation.
pub async fn set_fork(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    event: SessionEventId,
    context: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_chats SET fork_event = ?, fork_context = ? WHERE block_id = ?")
        .bind(event.to_string())
        .bind(context)
        .bind(block.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// What goes with message `event` of `block`, if it is the one that brings a conversation.
pub async fn fork_context(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
    event: SessionEventId,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT fork_context FROM agent_chats WHERE block_id = ? AND fork_event = ?")
        .bind(block.to_string())
        .bind(event.to_string())
        .fetch_optional(e)
        .await
        .map(Option::flatten)
}
