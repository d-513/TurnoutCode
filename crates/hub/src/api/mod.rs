//! axum router for `/api/v1` (contract: `turnout_protocol::api`). OWNER: W2.
//! W3's `proxy::routes()` (PTY/VNC WebSockets) and preview host routing are merged here.

use crate::state::AppState;
use axum::{Json, Router, routing::get};
use turnout_protocol::api::{API_PREFIX, HealthResponse, routes};

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route(routes::HEALTH, get(health))
        // TODO(W2): auth, projects, blocks, nodes, leases, prs, harness-profiles, ws
        .merge(crate::proxy::api_routes());

    Router::new()
        .nest(API_PREFIX, api)
        .merge(crate::proxy::preview_routes())
        .with_state(state)
    // TODO(W2): CORS (config.cors_origins), tracing layer, static PWA from config.web_dist
}

async fn health(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").into(),
        endpoint_id: Some(state.nodes.hub_endpoint_id()),
    })
}
