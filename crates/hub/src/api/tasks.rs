//! Tasks ([`turnout_protocol::tasks`]); the logic is in `scheduler/tasks.rs`.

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
use std::sync::Arc;
use turnout_protocol::{ids::BlockId, model::Block, tasks::TaskAction};

/// `POST /blocks/{id}/task`.
pub async fn action(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<TaskAction>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let id: BlockId = parse_id(&id, "block")?;
    db::blocks::get_owned(&state.db, id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))?;
    Ok(Json(sched.task_action(id, body(req)?).await?))
}
