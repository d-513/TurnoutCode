//! `/projects/{id}/apps`, `/apps/runs/**` handlers (scoped per user).

use super::{body, parse_id};
use crate::{
    apps,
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
    apps::{AppOutput, AppRun, ProjectApps, StartAppRequest},
    desktop::{DesktopState, DesktopTakeRequest},
    ids::{ProjectId, RunId, UserId},
};

#[derive(Debug, Deserialize)]
pub struct AppsQuery {
    /// Branches to show besides the usual ones, comma separated.
    pub branches: Option<String>,
}

fn run_id(id: &str) -> ApiResult<RunId> {
    parse_id(id, "run")
}

async fn require_owned_run(state: &AppState, owner: UserId, id: RunId) -> ApiResult<RunId> {
    let run = state
        .apps
        .get(id)
        .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))?;
    if !db::projects::is_owned(&state.db, run.project_id, owner).await? {
        return Err(ApiErr::NotFound(format!("run {id}")));
    }
    Ok(id)
}

pub async fn project(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<AppsQuery>,
) -> ApiResult<Json<ProjectApps>> {
    let p: ProjectId = parse_id(&id, "project")?;
    let project = db::projects::get_owned(&state.db, p, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
    let asked: Vec<String> = q
        .branches
        .iter()
        .flat_map(|b| b.split(','))
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty())
        .take(50)
        .collect();
    Ok(Json(
        apps::project_apps(&state, p, &project.default_branch, &asked).await?,
    ))
}

pub async fn start(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<StartAppRequest>, JsonRejection>,
) -> ApiResult<Json<AppRun>> {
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
    Ok(Json(sched.start_app(p, req).await?))
}

pub async fn stop(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AppRun>> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    Ok(Json(sched.stop_app(id, false).await?))
}

pub async fn restart(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AppRun>> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    Ok(Json(sched.restart_app(id).await?))
}

pub async fn forget(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    sched.stop_app(id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn output(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AppOutput>> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    state
        .apps
        .output_of(id)
        .map(Json)
        .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))
}

pub async fn stop_port(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, port)): Path<(String, u16)>,
) -> ApiResult<Json<AppRun>> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    Ok(Json(sched.stop_app_port(id, port).await?))
}

pub async fn take_desktop(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<DesktopTakeRequest>, JsonRejection>,
) -> ApiResult<Json<DesktopState>> {
    let id = require_owned_run(&state, auth.user_id, run_id(&id)?).await?;
    let req = body(req)?;
    Ok(Json(
        sched.take_app_desktop(id, req.taken, req.focus).await?,
    ))
}
