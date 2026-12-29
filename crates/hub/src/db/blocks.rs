//! `blocks` + `block_dependencies`.

use super::{json_col, parse_col, parse_opt, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{BlockId, NodeId, ProjectId, UserId},
    model::{
        Block, BlockDependency, BlockStatus, HarnessKind, PermissionMode, SessionPayload,
        StartedBy, TitleSource, Work,
    },
    plans::PlanSummary,
};

const COLS: &str = "id, project_id, branch, parent_branch, title, status, harness, \
                    permission_mode, target_node_id, files_changed, lines_added, \
                    lines_deleted, created_at, updated_at, pinned_at, effort, model, use_browser, desktop_mode";
/// Nobody works without a hold, so nothing has to be cleared when it goes.
const WORK: &str = "CASE WHEN EXISTS(SELECT 1 FROM lease_holds h WHERE h.block_id = blocks.id) \
                    THEN work END AS work, \
                    EXISTS(SELECT 1 FROM reconciles r WHERE r.block_id = blocks.id) AS reconciling, \
                    (SELECT t.json FROM tasks t WHERE t.block_id = blocks.id) AS task, \
                    EXISTS(SELECT 1 FROM reviews r WHERE r.block_id = blocks.id) AS reviewer, \
                    (SELECT a.parent FROM agent_chats a WHERE a.block_id = blocks.id) AS started_by, \
                    (SELECT a.detached FROM agent_chats a WHERE a.block_id = blocks.id) AS detached, \
                    (SELECT a.persistent FROM agent_chats a WHERE a.block_id = blocks.id) AS persistent, \
                    COALESCE((SELECT f.paused FROM agent_families f WHERE f.root = \
                        COALESCE((SELECT a.root FROM agent_chats a WHERE a.block_id = blocks.id), \
                                 blocks.id)), 0) AS family_paused, \
                    (SELECT e.payload_json FROM session_events e WHERE e.block_id = blocks.id \
                        AND e.event_type = 'plan' \
                        AND json_extract(e.payload_json, '$.session_id') IS NULL \
                        AND json_extract(e.payload_json, '$.plan_id') NOT LIKE 'plan:%' \
                        ORDER BY e.seq DESC LIMIT 1) AS plan";

fn from_row(r: &SqliteRow) -> Result<Block, sqlx::Error> {
    Ok(Block {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
        branch: r.try_get("branch")?,
        parent_branch: r.try_get("parent_branch")?,
        title: r.try_get("title")?,
        status: parse_col("status", &r.try_get::<String, _>("status")?)?,
        harness: parse_col("harness", &r.try_get::<String, _>("harness")?)?,
        permission_mode: parse_col(
            "permission_mode",
            &r.try_get::<String, _>("permission_mode")?,
        )?,
        target_node_id: parse_opt("target_node_id", r.try_get("target_node_id")?)?,
        files_changed: r.try_get("files_changed")?,
        lines_added: r.try_get("lines_added")?,
        lines_deleted: r.try_get("lines_deleted")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        pinned_at: r.try_get("pinned_at")?,
        model: r.try_get("model")?,
        effort: parse_opt("effort", r.try_get("effort")?)?,
        use_browser: r.try_get("use_browser")?,
        desktop_mode: parse_col("desktop_mode", &r.try_get::<String, _>("desktop_mode")?)?,
        work: r
            .try_get::<Option<String>, _>("work")?
            .map(|w| json_col("work", &w))
            .transpose()?,
        reconciling: r.try_get("reconciling")?,
        task: r
            .try_get::<Option<String>, _>("task")?
            .map(|t| json_col("task", &t))
            .transpose()?,
        reviewer: r.try_get("reviewer")?,
        started_by: match parse_opt("started_by", r.try_get("started_by")?)? {
            Some(chat) => Some(StartedBy {
                chat,
                detached: r.try_get::<Option<bool>, _>("detached")?.unwrap_or(false),
                persistent: r.try_get::<Option<bool>, _>("persistent")?.unwrap_or(true),
            }),
            None => None,
        },
        family_paused: r.try_get("family_paused")?,
        plan: r
            .try_get::<Option<String>, _>("plan")?
            .map(|p| json_col::<SessionPayload>("plan", &p))
            .transpose()?
            .and_then(|p| match p {
                SessionPayload::Plan { entries, .. } => PlanSummary::of(&entries),
                _ => None,
            }),
    })
}

fn dep_from_row(r: &SqliteRow) -> Result<BlockDependency, sqlx::Error> {
    Ok(BlockDependency {
        parent_block_id: parse_col(
            "parent_block_id",
            &r.try_get::<String, _>("parent_block_id")?,
        )?,
        child_block_id: parse_col("child_block_id", &r.try_get::<String, _>("child_block_id")?)?,
        require_approval: r.try_get("require_approval")?,
    })
}

pub async fn insert(
    e: impl SqliteExecutor<'_>,
    b: &Block,
    source: TitleSource,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO blocks ({COLS}, title_source) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))
    .bind(b.id.to_string())
    .bind(b.project_id.to_string())
    .bind(&b.branch)
    .bind(&b.parent_branch)
    .bind(&b.title)
    .bind(b.status.as_str())
    .bind(b.harness.as_str())
    .bind(b.permission_mode.as_str())
    .bind(b.target_node_id.map(|n| n.to_string()))
    .bind(b.files_changed)
    .bind(b.lines_added)
    .bind(b.lines_deleted)
    .bind(b.created_at)
    .bind(b.updated_at)
    .bind(b.pinned_at)
    .bind(b.effort.map(|e| e.as_str()))
    .bind(&b.model)
    .bind(b.use_browser)
    .bind(b.desktop_mode.as_str())
    .bind(source.as_str())
    .execute(e)
    .await?;
    Ok(())
}

/// A chat's title and where it came from (`blocks.title_source`).
pub async fn title_source(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
) -> Result<Option<TitleSource>, sqlx::Error> {
    let r: Option<String> = sqlx::query_scalar("SELECT title_source FROM blocks WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(e)
        .await?;
    r.map(|s| parse_col("title_source", &s)).transpose()
}

pub async fn set_title_source(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    source: TitleSource,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET title_source = ? WHERE id = ?")
        .bind(source.as_str())
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Give a chat an automatic title, only while its title came from one of `replaces` (checked in
/// the same statement, so a rename by the user in between is never overwritten). `true`: changed.
pub async fn set_title_if(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    title: &str,
    source: TitleSource,
    replaces: &[TitleSource],
) -> Result<bool, sqlx::Error> {
    let list = replaces
        .iter()
        .map(|s| format!("'{}'", s.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let q = format!(
        "UPDATE blocks SET title = ?, title_source = ?, updated_at = ? \
         WHERE id = ? AND title_source IN ({list}) AND (title <> ? OR title_source <> ?)"
    );
    Ok(sqlx::query(&q)
        .bind(title)
        .bind(source.as_str())
        .bind(turnout_protocol::now_ms())
        .bind(id.to_string())
        .bind(title)
        .bind(source.as_str())
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Overwrite every mutable column of an existing block (read-modify-write helper).
pub async fn save(e: impl SqliteExecutor<'_>, b: &Block) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE blocks SET branch = ?, parent_branch = ?, title = ?, status = ?, \
         harness = ?, permission_mode = ?, target_node_id = ?, files_changed = ?, \
         lines_added = ?, lines_deleted = ?, updated_at = ?, pinned_at = ?, effort = ?, \
         model = ?, use_browser = ?, desktop_mode = ? WHERE id = ?",
    )
    .bind(&b.branch)
    .bind(&b.parent_branch)
    .bind(&b.title)
    .bind(b.status.as_str())
    .bind(b.harness.as_str())
    .bind(b.permission_mode.as_str())
    .bind(b.target_node_id.map(|n| n.to_string()))
    .bind(b.files_changed)
    .bind(b.lines_added)
    .bind(b.lines_deleted)
    .bind(b.updated_at)
    .bind(b.pinned_at)
    .bind(b.effort.map(|e| e.as_str()))
    .bind(&b.model)
    .bind(b.use_browser)
    .bind(b.desktop_mode.as_str())
    .bind(b.id.to_string())
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn get(e: impl SqliteExecutor<'_>, id: BlockId) -> Result<Option<Block>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS}, {WORK} FROM blocks WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn get_owned(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    owner: UserId,
) -> Result<Option<Block>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, {WORK} FROM blocks WHERE id = ? \
         AND EXISTS(SELECT 1 FROM projects p WHERE p.id = blocks.project_id AND p.owner_user_id = ?)"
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
    id: BlockId,
) -> Result<Option<UserId>, sqlx::Error> {
    let raw: Option<Option<String>> = sqlx::query_scalar(
        "SELECT p.owner_user_id FROM blocks b JOIN projects p ON p.id = b.project_id WHERE b.id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(e)
    .await?;
    parse_opt("owner_user_id", raw.flatten())
}

/// Newest first; `cursor` = id of the last item of the previous page (UUIDv7 ids sort by time).
pub async fn list_page(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    cursor: Option<BlockId>,
    limit: i64,
) -> Result<Vec<Block>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, {WORK} FROM blocks WHERE project_id = ? AND (? IS NULL OR id < ?) \
         ORDER BY id DESC LIMIT ?"
    ))
    .bind(project_id.to_string())
    .bind(cursor.map(|c| c.to_string()))
    .bind(cursor.map(|c| c.to_string()))
    .bind(limit)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// All blocks of a project, oldest first.
pub async fn list_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<Block>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, {WORK} FROM blocks WHERE project_id = ? ORDER BY id"
    ))
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

/// All blocks in `status`, oldest first (scheduler FIFO order).
pub async fn list_by_status(
    e: impl SqliteExecutor<'_>,
    status: BlockStatus,
) -> Result<Vec<Block>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, {WORK} FROM blocks WHERE status = ? ORDER BY created_at, id"
    ))
    .bind(status.as_str())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn list_for_branch(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
    branch: &str,
) -> Result<Vec<Block>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS}, {WORK} FROM blocks WHERE project_id = ? AND branch = ? ORDER BY id"
    ))
    .bind(project_id.to_string())
    .bind(branch)
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn set_status(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    status: BlockStatus,
    now: i64,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("UPDATE blocks SET status = ?, updated_at = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(now)
            .bind(id.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}

/// Whether the chat may only be placed in sandboxes (migration 0007).
pub async fn sandbox_only(e: impl SqliteExecutor<'_>, id: BlockId) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT sandbox_only FROM blocks WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(e)
        .await
}

pub async fn set_sandbox_only(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    on: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET sandbox_only = ? WHERE id = ?")
        .bind(on)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// The agent the user's messages go to (migration 0010). `None`: none has been started yet.
pub async fn agent(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
) -> Result<Option<HarnessKind>, sqlx::Error> {
    let a = sqlx::query_scalar("SELECT agent FROM blocks WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(e)
        .await?;
    parse_opt("agent", a)
}

pub async fn set_agent(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    agent: Option<HarnessKind>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET agent = ? WHERE id = ?")
        .bind(agent.map(|a| a.as_str()))
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// What its agent does from now on. [`Block::work`] as long as the block has a hold.
pub async fn set_work(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    work: Option<&Work>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET work = ? WHERE id = ?")
        .bind(work.map(to_json).transpose()?)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// `seq` of the last message that was given to an agent (migration 0010).
pub async fn delivered(e: impl SqliteExecutor<'_>, id: BlockId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT delivered_seq FROM blocks WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(e)
        .await
}

pub async fn set_delivered(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    seq: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET delivered_seq = ? WHERE id = ?")
        .bind(seq)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Whether `node` has (had) a chat in the project.
pub async fn node_works_on(
    e: impl SqliteExecutor<'_>,
    node: NodeId,
    project: ProjectId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM blocks WHERE target_node_id = ? AND project_id = ?)",
    )
    .bind(node.to_string())
    .bind(project.to_string())
    .fetch_one(e)
    .await
}

pub async fn set_target(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    target: Option<NodeId>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET target_node_id = ?, updated_at = ? WHERE id = ?")
        .bind(target.map(|t| t.to_string()))
        .bind(now)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn set_permission_mode(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    mode: PermissionMode,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET permission_mode = ?, updated_at = ? WHERE id = ?")
        .bind(mode.as_str())
        .bind(now)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn set_diff_stats(
    e: impl SqliteExecutor<'_>,
    id: BlockId,
    files_changed: i64,
    lines_added: i64,
    lines_deleted: i64,
    now: i64,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE blocks SET files_changed = ?, lines_added = ?, lines_deleted = ?, updated_at = ? \
         WHERE id = ?",
    )
    .bind(files_changed)
    .bind(lines_added)
    .bind(lines_deleted)
    .bind(now)
    .bind(id.to_string())
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

/// Null out `target_node_id` references to a node being removed.
pub async fn clear_target_node(
    e: impl SqliteExecutor<'_>,
    node_id: NodeId,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE blocks SET target_node_id = NULL WHERE target_node_id = ?")
        .bind(node_id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// block_dependencies
// ---------------------------------------------------------------------------

pub async fn insert_dep(
    e: impl SqliteExecutor<'_>,
    d: &BlockDependency,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO block_dependencies (parent_block_id, child_block_id, require_approval) \
         VALUES (?, ?, ?) ON CONFLICT(parent_block_id, child_block_id) \
         DO UPDATE SET require_approval = excluded.require_approval",
    )
    .bind(d.parent_block_id.to_string())
    .bind(d.child_block_id.to_string())
    .bind(d.require_approval)
    .execute(e)
    .await?;
    Ok(())
}

/// Edges where `block` is the child (its DAG parents).
pub async fn parents_of(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Vec<BlockDependency>, sqlx::Error> {
    sqlx::query(
        "SELECT parent_block_id, child_block_id, require_approval FROM block_dependencies \
         WHERE child_block_id = ? ORDER BY parent_block_id",
    )
    .bind(block.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(dep_from_row)
    .collect()
}

/// Edges where `block` is the parent (its DAG children).
pub async fn children_of(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Vec<BlockDependency>, sqlx::Error> {
    sqlx::query(
        "SELECT parent_block_id, child_block_id, require_approval FROM block_dependencies \
         WHERE parent_block_id = ? ORDER BY child_block_id",
    )
    .bind(block.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(dep_from_row)
    .collect()
}

/// Both directions.
pub async fn deps_touching(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Vec<BlockDependency>, sqlx::Error> {
    sqlx::query(
        "SELECT parent_block_id, child_block_id, require_approval FROM block_dependencies \
         WHERE parent_block_id = ?1 OR child_block_id = ?1 ORDER BY parent_block_id, child_block_id",
    )
    .bind(block.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(dep_from_row)
    .collect()
}

pub async fn deps_for_project(
    e: impl SqliteExecutor<'_>,
    project_id: ProjectId,
) -> Result<Vec<BlockDependency>, sqlx::Error> {
    sqlx::query(
        "SELECT d.parent_block_id, d.child_block_id, d.require_approval \
         FROM block_dependencies d JOIN blocks b ON b.id = d.child_block_id \
         WHERE b.project_id = ? ORDER BY d.parent_block_id, d.child_block_id",
    )
    .bind(project_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(dep_from_row)
    .collect()
}

/// Count of DAG parents that are not `completed` yet.
pub async fn unsatisfied_parent_count(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM block_dependencies d JOIN blocks p ON p.id = d.parent_block_id \
         WHERE d.child_block_id = ? AND p.status != 'completed'",
    )
    .bind(block.to_string())
    .fetch_one(e)
    .await
}
