//! `/nodes/**` handlers (scoped per user).

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
};
use std::{collections::HashSet, sync::Arc};
use turnout_protocol::{
    api::{CreateJoinTokenRequest, JoinTokenResponse, NodeConfigView, UpdateNodeConfigRequest},
    ids::NodeId,
    link::NodeLink,
    model::{Node, NodeStatus},
    now_ms,
    rpc::{DaemonResponse, HubRequest, Json as RpcJson},
};

pub async fn list(State(state): State<AppState>, auth: AuthUser) -> ApiResult<Json<Vec<Node>>> {
    Ok(Json(
        db::nodes::list_for_user(&state.db, auth.user_id).await?,
    ))
}

/// How each connected node owned by the user is reached (direct or through a relay, round trip).
pub async fn links(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<NodeLink>>> {
    let owned: HashSet<NodeId> = db::nodes::list_for_user(&state.db, auth.user_id)
        .await?
        .into_iter()
        .map(|n| n.id)
        .collect();
    let all = state.nodes.links().await;
    Ok(Json(
        all.into_iter()
            .filter(|l| owned.contains(&l.node_id))
            .collect(),
    ))
}

pub async fn join_token(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    req: Result<Json<CreateJoinTokenRequest>, JsonRejection>,
) -> ApiResult<Json<JoinTokenResponse>> {
    let req = body(req)?;
    if let Some(parent) = req.parent_node_id
        && db::nodes::get_owned(&state.db, parent, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {parent}")));
    }
    Ok(Json(
        sched
            .mint_join_token_for(auth.user_id, &req.name, req.parent_node_id)
            .await?,
    ))
}

async fn require_owned_node(state: &AppState, auth: &AuthUser, id: &str) -> ApiResult<Node> {
    let id: NodeId = parse_id(id, "node")?;
    db::nodes::get_owned(&state.db, id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))
}

pub async fn destroy(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    Ok(Json(sched.destroy(node.id).await?))
}

pub async fn start(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    Ok(Json(sched.start_sandbox(node.id).await?))
}

pub async fn stop(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    Ok(Json(sched.stop_sandbox(node.id).await?))
}

/// Mark a node `draining`: running blocks finish, the scheduler places nothing new on it
/// (only `online` nodes are placement candidates). Reconnecting after going offline
/// returns it to `online`.
pub async fn drain(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    let id = node.id;
    match node.status {
        NodeStatus::Online => {}
        NodeStatus::Draining => return Ok(Json(node)),
        s => {
            return Err(ApiErr::Conflict(format!(
                "node {id} is {s}; only online nodes can be drained"
            )));
        }
    }
    db::nodes::set_status(&state.db, id, NodeStatus::Draining, now_ms()).await?;
    sched.emit_node(id).await;
    let node = db::nodes::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
    Ok(Json(node))
}

/// Read a connected node's effective configuration and `node.toml` over Hub→Daemon RPC.
pub async fn get_config(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<NodeConfigView>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    match sched.ask_node(node.id, HubRequest::GetNodeConfig).await? {
        DaemonResponse::NodeConfig(RpcJson(cfg)) => Ok(Json(cfg)),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}

/// Update a connected node's `node.toml` (structured patch or raw TOML) over Hub→Daemon RPC.
pub async fn update_config(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateNodeConfigRequest>, JsonRejection>,
) -> ApiResult<Json<NodeConfigView>> {
    let node = require_owned_node(&state, &auth, &id).await?;
    let req = body(req)?;
    match sched
        .ask_node(node.id, HubRequest::UpdateNodeConfig { req: RpcJson(req) })
        .await?
    {
        DaemonResponse::NodeConfig(RpcJson(cfg)) => Ok(Json(cfg)),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}
