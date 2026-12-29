//! `GET /api/v1/usage`: per-harness quota & usage across the signed-in user's online nodes.

use crate::{auth::AuthUser, error::ApiResult, scheduler::Scheduler, state::AppState};
use axum::{
    Extension, Json,
    extract::{Query, State},
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::usage::UsageResponse;

#[derive(Debug, Default, Deserialize)]
pub struct UsageQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

impl UsageQuery {
    fn force_refresh(&self) -> bool {
        self.refresh
            .as_deref()
            .is_some_and(|v| matches!(v, "1" | "true" | "yes"))
    }
}

pub async fn get(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Query(q): Query<UsageQuery>,
) -> ApiResult<Json<UsageResponse>> {
    let resp = crate::usage::collect(&state, &sched, auth.user_id, q.force_refresh()).await?;
    Ok(Json(resp))
}
