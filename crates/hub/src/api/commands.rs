//! `GET /agent-commands`, `GET /agent-models` and `POST /blocks/{id}/clear` (scoped per user).

use super::parse_id;
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::{
    commands::AgentCommands,
    ids::{BlockId, NodeId},
    model::{HarnessKind, SessionEvent},
    models::AgentModels,
};

#[derive(Debug, Deserialize)]
pub struct CommandsQuery {
    pub harness: String,
    pub node_id: Option<String>,
    pub block_id: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Query(q): Query<CommandsQuery>,
) -> ApiResult<Json<AgentCommands>> {
    let harness: HarnessKind = q
        .harness
        .parse()
        .map_err(|_| ApiErr::BadRequest(format!("unknown agent {}", q.harness)))?;
    let node: Option<NodeId> = q
        .node_id
        .as_deref()
        .map(|n| parse_id(n, "node"))
        .transpose()?;
    if let Some(nid) = node
        && db::nodes::get_owned(&state.db, nid, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {nid}")));
    }
    let block: Option<BlockId> = q
        .block_id
        .as_deref()
        .map(|b| parse_id(b, "block"))
        .transpose()?;
    if let Some(bid) = block
        && db::blocks::get_owned(&state.db, bid, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("block {bid}")));
    }
    Ok(Json(
        sched
            .agent_commands_for(auth.user_id, harness, node, block)
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct ModelsQuery {
    pub harness: String,
    pub node_id: Option<String>,
}

pub async fn models(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Query(q): Query<ModelsQuery>,
) -> ApiResult<Json<AgentModels>> {
    let harness: HarnessKind = q
        .harness
        .parse()
        .map_err(|_| ApiErr::BadRequest(format!("unknown agent {}", q.harness)))?;
    let node: Option<NodeId> = q
        .node_id
        .as_deref()
        .map(|n| parse_id(n, "node"))
        .transpose()?;
    if let Some(nid) = node
        && db::nodes::get_owned(&state.db, nid, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {nid}")));
    }
    Ok(Json(
        sched.agent_models_for(auth.user_id, harness, node).await?,
    ))
}

pub async fn clear(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionEvent>> {
    let id: BlockId = parse_id(&id, "block")?;
    db::blocks::get_owned(&state.db, id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))?;
    Ok(Json(sched.clear(id).await?))
}
