//! `/harness-profiles` handlers (scoped per user). Secrets are encrypted with `crypto` and never returned.

use super::body;
use super::parse_id;
use crate::{
    auth::AuthUser,
    crypto, db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
};
use turnout_protocol::{
    ids::{HarnessProfileId, UserId},
    model::HarnessProfileMeta,
    now_ms,
};

pub use turnout_protocol::api::UpsertHarnessProfileRequest;

pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<HarnessProfileMeta>>> {
    Ok(Json(db::harness::list_meta(&state.db, auth.user_id).await?))
}

pub async fn upsert(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<UpsertHarnessProfileRequest>, JsonRejection>,
) -> ApiResult<Json<HarnessProfileMeta>> {
    let req = body(req)?;
    Ok(Json(upsert_profile(&state, auth.user_id, req).await?))
}

pub async fn upsert_profile(
    state: &AppState,
    owner: UserId,
    req: UpsertHarnessProfileRequest,
) -> ApiResult<HarnessProfileMeta> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr::BadRequest("name must not be empty".into()));
    }
    let key = crypto::SecretKey::from_hex(&state.config.secret_key)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("TURNOUT_SECRET_KEY: {e}")))?;
    let id = db::harness::get_meta_by_name(&state.db, owner, name)
        .await?
        .map_or_else(HarnessProfileId::new, |m| m.id);
    let blob = crypto::encrypt_profile(&key, id, &req.secret)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))?;
    let now = now_ms();
    let mut tx = db::begin_write(&state.db).await?;
    db::harness::upsert(&mut *tx, owner, id, name, &blob, now).await?;
    for h in &req.bind_harnesses {
        db::harness::bind(&mut *tx, owner, *h, id).await?;
    }
    tx.commit().await?;
    Ok(HarnessProfileMeta {
        id,
        name: name.to_owned(),
        updated_at: now,
    })
}

/// `DELETE /harness-profiles/{profile_id}`: remove a profile; `harness_profile_bindings`
/// rows pointing at it cascade (FK `ON DELETE CASCADE`). Returns the deleted meta.
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<HarnessProfileMeta>> {
    let id: HarnessProfileId = parse_id(&id, "harness profile")?;
    let mut tx = db::begin_write(&state.db).await?;
    let meta = db::harness::get_meta(&mut *tx, auth.user_id, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("harness profile {id}")))?;
    db::harness::delete(&mut *tx, auth.user_id, id).await?;
    tx.commit().await?;
    Ok(Json(meta))
}
