//! `/sandbox-backends/**` and `/guest/turnoutd` (see `turnout_protocol::sandboxes`).

use super::body;
use crate::{
    crypto, db,
    error::{ApiErr, ApiResult},
    sandboxes::guest,
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, header},
    response::IntoResponse,
};
use std::sync::Arc;
use turnout_protocol::{
    model::Node,
    now_ms,
    sandboxes::{
        BackendTestResult, CreateSandboxBackendRequest, ProvisionSandboxRequest, SandboxBackend,
        UpdateSandboxBackendRequest,
    },
};

pub async fn list(
    Extension(sched): Extension<Arc<Scheduler>>,
) -> ApiResult<Json<Vec<SandboxBackend>>> {
    Ok(Json(sched.sandbox_backends().await?))
}

pub async fn create(
    Extension(sched): Extension<Arc<Scheduler>>,
    req: Result<Json<CreateSandboxBackendRequest>, JsonRejection>,
) -> ApiResult<Json<SandboxBackend>> {
    Ok(Json(sched.create_sandbox_backend(body(req)?).await?))
}

pub async fn update(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<UpdateSandboxBackendRequest>, JsonRejection>,
) -> ApiResult<Json<SandboxBackend>> {
    Ok(Json(sched.update_sandbox_backend(&id, body(req)?).await?))
}

pub async fn delete(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<SandboxBackend>> {
    Ok(Json(sched.delete_sandbox_backend(&id).await?))
}

pub async fn test(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<BackendTestResult>> {
    Ok(Json(sched.test_sandbox_backend(&id).await?))
}

pub async fn provision(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<ProvisionSandboxRequest>, JsonRejection>,
) -> ApiResult<Json<Node>> {
    let req = body(req)?;
    // Takes minutes. Detached, so closing the tab doesn't abandon a half-made guest.
    tokio::spawn(async move { sched.provision_sandbox(&id, req).await })
        .await
        .map_err(|e| ApiErr::Internal(e.into()))?
        .map(Json)
}

#[derive(serde::Deserialize)]
pub struct ArchQuery {
    arch: String,
}

/// The guest daemon, for a sandbox holding a join token it hasn't used yet.
pub async fn guest_turnoutd(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ArchQuery>,
) -> ApiResult<impl IntoResponse> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(ApiErr::Unauthorized)?;
    if !db::join_tokens::is_usable(&state.db, &crypto::hash_token(token.trim()), now_ms()).await? {
        return Err(ApiErr::Unauthorized);
    }
    let tar = guest::daemon_tar(state.config.guest_daemon_dir.as_deref(), &q.arch)
        .await
        .map_err(|e| ApiErr::NotFound(format!("{e:#}")))?;
    Ok((
        [(header::CONTENT_TYPE, "application/x-tar")],
        tar.as_ref().clone(),
    ))
}
