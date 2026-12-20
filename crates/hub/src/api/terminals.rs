//! `/projects/{id}/terminals`, `/terminals/**` handlers (`protocol/src/terminals.rs`). The PTY
//! socket itself is `proxy.rs::pty_ws`.

use super::{body, parse_id};
use crate::{error::ApiResult, scheduler::Scheduler};
use axum::{
    Extension, Json,
    extract::{Path, Query, rejection::JsonRejection},
    http::StatusCode,
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::{
    ids::{ProjectId, TerminalId},
    terminals::{BranchTerminals, OpenTerminalRequest, Terminal},
};

#[derive(Debug, Deserialize)]
pub struct BranchQuery {
    pub branch: String,
}

pub async fn of_branch(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    Query(q): Query<BranchQuery>,
) -> ApiResult<Json<BranchTerminals>> {
    let p: ProjectId = parse_id(&id, "project")?;
    Ok(Json(sched.branch_terminals(p, q.branch.trim()).await?))
}

pub async fn open(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<OpenTerminalRequest>, JsonRejection>,
) -> ApiResult<Json<Terminal>> {
    let p: ProjectId = parse_id(&id, "project")?;
    Ok(Json(sched.open_terminal(p, body(req)?).await?))
}

pub async fn close(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id: TerminalId = parse_id(&id, "terminal")?;
    sched.close_terminal(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn stop_port(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path((id, port)): Path<(String, u16)>,
) -> ApiResult<Json<Terminal>> {
    let id: TerminalId = parse_id(&id, "terminal")?;
    Ok(Json(sched.stop_terminal_port(id, port).await?))
}
