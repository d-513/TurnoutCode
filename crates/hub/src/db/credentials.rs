//! `credentials` (values sealed, see `crate::credentials`), `credential_projects`,
//! `credential_grants`, `credential_removals` (0026).

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    credentials::CredentialUse,
    ids::{BlockId, CredentialId, GrantId, NodeId, ProjectId, UserId},
    model::{CredentialPolicy, GrantState},
};

/// A `credentials` row without its values.
#[derive(Clone, Debug, PartialEq)]
pub struct CredentialRow {
    pub id: CredentialId,
    pub owner_user_id: UserId,
    pub name: String,
    pub tool: String,
    pub policy: CredentialPolicy,
    pub on_computers: bool,
    pub in_sandboxes: bool,
    pub all_projects: bool,
    pub check_cmd: Option<String>,
    pub env_names: Vec<String>,
    pub file_paths: Vec<String>,
    pub read_from: Option<String>,
    pub read_at: Option<i64>,
    pub updated_at: i64,
}

const COLS: &str = "id, owner_user_id, name, tool, policy, on_computers, in_sandboxes, \
                    all_projects, check_cmd, env_names, file_paths, read_from, read_at, updated_at";

fn json_list(r: &SqliteRow, col: &str) -> Result<Vec<String>, sqlx::Error> {
    let text: String = r.try_get(col)?;
    serde_json::from_str(&text).map_err(|e| sqlx::Error::ColumnDecode {
        index: col.into(),
        source: Box::new(e),
    })
}

fn from_row(r: &SqliteRow) -> Result<CredentialRow, sqlx::Error> {
    Ok(CredentialRow {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        owner_user_id: parse_col("owner_user_id", &r.try_get::<String, _>("owner_user_id")?)?,
        name: r.try_get("name")?,
        tool: r.try_get("tool")?,
        policy: parse_col("policy", &r.try_get::<String, _>("policy")?)?,
        on_computers: r.try_get("on_computers")?,
        in_sandboxes: r.try_get("in_sandboxes")?,
        all_projects: r.try_get("all_projects")?,
        check_cmd: r.try_get("check_cmd")?,
        env_names: json_list(r, "env_names")?,
        file_paths: json_list(r, "file_paths")?,
        read_from: r.try_get("read_from")?,
        read_at: r.try_get("read_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn list_for_user(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
) -> Result<Vec<CredentialRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM credentials WHERE owner_user_id = ? ORDER BY name"
    ))
    .bind(owner.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn get(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
) -> Result<Option<CredentialRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM credentials WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn get_owned(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
    owner: UserId,
) -> Result<Option<CredentialRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM credentials WHERE id = ? AND owner_user_id = ?"
    ))
    .bind(id.to_string())
    .bind(owner.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn by_name(
    e: impl SqliteExecutor<'_>,
    owner: UserId,
    name: &str,
) -> Result<Option<CredentialRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM credentials WHERE owner_user_id = ? AND name = ? COLLATE NOCASE"
    ))
    .bind(owner.to_string())
    .bind(name)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn sealed(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar("SELECT encrypted FROM credentials WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(e)
        .await
}

/// Insert or replace by `id`.
pub async fn upsert(
    e: impl SqliteExecutor<'_>,
    c: &CredentialRow,
    sealed: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO credentials (id, owner_user_id, name, tool, policy, on_computers, \
         in_sandboxes, all_projects, check_cmd, env_names, file_paths, encrypted, read_from, \
         read_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, tool = excluded.tool, \
         policy = excluded.policy, on_computers = excluded.on_computers, \
         in_sandboxes = excluded.in_sandboxes, all_projects = excluded.all_projects, \
         check_cmd = excluded.check_cmd, env_names = excluded.env_names, \
         file_paths = excluded.file_paths, encrypted = excluded.encrypted, \
         read_from = excluded.read_from, read_at = excluded.read_at, updated_at = excluded.updated_at",
    )
    .bind(c.id.to_string())
    .bind(c.owner_user_id.to_string())
    .bind(&c.name)
    .bind(&c.tool)
    .bind(c.policy.as_str())
    .bind(c.on_computers)
    .bind(c.in_sandboxes)
    .bind(c.all_projects)
    .bind(&c.check_cmd)
    .bind(serde_json::to_string(&c.env_names).unwrap_or_default())
    .bind(serde_json::to_string(&c.file_paths).unwrap_or_default())
    .bind(sealed)
    .bind(&c.read_from)
    .bind(c.read_at)
    .bind(c.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: CredentialId) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM credentials WHERE id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn projects(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
) -> Result<Vec<ProjectId>, sqlx::Error> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT project_id FROM credential_projects WHERE credential_id = ? ORDER BY project_id",
    )
    .bind(id.to_string())
    .fetch_all(e)
    .await?;
    ids.iter().map(|s| parse_col("project_id", s)).collect()
}

pub async fn clear_projects(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM credential_projects WHERE credential_id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

pub async fn add_project(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
    project: ProjectId,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR IGNORE INTO credential_projects (credential_id, project_id) VALUES (?, ?)",
    )
    .bind(id.to_string())
    .bind(project.to_string())
    .execute(e)
    .await?;
    Ok(())
}

pub async fn in_project(
    e: impl SqliteExecutor<'_>,
    id: CredentialId,
    project: ProjectId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM credential_projects WHERE credential_id = ? AND project_id = ?)",
    )
    .bind(id.to_string())
    .bind(project.to_string())
    .fetch_one(e)
    .await
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub id: GrantId,
    pub credential_id: CredentialId,
    pub block_id: BlockId,
    pub state: GrantState,
    pub reason: Option<String>,
    pub node_id: Option<NodeId>,
    pub updated_at: i64,
}

fn grant_from_row(r: &SqliteRow) -> Result<Grant, sqlx::Error> {
    let node: Option<String> = r.try_get("node_id")?;
    Ok(Grant {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        credential_id: parse_col("credential_id", &r.try_get::<String, _>("credential_id")?)?,
        block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
        state: parse_col("state", &r.try_get::<String, _>("state")?)?,
        reason: r.try_get("reason")?,
        node_id: node.map(|n| parse_col("node_id", &n)).transpose()?,
        updated_at: r.try_get("updated_at")?,
    })
}

const GRANT_COLS: &str = "id, credential_id, block_id, state, reason, node_id, updated_at";

pub async fn grant(e: impl SqliteExecutor<'_>, id: GrantId) -> Result<Option<Grant>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {GRANT_COLS} FROM credential_grants WHERE id = ?"
    ))
    .bind(id.to_string())
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(grant_from_row)
    .transpose()
}

pub async fn grants_of_block(
    e: impl SqliteExecutor<'_>,
    block: BlockId,
) -> Result<Vec<Grant>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {GRANT_COLS} FROM credential_grants WHERE block_id = ?"
    ))
    .bind(block.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(grant_from_row)
    .collect()
}

pub async fn grants_of(
    e: impl SqliteExecutor<'_>,
    credential: CredentialId,
) -> Result<Vec<Grant>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {GRANT_COLS} FROM credential_grants WHERE credential_id = ?"
    ))
    .bind(credential.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(grant_from_row)
    .collect()
}

/// Create or change the one row of a credential and a chat; returns its id. A new request
/// (state `asked`) gets a new id, so an old card can't answer it.
pub async fn set_grant(
    e: impl SqliteExecutor<'_>,
    credential: CredentialId,
    block: BlockId,
    state: GrantState,
    reason: Option<&str>,
    node: Option<NodeId>,
    now: i64,
) -> Result<GrantId, sqlx::Error> {
    let fresh = GrantId::new();
    let id: String = sqlx::query_scalar(
        "INSERT INTO credential_grants (id, credential_id, block_id, state, reason, node_id, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(credential_id, block_id) DO UPDATE SET \
           id = CASE WHEN excluded.state = 'asked' THEN excluded.id ELSE credential_grants.id END, \
           state = excluded.state, reason = COALESCE(excluded.reason, credential_grants.reason), \
           node_id = COALESCE(excluded.node_id, credential_grants.node_id), \
           updated_at = excluded.updated_at \
         RETURNING id",
    )
    .bind(fresh.to_string())
    .bind(credential.to_string())
    .bind(block.to_string())
    .bind(state.as_str())
    .bind(reason)
    .bind(node.map(|n| n.to_string()))
    .bind(now)
    .fetch_one(e)
    .await?;
    parse_col("id", &id)
}

pub async fn set_grant_state(
    e: impl SqliteExecutor<'_>,
    id: GrantId,
    state: GrantState,
    node: Option<NodeId>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE credential_grants SET state = ?, node_id = COALESCE(?, node_id), updated_at = ? \
         WHERE id = ?",
    )
    .bind(state.as_str())
    .bind(node.map(|n| n.to_string()))
    .bind(now)
    .bind(id.to_string())
    .execute(e)
    .await?;
    Ok(())
}

/// Where a credential is, newest first.
pub async fn uses(
    e: impl SqliteExecutor<'_>,
    credential: CredentialId,
) -> Result<Vec<CredentialUse>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT g.id, g.block_id, b.project_id, b.title, n.name AS node, g.state, g.reason, \
         g.updated_at FROM credential_grants g JOIN blocks b ON b.id = g.block_id \
         LEFT JOIN nodes n ON n.id = g.node_id WHERE g.credential_id = ? \
         ORDER BY g.updated_at DESC LIMIT 50",
    )
    .bind(credential.to_string())
    .fetch_all(e)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(CredentialUse {
                request_id: parse_col("id", &r.try_get::<String, _>("id")?)?,
                block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
                project_id: parse_col("project_id", &r.try_get::<String, _>("project_id")?)?,
                chat: r.try_get("title")?,
                node: r.try_get("node")?,
                state: parse_col("state", &r.try_get::<String, _>("state")?)?,
                reason: r.try_get("reason")?,
                at: r.try_get("updated_at")?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// credential_removals
// ---------------------------------------------------------------------------

/// A credential to take out of a chat's folder on a node that was offline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    pub node_id: NodeId,
    pub block_id: BlockId,
    pub credential_id: CredentialId,
}

pub async fn queue_removal(
    e: impl SqliteExecutor<'_>,
    r: &Removal,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO credential_removals (node_id, block_id, credential_id, requested_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(r.node_id.to_string())
    .bind(r.block_id.to_string())
    .bind(r.credential_id.to_string())
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn removals(e: impl SqliteExecutor<'_>) -> Result<Vec<Removal>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT node_id, block_id, credential_id FROM credential_removals ORDER BY requested_at",
    )
    .fetch_all(e)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(Removal {
                node_id: parse_col("node_id", &r.try_get::<String, _>("node_id")?)?,
                block_id: parse_col("block_id", &r.try_get::<String, _>("block_id")?)?,
                credential_id: parse_col(
                    "credential_id",
                    &r.try_get::<String, _>("credential_id")?,
                )?,
            })
        })
        .collect()
}

pub async fn removal_done(e: impl SqliteExecutor<'_>, r: &Removal) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM credential_removals WHERE node_id = ? AND block_id = ? AND credential_id = ?",
    )
    .bind(r.node_id.to_string())
    .bind(r.block_id.to_string())
    .bind(r.credential_id.to_string())
    .execute(e)
    .await?;
    Ok(())
}
