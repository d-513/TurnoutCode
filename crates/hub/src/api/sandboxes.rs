//! `/sandbox-backends/**` and `/guest/turnoutd` (scoped per user).

use super::body;
use crate::{
    auth::AuthUser,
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
    auth: AuthUser,
) -> ApiResult<Json<Vec<SandboxBackend>>> {
    Ok(Json(sched.sandbox_backends_for(auth.user_id).await?))
}

pub async fn create(
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    req: Result<Json<CreateSandboxBackendRequest>, JsonRejection>,
) -> ApiResult<Json<SandboxBackend>> {
    let req = body(req)?;
    if matches!(req.route, turnout_protocol::sandboxes::BackendRoute::Direct) {
        auth.require_admin()?;
    }
    Ok(Json(
        sched.create_sandbox_backend_for(auth.user_id, req).await?,
    ))
}

pub async fn update(
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateSandboxBackendRequest>, JsonRejection>,
) -> ApiResult<Json<SandboxBackend>> {
    let req = body(req)?;
    if matches!(
        req.route,
        Some(turnout_protocol::sandboxes::BackendRoute::Direct)
    ) {
        auth.require_admin()?;
    }
    Ok(Json(
        sched
            .update_sandbox_backend_for(auth.user_id, &id, req)
            .await?,
    ))
}

pub async fn delete(
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<SandboxBackend>> {
    Ok(Json(
        sched.delete_sandbox_backend_for(auth.user_id, &id).await?,
    ))
}

pub async fn test(
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<BackendTestResult>> {
    Ok(Json(
        sched.test_sandbox_backend_for(auth.user_id, &id).await?,
    ))
}

pub async fn provision(
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<ProvisionSandboxRequest>, JsonRejection>,
) -> ApiResult<Json<Node>> {
    let req = body(req)?;
    let owner = auth.user_id;
    // Takes minutes. Detached, so closing the tab doesn't abandon a half-made guest.
    tokio::spawn(async move { sched.provision_sandbox_for(owner, &id, req).await })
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
    struct ArcBytes(Arc<Vec<u8>>);
    impl AsRef<[u8]> for ArcBytes {
        fn as_ref(&self) -> &[u8] {
            self.0.as_slice()
        }
    }
    let tar = guest::daemon_tar(state.config.guest_daemon_dir.as_deref(), &q.arch)
        .await
        .map_err(|e| ApiErr::NotFound(format!("{e:#}")))?;
    Ok((
        [(header::CONTENT_TYPE, "application/x-tar")],
        axum::body::Bytes::from_owner(ArcBytes(tar)),
    ))
}
