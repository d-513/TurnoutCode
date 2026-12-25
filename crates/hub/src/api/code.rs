//! `/projects/{id}/code/**` handlers; the logic is in [`crate::code`].

use super::{body, projects::project};
use crate::{
    auth::AuthUser,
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
    http::StatusCode,
};
use std::sync::Arc;
use turnout_protocol::api::{
    BranchQuery, CodeDiff, CodeFile, CodeQuery, CodeTree, CommitInfo, CommitOutcome, CommitRequest,
    CommitSuggestion, EditSession, OpenEditRequest, RefreshCodeRequest, SaveFilesRequest,
    SaveFilesResponse, SuggestCommitRequest,
};

type Q = Result<Query<CodeQuery>, QueryRejection>;

fn query(q: Q) -> ApiResult<CodeQuery> {
    q.map(|Query(q)| q)
        .map_err(|e| ApiErr::BadRequest(e.body_text()))
}

pub async fn files(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeTree>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(code::tree(&state, p.id, &query(q)?).await?))
}

pub async fn file(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeFile>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(code::file(&state, p.id, &query(q)?).await?))
}

pub async fn commits(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<Vec<CommitInfo>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(code::commits(&state, p.id, &query(q)?).await?))
}

pub async fn diff(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<Json<CodeDiff>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(code::diff(&state, p.id, &query(q)?).await?))
}

/// Have the node that holds the branch sync, then list the files. If it can't (offline,
/// too slow, no worktree), list what the Hub has.
pub async fn refresh(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<RefreshCodeRequest>, JsonRejection>,
) -> ApiResult<Json<CodeTree>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    validate_branch(&req.branch)?;
    sched.sync_branch(p.id, &req.branch).await?;
    let q = CodeQuery {
        branch: Some(req.branch),
        ..Default::default()
    };
    Ok(Json(code::tree(&state, p.id, &q).await?))
}

pub async fn open_edit(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<OpenEditRequest>, JsonRejection>,
) -> ApiResult<Json<EditSession>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.open_edit(p.id, &req.branch).await?))
}

pub async fn save(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, session)): Path<(String, String)>,
    req: Result<Json<SaveFilesRequest>, JsonRejection>,
) -> ApiResult<Json<SaveFilesResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.save_files(p.id, &session, req.edits).await?))
}

pub async fn close_edit(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, session)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let p = project(&state, auth.user_id, &id).await?;
    sched.close_edit(p.id, &session).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn commit(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<CommitRequest>, JsonRejection>,
) -> ApiResult<Json<CommitOutcome>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.commit_code(p.id, req).await?))
}

pub async fn cancel_commit(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Result<Query<BranchQuery>, QueryRejection>,
) -> ApiResult<StatusCode> {
    let Query(q) = q.map_err(|e| ApiErr::BadRequest(e.body_text()))?;
    let p = project(&state, auth.user_id, &id).await?;
    validate_branch(&q.branch)?;
    sched.cancel_commit(p.id, &q.branch).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn suggest_commit(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<SuggestCommitRequest>, JsonRejection>,
) -> ApiResult<Json<CommitSuggestion>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.suggest_commit(p.id, &req.branch).await?))
}
