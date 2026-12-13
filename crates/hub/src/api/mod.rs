//! axum router for `/api/v1` (contract: `turnout_protocol::api`). OWNER: W2.
//!
//! * Settings: `GET`/`PATCH /settings` (`crate::settings`, table `hub_settings`).
//! * Public: `GET /health`, `POST /auth/login`. Everything else (incl. `/ws` and W3's
//!   `proxy::api_routes()` PTY/VNC sockets) sits behind `auth::require_auth`.
//! * Handlers reach the shared [`Scheduler`] through an `Extension<Arc<Scheduler>>`.
//! * Outside `/api/v1`: W3's host-based preview routes, then the PWA from
//!   `config.web_dist` as the router fallback (SPA: unknown paths serve `index.html`).

mod access;
mod blocks;
mod code;
pub mod harness;
mod nodes;
mod projects;
mod settings;

use crate::{
    auth,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
    ws,
};
use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderValue, Method, header},
    middleware,
    routing::{delete, get, patch, post},
};
use std::{str::FromStr, sync::Arc};
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use turnout_protocol::api::{API_PREFIX, HealthResponse, routes};

/// Router with its own [`Scheduler`] (tests / tools). The Hub binary uses [`router_with`]
/// so HTTP and iroh share one scheduler instance.
pub fn router(state: AppState) -> Router {
    let sched = Arc::new(Scheduler::new(state.clone()));
    router_with(state, sched)
}

pub fn router_with(state: AppState, sched: Arc<Scheduler>) -> Router {
    let protected = Router::new()
        .route(routes::PROJECTS, get(projects::list).post(projects::create))
        .route(
            routes::PROJECT,
            get(projects::get_one)
                .patch(projects::update)
                .delete(projects::delete),
        )
        .route(routes::PROJECT_COMPARE, get(projects::compare))
        .route(routes::PROJECT_MERGE, post(projects::merge))
        .route(routes::PROJECT_BRANCHES, post(projects::create_branch))
        .route(routes::PROJECT_PULL, post(projects::pull))
        .route(routes::PROJECT_PUSH, post(projects::push))
        .route(routes::PROJECT_CODE_FILES, get(code::files))
        .route(routes::PROJECT_CODE_FILE, get(code::file))
        .route(routes::PROJECT_CODE_COMMITS, get(code::commits))
        .route(routes::PROJECT_CODE_DIFF, get(code::diff))
        .route(routes::PROJECT_CODE_REFRESH, post(code::refresh))
        .route(routes::PROJECT_SYNC, post(projects::sync))
        .route(routes::PROJECT_GRAPH, get(projects::graph))
        .route(
            routes::PROJECT_BLOCKS,
            get(blocks::list).post(blocks::create),
        )
        .route(routes::PROJECT_PRS, get(projects::prs))
        .route(routes::PROJECT_PR_ACTION, post(projects::pr_action))
        .route(routes::PROJECT_FORCE_UNLOCK, post(projects::force_unlock))
        .route(routes::BLOCK, get(blocks::detail).patch(blocks::update))
        .route(routes::BLOCK_ACTIONS, post(blocks::action))
        .route(routes::BLOCK_PROMPT, post(blocks::prompt))
        .route(routes::BLOCK_EVENTS, get(blocks::events))
        .route(routes::NODES, get(nodes::list))
        .route(routes::NODE_JOIN_TOKENS, post(nodes::join_token))
        .route(routes::NODE_PROVISION, post(nodes::provision))
        .route(routes::NODE_DESTROY, post(nodes::destroy))
        .route(routes::NODE_DRAIN, post(nodes::drain))
        .route(routes::NODE_PROVIDERS, get(nodes::providers))
        .route(routes::NODE_AGENT_CONFIG, get(access::scan))
        .route(routes::NODE_AGENT_CONFIG_IMPORT, post(access::import))
        .route(routes::AGENT_ACCESS, get(access::list))
        .route(routes::AGENT_ACCESS_HARNESS, patch(access::update))
        .route(routes::AGENT_ACCESS_SYNC, get(access::sync))
        .route(routes::AGENT_ACCESS_ENTRY, get(access::entry))
        .route(
            routes::HARNESS_PROFILES,
            get(harness::list).post(harness::upsert),
        )
        .route(routes::HARNESS_PROFILE, delete(harness::delete))
        .route(routes::SETTINGS, get(settings::get).patch(settings::update))
        .route(routes::WS, get(ws::ws_handler))
        .merge(crate::proxy::api_routes())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        .layer(Extension(sched));

    let api = Router::new()
        .route(routes::HEALTH, get(health))
        .route(routes::LOGIN, post(auth::login))
        .merge(protected);

    // W3's `preview_routes()` owns the root fallback (host-based previews + SPA from
    // `config.web_dist`); do not add another fallback here or previews break.
    Router::new()
        .nest(API_PREFIX, api)
        .merge(crate::proxy::preview_routes())
        .layer(cors(&state))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn cors(state: &AppState) -> CorsLayer {
    let origins: Vec<HeaderValue> = state
        .config
        .cors_origins
        .iter()
        .map(|o| o.trim())
        .filter(|o| !o.is_empty())
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").into(),
        endpoint_id: Some(state.nodes.hub_endpoint_id()),
    })
}

/// JSON body -> `ApiError` (`bad_request`) instead of axum's plain-text rejection.
pub(crate) fn body<T>(r: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    r.map(|Json(v)| v)
        .map_err(|e| ApiErr::BadRequest(e.body_text()))
}

/// Parse a path id -> `bad_request` on malformed UUIDs.
pub(crate) fn parse_id<T: FromStr>(s: &str, what: &str) -> ApiResult<T> {
    s.parse()
        .map_err(|_| ApiErr::BadRequest(format!("invalid {what} id {s:?}")))
}
