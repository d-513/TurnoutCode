//! `/nodes/**` handlers.

use super::{body, parse_id};
use crate::{
    db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
};
use std::sync::Arc;
use turnout_protocol::{
    api::{CreateJoinTokenRequest, JoinTokenResponse},
    ids::NodeId,
    link::NodeLink,
    model::{Node, NodeStatus},
    now_ms,
};

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<Node>>> {
    Ok(Json(db::nodes::list(&state.db).await?))
}

/// How each connected node is reached (direct or through a relay, round trip).
pub async fn links(State(state): State<AppState>) -> Json<Vec<NodeLink>> {
    Json(state.nodes.links().await)
}

pub async fn join_token(
    Extension(sched): Extension<Arc<Scheduler>>,
    req: Result<Json<CreateJoinTokenRequest>, JsonRejection>,
) -> ApiResult<Json<JoinTokenResponse>> {
    let req = body(req)?;
    Ok(Json(
        sched.mint_join_token(&req.name, req.parent_node_id).await?,
    ))
}

pub async fn destroy(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    Ok(Json(sched.destroy(parse_id(&id, "node")?).await?))
}

pub async fn start(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    Ok(Json(sched.start_sandbox(parse_id(&id, "node")?).await?))
}

pub async fn stop(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    Ok(Json(sched.stop_sandbox(parse_id(&id, "node")?).await?))
}

/// Mark a node `draining`: running blocks finish, the scheduler places nothing new on it
/// (only `online` nodes are placement candidates). Reconnecting after going offline
/// returns it to `online`.
pub async fn drain(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Node>> {
    let id: NodeId = parse_id(&id, "node")?;
    let node = db::nodes::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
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
