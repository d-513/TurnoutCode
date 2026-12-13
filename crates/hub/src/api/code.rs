//! `/projects/{id}/code/**` handlers; the logic is in [`crate::code`].

use super::{body, projects::project};
use crate::{
    code,
    error::{ApiErr, ApiResult},
    scheduler::{Scheduler, ops::validate_branch},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
};
use std::sync::Arc;
use turnout_protocol::api::{
    CodeDiff, CodeFile, CodeQuery, CodeTree, CommitInfo, RefreshCodeRequest,
};

type Q = Result<Query<CodeQuery>, QueryRejection>;

fn query(q: Q) -> ApiResult<CodeQuery> {
    q.map(|Query(q)| q)
        .map_err(|e| ApiErr::BadRequest(e.body_text()))
}

pub async fn files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeTree>> {
    let p = project(&state, &id).await?;
    Ok(Json(code::tree(&state, p.id, &query(q)?).await?))
}

pub async fn file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeFile>> {
    let p = project(&state, &id).await?;
    Ok(Json(code::file(&state, p.id, &query(q)?).await?))
}

pub async fn commits(
    State(state): State<AppState>,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<Vec<CommitInfo>>> {
    let p = project(&state, &id).await?;
    Ok(Json(code::commits(&state, p.id, &query(q)?).await?))
}

pub async fn diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeDiff>> {
    let p = project(&state, &id).await?;
    Ok(Json(code::diff(&state, p.id, &query(q)?).await?))
}

/// Have the node that holds the branch sync, then list the files. If it can't (offline,
/// too slow, no worktree), list what the Hub has.
pub async fn refresh(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<RefreshCodeRequest>, JsonRejection>,
) -> ApiResult<Json<CodeTree>> {
    let req = body(req)?;
    let p = project(&state, &id).await?;
    validate_branch(&req.branch)?;
    sched.sync_branch(p.id, &req.branch).await?;
    let q = CodeQuery {
        branch: Some(req.branch),
        ..Default::default()
    };
    Ok(Json(code::tree(&state, p.id, &q).await?))
}
