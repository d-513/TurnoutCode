//! Tasks ([`turnout_protocol::tasks`]); the logic is in `scheduler/tasks.rs`.

use super::{body, parse_id};
use crate::{error::ApiResult, scheduler::Scheduler};
use axum::{
    Extension, Json,
    extract::{Path, rejection::JsonRejection},
};
use std::sync::Arc;
use turnout_protocol::{ids::BlockId, model::Block, tasks::TaskAction};

/// `POST /blocks/{id}/task`.
pub async fn action(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<TaskAction>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let id: BlockId = parse_id(&id, "block")?;
    Ok(Json(sched.task_action(id, body(req)?).await?))
}
