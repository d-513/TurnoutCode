//! Undo points of a branch and history rewritten on origin (scoped per user).

use super::{body, projects::project};
use crate::{auth::AuthUser, error::ApiResult, scheduler::Scheduler, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::api::{
    GoBackRequest, ResolveRewriteRequest, ResolveRewriteResponse, UndoPoint,
};

#[derive(Debug, Deserialize)]
pub struct BranchQuery {
    pub branch: String,
}

pub async fn undo_points(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<BranchQuery>,
) -> ApiResult<Json<Vec<UndoPoint>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.undo_points(p.id, q.branch.trim()).await?))
}

pub async fn go_back(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<GoBackRequest>, JsonRejection>,
) -> ApiResult<Json<Vec<UndoPoint>>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.go_back(p.id, req).await?))
}

pub async fn resolve_rewrite(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<ResolveRewriteRequest>, JsonRejection>,
) -> ApiResult<Json<ResolveRewriteResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.resolve_rewrite(p.id, req).await?))
}
