//! HTTP handlers for `/projects/{project_id}/codegraph/...`.

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
};
use turnout_protocol::{
    codegraph::{
        CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphStatus,
        TriggerCodeGraphIndexRequest, UpdateCodeGraphConfigRequest,
    },
    ids::{ProjectId, UserId},
};

async fn owned_project_id(state: &AppState, owner: UserId, id: &str) -> ApiResult<ProjectId> {
    let project_id: ProjectId = parse_id(id, "project")?;
    if !db::projects::is_owned(&state.db, project_id, owner).await? {
        return Err(ApiErr::NotFound(format!("project {project_id}")));
    }
    Ok(project_id)
}

pub async fn status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<CodeGraphStatus>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    Ok(Json(state.codegraph.status(&state, project_id).await?))
}

pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateCodeGraphConfigRequest>, JsonRejection>,
) -> ApiResult<Json<CodeGraphStatus>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    let req = body(req)?;
    Ok(Json(
        state
            .codegraph
            .update_config(&state, project_id, req)
            .await?,
    ))
}

pub async fn clear(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<CodeGraphStatus>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    Ok(Json(
        state.codegraph.clear_project(&state, project_id).await?,
    ))
}

pub async fn trigger_index(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<TriggerCodeGraphIndexRequest>, JsonRejection>,
) -> ApiResult<Json<CodeGraphStatus>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    let req = body(req)?;
    Ok(Json(
        state
            .codegraph
            .index_project_now(&state, project_id, req.branch.as_deref(), req.force)
            .await?,
    ))
}

pub async fn query_project(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<CodeGraphQueryRequest>, JsonRejection>,
) -> ApiResult<Json<CodeGraphQueryResponse>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    let req = body(req)?;
    Ok(Json(
        state
            .codegraph
            .query_project(&state, project_id, &req)
            .await?,
    ))
}
