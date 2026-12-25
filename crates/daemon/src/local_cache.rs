//! `<state_dir>/local_cache.db` + outbox (offline mode, blueprint §6). OWNER: W4.
//! Use runtime-checked `sqlx::query` / `query_as` (NOT the `query!` macros: `DATABASE_URL`
//! points at the Hub schema).
//!
//! * `meta`: singleton key/value (`node_id`, `hub_endpoint_id`, `last_connected_at`, ...).
//! * `outbox`: operations to deliver to the Hub, idempotent by `op_id`. Every
//!   [`DaemonEvent`] (except heartbeats) is enqueued here first and drained by the
//!   `hub_client` writer, which marks rows acked once they are on the wire. On reconnect,
//!   pending rows are replayed in insertion order.
//! * `cached_session_events`, `local_leases`, `local_workspaces`: state needed to keep
//!   working offline and to reconcile on reconnect.
//! * `agent_sessions`, `agent_prompts`, `agent_told`: what agents remember of their chats (`runner/memory.rs`).

use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::path::Path;
use std::str::FromStr;
use turnout_protocol::{
    cas::BlobHash,
    dashboards::{DashboardNote, DashboardPost},
    ids::{BlockId, NodeId, OpId, ProjectId, SessionEventId},
    model::{Block, HarnessKind, SessionEvent, WorkspaceKind},
    now_ms,
    rpc::{DaemonEvent, Turn},
};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/daemon");

/// Open (create + migrate) the local cache DB.
/// `cached_blocks.status` while an agent works. Not a `BlockStatus`: rows written by older
/// versions hold those, and they say nothing about whether the agent was still working.
const ACTIVE: &str = "active";

pub async fn open(path: &Path) -> anyhow::Result<SqlitePool> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        // WAL syncs at checkpoints only (safe against corruption). Syncing every commit held
        // the write lock through each fsync: with the disk busy (builds), other connections gave
        // up after sqlx's 5 s with `database is locked`.
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}

/// Outbox `kind` for a serialized [`DaemonEvent`] (sent as `DaemonToHub::Notify`).
pub const OUTBOX_EVENT: &str = "event";

pub mod meta_keys {
    pub const NODE_ID: &str = "node_id";
    pub const PARENT_NODE_ID: &str = "parent_node_id";
    pub const HUB_ENDPOINT_ID: &str = "hub_endpoint_id";
    pub const LAST_CONNECTED_AT: &str = "last_connected_at";
    pub const JOINED: &str = "joined";
}

/// A pending outbox row.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboxEntry {
    pub id: i64,
    pub op_id: OpId,
    pub kind: String,
    pub payload_json: String,
    pub attempts: i64,
    pub created_at: i64,
}

impl OutboxEntry {
    /// Decode an [`OUTBOX_EVENT`] payload.
    pub fn event(&self) -> anyhow::Result<DaemonEvent> {
        Ok(serde_json::from_str(&self.payload_json)?)
    }
}

/// A post to a dashboard that the Hub hasn't answered yet.
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingPost {
    pub id: i64,
    /// Its project (empty if not known) and name.
    pub dashboard: (String, String),
    pub post: DashboardPost,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalLease {
    pub project_id: ProjectId,
    pub branch: String,
    pub lease_epoch: i64,
    pub base_epoch: i64,
    pub base_seq: i64,
    pub latest_seq: i64,
    pub base_commit: Option<String>,
    pub offline: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalWorkspace {
    pub project_id: ProjectId,
    pub branch: String,
    pub path: String,
    pub kind: WorkspaceKind,
}

/// A chat's port block (`port_blocks`, see `runner/ports.rs`).
#[derive(Clone, Debug, PartialEq)]
pub struct PortBlock {
    pub block_id: BlockId,
    pub start: u16,
    /// Still the chat's. Else it is free, kept so that the chat gets it back if nobody took it.
    pub held: bool,
    pub updated_at: i64,
}

/// A point in a conversation, as named by the agent in one of its sessions.
#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    pub session: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentSession {
    pub id: String,
    /// Where its conversation ends, if the agent has said so.
    pub end: Option<Cursor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentPrompt {
    pub event_id: SessionEventId,
    pub before: Option<Cursor>,
}

/// Typed wrapper over the local cache pool. Cheap to clone.
#[derive(Clone, Debug)]
pub struct LocalCache {
    pool: SqlitePool,
}

fn now() -> i64 {
    now_ms()
}

impl LocalCache {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            pool: open(path).await?,
        })
    }

    /// In-memory cache (tests). Shared cache + a spare connection: cancelling a query makes
    /// the pool drop its connection, and a private `:memory:` database would vanish with it.
    pub async fn in_memory() -> anyhow::Result<Self> {
        let url = format!(
            "sqlite:file:{}?mode=memory&cache=shared",
            uuid::Uuid::now_v7()
        );
        let opts = SqliteConnectOptions::from_str(&url)?.foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .min_connections(2)
            .max_connections(2)
            .connect_with(opts)
            .await?;
        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    // ---------------------------------------------------------------- meta

    pub async fn meta_get(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(sqlx::query("SELECT value FROM meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?
            .map(|r| r.get::<String, _>(0)))
    }

    pub async fn meta_set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn meta_delete(&self, key: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM meta WHERE key = ?")
            .bind(key)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Entries whose key starts with `prefix`.
    pub async fn meta_like(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        Ok(
            sqlx::query("SELECT key, value FROM meta WHERE substr(key, 1, length(?1)) = ?1")
                .bind(prefix)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect(),
        )
    }

    pub async fn meta_delete_like(&self, prefix: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM meta WHERE substr(key, 1, length(?1)) = ?1")
            .bind(prefix)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------- artifacts

    /// What this node last had from the Hub of a project's artifacts: path → hash.
    pub async fn artifacts_known(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<std::collections::BTreeMap<String, BlobHash>> {
        sqlx::query("SELECT path, hash FROM artifacts WHERE project_id = ?")
            .bind(project_id.to_string())
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|r| Ok((r.get(0), r.get::<String, _>(1).parse()?)))
            .collect()
    }

    /// `None`: it has nothing there.
    pub async fn set_artifact_known(
        &self,
        project_id: ProjectId,
        path: &str,
        hash: Option<&BlobHash>,
    ) -> anyhow::Result<()> {
        let q = match hash {
            Some(h) => sqlx::query(
                "INSERT INTO artifacts (project_id, path, hash) VALUES (?, ?, ?) \
                 ON CONFLICT (project_id, path) DO UPDATE SET hash = excluded.hash",
            )
            .bind(project_id.to_string())
            .bind(path)
            .bind(h.to_string()),
            None => sqlx::query("DELETE FROM artifacts WHERE project_id = ? AND path = ?")
                .bind(project_id.to_string())
                .bind(path),
        };
        q.execute(&self.pool).await?;
        Ok(())
    }

    pub async fn node_id(&self) -> anyhow::Result<Option<NodeId>> {
        Ok(self
            .meta_get(meta_keys::NODE_ID)
            .await?
            .and_then(|s| s.parse().ok()))
    }

    pub async fn set_node_id(&self, id: NodeId) -> anyhow::Result<()> {
        self.meta_set(meta_keys::NODE_ID, &id.to_string()).await
    }

    // ---------------------------------------------------------------- outbox

    /// Enqueue an operation. Idempotent by `op_id` (re-enqueue is a no-op).
    /// Returns `true` if a new row was inserted.
    pub async fn outbox_enqueue(
        &self,
        op_id: OpId,
        kind: &str,
        payload_json: &str,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "INSERT INTO outbox (op_id, kind, payload_json, created_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(op_id) DO NOTHING",
        )
        .bind(op_id.to_string())
        .bind(kind)
        .bind(payload_json)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Enqueue a [`DaemonEvent`] under a fresh `op_id`.
    pub async fn outbox_enqueue_event(&self, ev: &DaemonEvent) -> anyhow::Result<OpId> {
        let op_id = OpId::new();
        self.outbox_enqueue(op_id, OUTBOX_EVENT, &serde_json::to_string(ev)?)
            .await?;
        Ok(op_id)
    }

    /// Unsent rows in insertion order (the replay order).
    pub async fn outbox_pending(&self, limit: i64) -> anyhow::Result<Vec<OutboxEntry>> {
        let rows = sqlx::query(
            "SELECT id, op_id, kind, payload_json, attempts, created_at FROM outbox \
             WHERE sent_at IS NULL ORDER BY id LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(OutboxEntry {
                    id: r.get(0),
                    op_id: r.get::<String, _>(1).parse()?,
                    kind: r.get(2),
                    payload_json: r.get(3),
                    attempts: r.get(4),
                    created_at: r.get(5),
                })
            })
            .collect()
    }

    pub async fn outbox_pending_count(&self) -> anyhow::Result<i64> {
        Ok(
            sqlx::query("SELECT COUNT(*) FROM outbox WHERE sent_at IS NULL")
                .fetch_one(&self.pool)
                .await?
                .get(0),
        )
    }

    /// Record a delivery attempt (before writing it to the wire).
    pub async fn outbox_attempt(&self, id: i64) -> anyhow::Result<()> {
        sqlx::query("UPDATE outbox SET attempts = attempts + 1 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Mark delivered. Acked rows are never replayed.
    pub async fn outbox_mark_acked(&self, id: i64) -> anyhow::Result<()> {
        sqlx::query("UPDATE outbox SET sent_at = ? WHERE id = ? AND sent_at IS NULL")
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete acked rows older than `older_than_ms` (housekeeping).
    pub async fn outbox_prune(&self, older_than_ms: i64) -> anyhow::Result<u64> {
        Ok(
            sqlx::query("DELETE FROM outbox WHERE sent_at IS NOT NULL AND sent_at < ?")
                .bind(now() - older_than_ms)
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }

    // ---------------------------------------------------------------- session events

    /// Cache a session event (idempotent by `id`).
    pub async fn cache_session_event(&self, ev: &SessionEvent) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO cached_session_events \
             (id, block_id, seq, event_type, payload_json, created_at, turn) \
             VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(ev.id.to_string())
        .bind(ev.block_id.to_string())
        .bind(ev.seq)
        .bind(ev.event_type.as_str())
        .bind(serde_json::to_string(&ev.payload)?)
        .bind(ev.created_at)
        .bind(ev.turn.map(|t| t.to_string()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The user's messages the Hub sent with a `StartBlock`, so the conversation can be read
    /// here while the Hub can't be reached. They take the seq of the event before them.
    pub async fn cache_prompts(
        &self,
        block_id: BlockId,
        prompts: &[turnout_protocol::rpc::UserMessage],
        step: Option<turnout_protocol::model::StepKind>,
    ) -> anyhow::Result<()> {
        let seq = self.max_event_seq(block_id).await?;
        let last = prompts.len().saturating_sub(1);
        for (i, p) in prompts.iter().enumerate() {
            let payload = turnout_protocol::model::SessionPayload::UserPrompt {
                text: p.said.clone().unwrap_or_else(|| p.text.clone()),
                attachments: p.attachments.clone(),
                step: if i == last { step } else { None },
            };
            self.cache_session_event(&SessionEvent {
                id: p.event_id,
                block_id,
                seq,
                event_type: payload.event_type(),
                payload,
                turn: Some(p.event_id),
                created_at: now_ms(),
            })
            .await?;
        }
        Ok(())
    }

    /// What this node has of a chat's conversation, in the order it was written down here.
    pub async fn cached_events(&self, block_id: BlockId) -> anyhow::Result<Vec<SessionEvent>> {
        let rows = sqlx::query(
            "SELECT id, seq, payload_json, created_at, turn FROM cached_session_events \
             WHERE block_id = ? ORDER BY seq, event_type = 'user_prompt', rowid",
        )
        .bind(block_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            // A payload an older version wrote that this one can't read is left out.
            let Ok(payload) = serde_json::from_str::<turnout_protocol::model::SessionPayload>(
                &r.get::<String, _>(2),
            ) else {
                continue;
            };
            out.push(SessionEvent {
                id: r.get::<String, _>(0).parse()?,
                block_id,
                seq: r.get(1),
                event_type: payload.event_type(),
                payload,
                turn: r
                    .get::<Option<String>, _>(4)
                    .map(|t| t.parse())
                    .transpose()?,
                created_at: r.get(3),
            });
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- projects

    /// Remember a project this node works on (the desktop app lists it while the Hub is away).
    pub async fn cache_project(&self, p: &turnout_protocol::model::Project) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO cached_projects (id, body_json, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET body_json = excluded.body_json, \
               updated_at = excluded.updated_at",
        )
        .bind(p.id.to_string())
        .bind(serde_json::to_string(p)?)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn cached_projects(&self) -> anyhow::Result<Vec<turnout_protocol::model::Project>> {
        Ok(sqlx::query("SELECT body_json FROM cached_projects")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .filter_map(|r| serde_json::from_str(&r.get::<String, _>(0)).ok())
            .collect())
    }

    /// Every chat this node ran, as it last knew them.
    pub async fn cached_blocks(&self) -> anyhow::Result<Vec<Block>> {
        Ok(sqlx::query("SELECT body_json FROM cached_blocks")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .filter_map(|r| serde_json::from_str(&r.get::<String, _>(0)).ok())
            .collect())
    }

    /// Highest cached `seq` for a block (0 if none).
    pub async fn max_event_seq(&self, block_id: BlockId) -> anyhow::Result<i64> {
        Ok(sqlx::query(
            "SELECT COALESCE(MAX(seq), 0) FROM cached_session_events WHERE block_id = ?",
        )
        .bind(block_id.to_string())
        .fetch_one(&self.pool)
        .await?
        .get(0))
    }

    // ---------------------------------------------------------------- agents' memory

    /// The session an agent has in a chat, if it can be resumed.
    pub async fn agent_session(
        &self,
        block: BlockId,
        harness: HarnessKind,
    ) -> anyhow::Result<Option<AgentSession>> {
        let row = sqlx::query(
            "SELECT session_id, cursor_session, cursor FROM agent_sessions \
             WHERE block_id = ? AND harness = ?",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| AgentSession {
            id: r.get(0),
            end: row_to_cursor(&r),
        }))
    }

    pub async fn remember_agent(
        &self,
        block: BlockId,
        harness: HarnessKind,
        s: &AgentSession,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO agent_sessions (block_id, harness, session_id, cursor_session, cursor) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(block_id, harness) DO UPDATE SET \
               session_id = excluded.session_id, cursor_session = excluded.cursor_session, \
               cursor = excluded.cursor",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .bind(&s.id)
        .bind(s.end.as_ref().map(|c| &c.session))
        .bind(s.end.as_ref().map(|c| &c.id))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_agent_end(
        &self,
        block: BlockId,
        harness: HarnessKind,
        end: Option<&Cursor>,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE agent_sessions SET cursor_session = ?, cursor = ? \
             WHERE block_id = ? AND harness = ?",
        )
        .bind(end.map(|c| &c.session))
        .bind(end.map(|c| &c.id))
        .bind(block.to_string())
        .bind(harness.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The user's messages that the agent's session has been given, oldest first.
    pub async fn agent_prompts(
        &self,
        block: BlockId,
        harness: HarnessKind,
    ) -> anyhow::Result<Vec<AgentPrompt>> {
        sqlx::query(
            "SELECT event_id, cursor_session, cursor FROM agent_prompts \
             WHERE block_id = ? AND harness = ? ORDER BY id",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|r| {
            Ok(AgentPrompt {
                event_id: r.get::<String, _>(0).parse()?,
                before: row_to_cursor(r),
            })
        })
        .collect()
    }

    /// Nothing happens if it has been given this one before.
    pub async fn add_agent_prompt(
        &self,
        block: BlockId,
        harness: HarnessKind,
        event: SessionEventId,
        before: Option<&Cursor>,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO agent_prompts (block_id, harness, event_id, cursor_session, cursor) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .bind(event.to_string())
        .bind(before.map(|c| &c.session))
        .bind(before.map(|c| &c.id))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_before_prompt(
        &self,
        block: BlockId,
        harness: HarnessKind,
        event: SessionEventId,
        before: &Cursor,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE agent_prompts SET cursor_session = ?, cursor = ? \
             WHERE block_id = ? AND harness = ? AND event_id = ? AND cursor IS NULL",
        )
        .bind(&before.session)
        .bind(&before.id)
        .bind(block.to_string())
        .bind(harness.as_str())
        .bind(event.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forget that message and those after it.
    pub async fn forget_prompts_from(
        &self,
        block: BlockId,
        harness: HarnessKind,
        event: SessionEventId,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "DELETE FROM agent_prompts WHERE block_id = ?1 AND harness = ?2 AND id >= \
             (SELECT id FROM agent_prompts WHERE block_id = ?1 AND harness = ?2 AND event_id = ?3)",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .bind(event.to_string())
        .execute(&self.pool)
        .await?;
        // A session forked at an earlier point may not have been told what the later one was.
        self.forget_told(block, harness).await
    }

    /// The dashboards the agent's session was last told about, in the order they were told.
    pub async fn told_dashboards(
        &self,
        block: BlockId,
        harness: HarnessKind,
    ) -> anyhow::Result<Vec<DashboardNote>> {
        let json: Option<String> = sqlx::query_scalar(
            "SELECT dashboards FROM agent_told WHERE block_id = ? AND harness = ?",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .fetch_optional(&self.pool)
        .await?;
        Ok(json
            .map(|j| serde_json::from_str(&j))
            .transpose()?
            .unwrap_or_default())
    }

    pub async fn set_told_dashboards(
        &self,
        block: BlockId,
        harness: HarnessKind,
        told: &[DashboardNote],
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO agent_told (block_id, harness, dashboards) VALUES (?, ?, ?) \
             ON CONFLICT(block_id, harness) DO UPDATE SET dashboards = excluded.dashboards",
        )
        .bind(block.to_string())
        .bind(harness.as_str())
        .bind(serde_json::to_string(told)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn forget_told(&self, block: BlockId, harness: HarnessKind) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM agent_told WHERE block_id = ? AND harness = ?")
            .bind(block.to_string())
            .bind(harness.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Keep a post for a dashboard until the Hub has answered it.
    pub async fn keep_post(&self, post: &DashboardPost) -> anyhow::Result<()> {
        let chat = post.block_id.to_string();
        sqlx::query(
            "INSERT INTO waiting_posts (block_id, project_id, name, post_json) VALUES \
             (?, coalesce((SELECT project_id FROM cached_blocks WHERE id = ?), ''), ?, ?)",
        )
        .bind(&chat)
        .bind(&chat)
        .bind(&post.name)
        .bind(serde_json::to_string(post)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Posts that wait: this chat's, and all of them.
    pub async fn posts_waiting(&self, chat: BlockId) -> anyhow::Result<(i64, i64)> {
        let row = sqlx::query("SELECT coalesce(sum(block_id = ?), 0), count(*) FROM waiting_posts")
            .bind(chat.to_string())
            .fetch_one(&self.pool)
            .await?;
        Ok((row.get(0), row.get(1)))
    }

    /// Whether one of this chat's to this dashboard does.
    pub async fn post_waits(&self, chat: BlockId, name: &str) -> anyhow::Result<bool> {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM waiting_posts WHERE block_id = ? AND name = ?",
        )
        .bind(chat.to_string())
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    /// The first one that waits for each dashboard.
    pub async fn next_posts(&self) -> anyhow::Result<Vec<WaitingPost>> {
        let rows = sqlx::query(
            "SELECT id, project_id, name, post_json FROM waiting_posts WHERE id IN \
             (SELECT min(id) FROM waiting_posts GROUP BY project_id, name) ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(WaitingPost {
                    id: r.get(0),
                    dashboard: (r.get(1), r.get(2)),
                    post: serde_json::from_str(&r.get::<String, _>(3))?,
                })
            })
            .collect()
    }

    /// The Hub was there and gave no final answer; how often by now.
    pub async fn post_tried(&self, id: i64) -> anyhow::Result<i64> {
        Ok(sqlx::query_scalar(
            "UPDATE waiting_posts SET tries = tries + 1 WHERE id = ? RETURNING tries",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn post_done(&self, id: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM waiting_posts WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn forget_agent(&self, block: BlockId, harness: HarnessKind) -> anyhow::Result<()> {
        for table in ["agent_sessions", "agent_prompts", "agent_told"] {
            sqlx::query(&format!(
                "DELETE FROM {table} WHERE block_id = ? AND harness = ?"
            ))
            .bind(block.to_string())
            .bind(harness.as_str())
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// What the chat's agent is working on, see [`Turn`].
    pub async fn turn(&self, block: BlockId) -> anyhow::Result<Turn> {
        let t: Option<Option<String>> =
            sqlx::query_scalar("SELECT turn FROM cached_blocks WHERE id = ?")
                .bind(block.to_string())
                .fetch_optional(&self.pool)
                .await?;
        Ok(t.flatten().map(|t| t.parse()).transpose()?)
    }

    pub async fn set_turn(&self, block: BlockId, turn: Turn) -> anyhow::Result<()> {
        sqlx::query("UPDATE cached_blocks SET turn = ? WHERE id = ?")
            .bind(turn.map(|t| t.to_string()))
            .bind(block.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------- leases

    /// A branch renamed in its folder: call it `to` in everything kept about it. `keys`: meta keys
    /// to move, as `(old, new)`.
    pub async fn rename_branch(
        &self,
        project_id: ProjectId,
        from: &str,
        to: &str,
        keys: &[(String, String)],
    ) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        for table in ["local_leases", "local_workspaces"] {
            let sql = format!("UPDATE {table} SET branch = ? WHERE project_id = ? AND branch = ?");
            sqlx::query(&sql)
                .bind(to)
                .bind(project_id.to_string())
                .bind(from)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(
            "UPDATE cached_blocks SET branch = ?1, body_json = json_set(body_json, '$.branch', ?1) \
             WHERE project_id = ?2 AND branch = ?3",
        )
        .bind(to)
        .bind(project_id.to_string())
        .bind(from)
        .execute(&mut *tx)
        .await?;
        for (old, new) in keys {
            sqlx::query("UPDATE OR REPLACE meta SET key = ? WHERE key = ?")
                .bind(new)
                .bind(old)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn upsert_lease(&self, l: &LocalLease) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO local_leases \
             (project_id, branch, lease_epoch, base_epoch, base_seq, latest_seq, base_commit, offline, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(project_id, branch) DO UPDATE SET \
               lease_epoch = excluded.lease_epoch, base_epoch = excluded.base_epoch, \
               base_seq = excluded.base_seq, latest_seq = excluded.latest_seq, \
               base_commit = excluded.base_commit, offline = excluded.offline, \
               updated_at = excluded.updated_at",
        )
        .bind(l.project_id.to_string())
        .bind(&l.branch)
        .bind(l.lease_epoch)
        .bind(l.base_epoch)
        .bind(l.base_seq)
        .bind(l.latest_seq)
        .bind(&l.base_commit)
        .bind(l.offline)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn lease(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<LocalLease>> {
        let row = sqlx::query(
            "SELECT project_id, branch, lease_epoch, base_epoch, base_seq, latest_seq, base_commit, offline \
             FROM local_leases WHERE project_id = ? AND branch = ?",
        )
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_lease).transpose()
    }

    pub async fn offline_leases(&self) -> anyhow::Result<Vec<LocalLease>> {
        let rows = sqlx::query(
            "SELECT project_id, branch, lease_epoch, base_epoch, base_seq, latest_seq, base_commit, offline \
             FROM local_leases WHERE offline = 1",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_lease).collect()
    }

    pub async fn delete_lease(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM local_leases WHERE project_id = ? AND branch = ?")
            .bind(project_id.to_string())
            .bind(branch)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------- blocks

    /// Remember a block this node ran (survives daemon restarts).
    pub async fn cache_block(&self, b: &Block) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO cached_blocks (id, project_id, branch, status, body_json, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET project_id = excluded.project_id, \
               branch = excluded.branch, status = excluded.status, \
               body_json = excluded.body_json, updated_at = excluded.updated_at",
        )
        .bind(b.id.to_string())
        .bind(b.project_id.to_string())
        .bind(&b.branch)
        .bind(b.status.as_str())
        .bind(serde_json::to_string(b)?)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Note whether an agent is working on the block (see [`Self::take_interrupted`]).
    pub async fn set_block_active(&self, id: BlockId, active: bool) -> anyhow::Result<()> {
        sqlx::query("UPDATE cached_blocks SET status = ? WHERE id = ?")
            .bind(if active { ACTIVE } else { "idle" })
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Blocks whose agent was working when the previous daemon process ended. Returned once.
    pub async fn take_interrupted(&self) -> anyhow::Result<Vec<BlockId>> {
        sqlx::query("UPDATE cached_blocks SET status = 'idle' WHERE status = ? RETURNING id")
            .bind(ACTIVE)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|r| Ok(r.get::<String, _>(0).parse()?))
            .collect()
    }

    /// The block was deleted.
    pub async fn forget_block(&self, id: BlockId) -> anyhow::Result<()> {
        for q in [
            "DELETE FROM cached_session_events WHERE block_id = ?",
            "DELETE FROM cached_blocks WHERE id = ?",
            "DELETE FROM agent_told WHERE block_id = ?",
        ] {
            sqlx::query(q)
                .bind(id.to_string())
                .execute(&self.pool)
                .await?;
        }
        self.meta_delete_like(&format!("acp_session:{id}:")).await
    }

    // ---------------------------------------------------------------- workspaces

    pub async fn upsert_workspace(&self, w: &LocalWorkspace) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO local_workspaces (project_id, branch, path, kind, created_at) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(project_id, branch) DO UPDATE SET \
               path = excluded.path, kind = excluded.kind",
        )
        .bind(w.project_id.to_string())
        .bind(&w.branch)
        .bind(&w.path)
        .bind(w.kind.as_str())
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn workspace(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<LocalWorkspace>> {
        let row = sqlx::query(
            "SELECT project_id, branch, path, kind FROM local_workspaces \
             WHERE project_id = ? AND branch = ?",
        )
        .bind(project_id.to_string())
        .bind(branch)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_workspace).transpose()
    }

    pub async fn workspaces(&self) -> anyhow::Result<Vec<LocalWorkspace>> {
        let rows = sqlx::query(
            "SELECT project_id, branch, path, kind FROM local_workspaces \
             ORDER BY created_at, branch",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_workspace).collect()
    }

    pub async fn delete_workspace(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM local_workspaces WHERE project_id = ? AND branch = ?")
            .bind(project_id.to_string())
            .bind(branch)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------- project folders

    /// Remembered main folder for `project_id` on this node (`None` = use `<code_root>/<repo>`).
    pub async fn project_folder(&self, project_id: ProjectId) -> anyhow::Result<Option<String>> {
        sqlx::query_scalar("SELECT path FROM project_folders WHERE project_id = ?")
            .bind(project_id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(Into::into)
    }

    /// All remembered per-project folders on this node.
    pub async fn project_folders(
        &self,
    ) -> anyhow::Result<std::collections::BTreeMap<ProjectId, String>> {
        let rows = sqlx::query("SELECT project_id, path FROM project_folders")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|r| Ok((r.get::<String, _>(0).parse()?, r.get(1))))
            .collect()
    }

    pub async fn set_project_folder(
        &self,
        project_id: ProjectId,
        path: &str,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO project_folders (project_id, path, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(project_id) DO UPDATE SET path = excluded.path, updated_at = excluded.updated_at",
        )
        .bind(project_id.to_string())
        .bind(path)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_project_folder(&self, project_id: ProjectId) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM project_folders WHERE project_id = ?")
            .bind(project_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------------------------------------------------------- port blocks

    /// Every chat's block, held or kept for it.
    pub async fn port_blocks(&self) -> anyhow::Result<Vec<PortBlock>> {
        let rows = sqlx::query("SELECT block_id, start, held, updated_at FROM port_blocks")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|r| {
                Ok(PortBlock {
                    block_id: r.get::<String, _>(0).parse()?,
                    start: u16::try_from(r.get::<i64, _>(1))?,
                    held: r.get(2),
                    updated_at: r.get(3),
                })
            })
            .collect()
    }

    /// `chat` holds the block at `start` from now on; whoever had it kept for them loses it.
    pub async fn hold_port_block(&self, chat: BlockId, start: u16) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM port_blocks WHERE start = ? AND block_id != ?")
            .bind(i64::from(start))
            .bind(chat.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO port_blocks (block_id, start, held, updated_at) VALUES (?, ?, 1, ?) \
             ON CONFLICT(block_id) DO UPDATE SET start = excluded.start, held = 1, \
               updated_at = excluded.updated_at",
        )
        .bind(chat.to_string())
        .bind(i64::from(start))
        .bind(now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The chat's block is free for others, and kept for it while nobody needs it.
    pub async fn release_port_block(&self, chat: BlockId) -> anyhow::Result<()> {
        sqlx::query("UPDATE port_blocks SET held = 0, updated_at = ? WHERE block_id = ?")
            .bind(now())
            .bind(chat.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn row_to_cursor(r: &sqlx::sqlite::SqliteRow) -> Option<Cursor> {
    Some(Cursor {
        session: r.get::<Option<String>, _>("cursor_session")?,
        id: r.get::<Option<String>, _>("cursor")?,
    })
}

fn row_to_lease(r: sqlx::sqlite::SqliteRow) -> anyhow::Result<LocalLease> {
    Ok(LocalLease {
        project_id: r.get::<String, _>(0).parse()?,
        branch: r.get(1),
        lease_epoch: r.get(2),
        base_epoch: r.get(3),
        base_seq: r.get(4),
        latest_seq: r.get(5),
        base_commit: r.get(6),
        offline: r.get(7),
    })
}

fn row_to_workspace(r: sqlx::sqlite::SqliteRow) -> anyhow::Result<LocalWorkspace> {
    Ok(LocalWorkspace {
        project_id: r.get::<String, _>(0).parse()?,
        branch: r.get(1),
        path: r.get(2),
        kind: r.get::<String, _>(3).parse()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::model::{BlockStatus, SessionEventType, SessionPayload};

    #[tokio::test]
    async fn outbox_enqueue_replay_ack() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local_cache.db");
        let cache = LocalCache::open(&path).await.unwrap();

        let b = BlockId::new();
        let ev1 = DaemonEvent::BlockStatus {
            block_id: b,
            status: BlockStatus::Running,
            detail: None,
            turn: None,
        };
        let ev2 = DaemonEvent::BlockStatus {
            block_id: b,
            status: BlockStatus::Completed,
            detail: Some("done".into()),
            turn: None,
        };
        cache.outbox_enqueue_event(&ev1).await.unwrap();
        let op2 = cache.outbox_enqueue_event(&ev2).await.unwrap();
        // Idempotent by op_id.
        assert!(!cache.outbox_enqueue(op2, OUTBOX_EVENT, "{}").await.unwrap());
        drop(cache);

        // Survives restart; replay order = insertion order.
        let cache = LocalCache::open(&path).await.unwrap();
        let pending = cache.outbox_pending(10).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].event().unwrap(), ev1);
        assert_eq!(pending[1].event().unwrap(), ev2);
        assert_eq!(pending[1].op_id, op2);

        cache.outbox_attempt(pending[0].id).await.unwrap();
        cache.outbox_mark_acked(pending[0].id).await.unwrap();
        let pending = cache.outbox_pending(10).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].event().unwrap(), ev2);
        assert_eq!(cache.outbox_pending_count().await.unwrap(), 1);
        assert_eq!(cache.outbox_prune(-1_000).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn interrupted_blocks_are_reported_once() {
        let cache = LocalCache::in_memory().await.unwrap();
        let (busy, done) = (BlockId::new(), BlockId::new());
        for id in [busy, done] {
            sqlx::query(
                "INSERT INTO cached_blocks (id, project_id, branch, status, body_json, updated_at) \
                 VALUES (?, 'p', 'main', 'running', '{}', 0)",
            )
            .bind(id.to_string())
            .execute(cache.pool())
            .await
            .unwrap();
            cache.set_block_active(id, true).await.unwrap();
        }
        cache.set_block_active(done, false).await.unwrap();
        assert_eq!(cache.take_interrupted().await.unwrap(), vec![busy]);
        assert!(cache.take_interrupted().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn meta_leases_workspaces_events() {
        let cache = LocalCache::in_memory().await.unwrap();
        assert_eq!(cache.node_id().await.unwrap(), None);
        let id = NodeId::new();
        cache.set_node_id(id).await.unwrap();
        assert_eq!(cache.node_id().await.unwrap(), Some(id));

        let p = ProjectId::new();
        let lease = LocalLease {
            project_id: p,
            branch: "main".into(),
            lease_epoch: 3,
            base_epoch: 3,
            base_seq: 5,
            latest_seq: 7,
            base_commit: Some("abc".into()),
            offline: true,
        };
        cache.upsert_lease(&lease).await.unwrap();
        assert_eq!(cache.lease(p, "main").await.unwrap(), Some(lease.clone()));
        assert_eq!(cache.offline_leases().await.unwrap(), vec![lease]);

        for br in ["a", "c"] {
            cache
                .upsert_workspace(&LocalWorkspace {
                    project_id: p,
                    branch: br.into(),
                    path: format!("/tmp/{br}"),
                    kind: WorkspaceKind::Worktree,
                })
                .await
                .unwrap();
        }
        assert_eq!(cache.workspaces().await.unwrap().len(), 2);

        // A block taken from a chat it was kept for is gone for it.
        let (x, y) = (BlockId::new(), BlockId::new());
        cache.hold_port_block(x, 20000).await.unwrap();
        cache.release_port_block(x).await.unwrap();
        let kept = cache.port_blocks().await.unwrap();
        assert_eq!((kept.len(), kept[0].held), (1, false));
        cache.hold_port_block(y, 20000).await.unwrap();
        let now = cache.port_blocks().await.unwrap();
        assert_eq!((now.len(), now[0].block_id, now[0].held), (1, y, true));

        let b = BlockId::new();
        let ev = SessionEvent {
            id: Default::default(),
            block_id: b,
            seq: 4,
            event_type: SessionEventType::UserPrompt,
            payload: SessionPayload::UserPrompt {
                text: "hi".into(),
                attachments: vec![],
                step: None,
            },
            turn: None,
            created_at: 1,
        };
        cache.cache_session_event(&ev).await.unwrap();
        cache.cache_session_event(&ev).await.unwrap();
        assert_eq!(cache.max_event_seq(b).await.unwrap(), 4);
    }

    #[tokio::test]
    async fn conversation_is_kept_for_offline_reading() {
        let cache = LocalCache::in_memory().await.unwrap();
        let b = BlockId::new();
        let first = SessionEventId::new();
        let msg = |event_id, text: &str| turnout_protocol::rpc::UserMessage {
            event_id,
            text: text.into(),
            said: None,
            attachments: vec![],
        };
        cache
            .cache_prompts(b, &[msg(first, "hello")], None)
            .await
            .unwrap();
        let answer = SessionEvent {
            id: SessionEventId::new(),
            block_id: b,
            seq: 1,
            event_type: SessionEventType::AgentMsg,
            payload: SessionPayload::AgentMsg {
                text: "hi".into(),
                harness: HarnessKind::ClaudeCode,
            },
            turn: Some(first),
            created_at: now_ms(),
        };
        cache.cache_session_event(&answer).await.unwrap();
        let second = SessionEventId::new();
        cache
            .cache_prompts(
                b,
                &[turnout_protocol::rpc::UserMessage {
                    said: Some("build it".into()),
                    ..msg(second, "Build the plan.\n\nbuild it")
                }],
                Some(turnout_protocol::model::StepKind::Build),
            )
            .await
            .unwrap();
        let events = cache.cached_events(b).await.unwrap();
        let ids: Vec<_> = events.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![first, answer.id, second]);
        assert_eq!(events[1].turn, Some(first));
        assert!(matches!(
            &events[2].payload,
            SessionPayload::UserPrompt {
                step: Some(turnout_protocol::model::StepKind::Build),
                text,
                ..
            } if text == "build it"
        ));
        // The agent's next event still gets a seq of its own.
        assert_eq!(cache.max_event_seq(b).await.unwrap(), 1);
    }
}
