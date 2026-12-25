//! `/projects/{id}/terminals`, `/terminals/**` handlers (scoped per user).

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
    extract::{Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::{
    ids::{ProjectId, TerminalId, UserId},
    terminals::{BranchTerminals, OpenTerminalRequest, Terminal},
};

#[derive(Debug, Deserialize)]
pub struct BranchQuery {
    pub branch: String,
}

async fn require_owned_terminal(
    state: &AppState,
    owner: UserId,
    id: TerminalId,
) -> ApiResult<TerminalId> {
    let t = state
        .terminals
        .get(id)
        .ok_or_else(|| ApiErr::NotFound(format!("terminal {id}")))?;
    if !db::projects::is_owned(&state.db, t.project_id, owner).await? {
        return Err(ApiErr::NotFound(format!("terminal {id}")));
    }
    Ok(id)
}

pub async fn of_branch(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<BranchQuery>,
) -> ApiResult<Json<BranchTerminals>> {
    let p: ProjectId = parse_id(&id, "project")?;
    if !db::projects::is_owned(&state.db, p, auth.user_id).await? {
        return Err(ApiErr::NotFound(format!("project {p}")));
    }
    Ok(Json(sched.branch_terminals(p, q.branch.trim()).await?))
}

pub async fn open(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<OpenTerminalRequest>, JsonRejection>,
) -> ApiResult<Json<Terminal>> {
    let p: ProjectId = parse_id(&id, "project")?;
    if !db::projects::is_owned(&state.db, p, auth.user_id).await? {
        return Err(ApiErr::NotFound(format!("project {p}")));
    }
    let req = body(req)?;
    if let Some(nid) = req.node_id
        && db::nodes::get_owned(&state.db, nid, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {nid}")));
    }
    Ok(Json(sched.open_terminal(p, req).await?))
}

pub async fn close(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = require_owned_terminal(&state, auth.user_id, parse_id(&id, "terminal")?).await?;
    sched.close_terminal(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn stop_port(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, port)): Path<(String, u16)>,
) -> ApiResult<Json<Terminal>> {
    let id = require_owned_terminal(&state, auth.user_id, parse_id(&id, "terminal")?).await?;
    Ok(Json(sched.stop_terminal_port(id, port).await?))
}
