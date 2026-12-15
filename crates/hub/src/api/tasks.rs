//! Tasks and Try N× ([`turnout_protocol::tasks`]); the logic is in `scheduler/tasks.rs`.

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
    ids::{BlockId, ProjectId, TrialId},
    model::Block,
    tasks::{CreateTrialRequest, KeepTryRequest, KeepTryResponse, TaskAction, TrialView},
};

/// `POST /blocks/{id}/task`.
pub async fn action(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<TaskAction>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let id: BlockId = parse_id(&id, "block")?;
    Ok(Json(sched.task_action(id, body(req)?).await?))
}

/// `POST /projects/{id}/trials`.
pub async fn create_trial(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<CreateTrialRequest>, JsonRejection>,
) -> ApiResult<Json<TrialView>> {
    let req = body(req)?;
    let pid: ProjectId = parse_id(&id, "project")?;
    let project = db::projects::get(&state.db, pid)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {pid}")))?;
    let mut chat = req.chat;
    chat.branch = chat.branch.trim().to_owned();
    chat.parent_branch = chat
        .parent_branch
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty());
    Ok(Json(sched.create_trial(&project, chat, req.agents).await?))
}

/// `GET /trials/{id}`.
pub async fn get(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TrialView>> {
    let id: TrialId = parse_id(&id, "trial")?;
    Ok(Json(sched.trial_view(id).await?))
}

/// `POST /trials/{id}/keep`.
pub async fn keep(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<KeepTryRequest>, JsonRejection>,
) -> ApiResult<Json<KeepTryResponse>> {
    let id: TrialId = parse_id(&id, "trial")?;
    let req = body(req)?;
    Ok(Json(sched.keep_try(id, req.block_id).await?))
}
