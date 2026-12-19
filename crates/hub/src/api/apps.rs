//! `/projects/{id}/apps`, `/apps/runs/**` handlers (`protocol/src/apps.rs`).

use super::{body, parse_id};
use crate::{
    apps, db,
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
    ids::{ProjectId, RunId},
};

#[derive(Debug, Deserialize)]
pub struct AppsQuery {
    /// Branches to show besides the usual ones, comma separated.
    pub branches: Option<String>,
}

fn run_id(id: &str) -> ApiResult<RunId> {
    parse_id(id, "run")
}

pub async fn project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<AppsQuery>,
) -> ApiResult<Json<ProjectApps>> {
    let p: ProjectId = parse_id(&id, "project")?;
    let project = db::projects::get(&state.db, p)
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
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<StartAppRequest>, JsonRejection>,
) -> ApiResult<Json<AppRun>> {
    let p: ProjectId = parse_id(&id, "project")?;
    Ok(Json(sched.start_app(p, body(req)?).await?))
}

pub async fn stop(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<AppRun>> {
    Ok(Json(sched.stop_app(run_id(&id)?, false).await?))
}

pub async fn restart(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<AppRun>> {
    Ok(Json(sched.restart_app(run_id(&id)?).await?))
}

pub async fn forget(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    sched.stop_app(run_id(&id)?, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn output(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<AppOutput>> {
    let id = run_id(&id)?;
    state
        .apps
        .output_of(id)
        .map(Json)
        .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))
}

pub async fn stop_port(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path((id, port)): Path<(String, u16)>,
) -> ApiResult<Json<AppRun>> {
    Ok(Json(sched.stop_app_port(run_id(&id)?, port).await?))
}
