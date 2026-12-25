//! `/projects/{id}/dashboards/**` (scoped per user).

use super::{body, projects::project};
use crate::{auth::AuthUser, error::ApiResult, scheduler::Scheduler, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use std::sync::Arc;
use turnout_protocol::dashboards::{
    CallDashboardRequest, Dashboard, DashboardLogLine, DashboardResult, DashboardViewUrl,
    UpdateDashboardRequest,
};

pub async fn list(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Dashboard>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.dashboards_of(p.id).await?))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, name)): Path<(String, String)>,
    req: Result<Json<UpdateDashboardRequest>, JsonRejection>,
) -> ApiResult<Json<Dashboard>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.dashboard_update(p.id, &name, req).await?))
}

pub async fn call(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, name)): Path<(String, String)>,
    req: Result<Json<CallDashboardRequest>, JsonRejection>,
) -> ApiResult<Json<DashboardResult>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.dashboard_call(p.id, &name, req).await?))
}

pub async fn view(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<DashboardViewUrl>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.dashboard_view(p.id, &name).await?))
}

pub async fn log(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<Vec<DashboardLogLine>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.dashboard_log(p.id, &name).await?))
}

pub async fn delete_data(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let p = project(&state, auth.user_id, &id).await?;
    sched.dashboard_delete_data(p.id, &name).await?;
    Ok(StatusCode::NO_CONTENT)
}
