//! HTTP handlers for `/projects/{project_id}/codegraph/...` and cross-project `/codegraph/...`.

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use serde::Deserialize;
use turnout_protocol::{
    codegraph::{
        CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphRepoSummary, CodeGraphStatus,
        ImportScipResponse, TriggerCodeGraphIndexRequest, UpdateCodeGraphConfigRequest,
    },
    ids::{ProjectId, UserId},
};

#[derive(Deserialize)]
pub struct ScipQuery {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub tool: Option<String>,
}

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

pub async fn import_scip(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<ScipQuery>,
    bytes: Bytes,
) -> ApiResult<Json<ImportScipResponse>> {
    let project_id = owned_project_id(&state, auth.user_id, &id).await?;
    if bytes.is_empty() {
        return Err(ApiErr::BadRequest("SCIP payload is empty".into()));
    }
    Ok(Json(
        state
            .codegraph
            .import_scip(
                &state,
                project_id,
                &bytes,
                q.tool.as_deref(),
                q.branch.as_deref(),
            )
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
    if req.cross_project || req.project.is_some() {
        Ok(Json(
            state
                .codegraph
                .query_cross_project(&state, auth.user_id, Some(project_id), true, &req)
                .await?,
        ))
    } else {
        Ok(Json(
            state
                .codegraph
                .query_project(&state, project_id, &req)
                .await?,
        ))
    }
}

pub async fn list_repos(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<CodeGraphRepoSummary>>> {
    Ok(Json(
        state
            .codegraph
            .list_repos(&state, auth.user_id, None)
            .await?,
    ))
}

pub async fn query_global(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<CodeGraphQueryRequest>, JsonRejection>,
) -> ApiResult<Json<CodeGraphQueryResponse>> {
    let req = body(req)?;
    Ok(Json(
        state
            .codegraph
            .query_cross_project(&state, auth.user_id, None, true, &req)
            .await?,
    ))
}
