//! axum router for `/api/v1` (contract: `turnout_protocol::api`). OWNER: W2.
//!
//! * Settings: `GET`/`PATCH /settings` (`crate::settings`, table `hub_settings`).
//! * Public: `GET /health`, `POST /auth/login`, `GET /artifacts/view/{token}/{*path}`, `GET /dashboards/view/{token}/…`. Everything else (incl. `/ws` and W3's
//!   `proxy::api_routes()` PTY/VNC sockets) sits behind `auth::require_auth`.
//! * Handlers reach the shared [`Scheduler`] through an `Extension<Arc<Scheduler>>`.
//! * Outside `/api/v1`: W3's host-based preview routes, then the PWA from
//!   `config.web_dist` as the router fallback (SPA: unknown paths serve `index.html`).

pub(crate) mod access;
mod apps;
mod artifacts;
mod blocks;
mod code;
mod codegraph;
mod commands;
mod credentials;
mod dashboards;
mod git_hosts;
pub mod harness;
mod history;
mod media;
mod nodes;
pub(crate) mod projects;
mod sandboxes;
mod settings;
mod tasks;
mod terminals;
mod usage;
mod users;
mod voice;

use crate::{
    auth,
    error::{ApiErr, ApiResult},
    mcp, oauth, oidc,
    scheduler::Scheduler,
    state::AppState,
    ws,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderName, HeaderValue, Method, header},
    middleware,
    routing::{delete, get, patch, post, put},
};
use std::{str::FromStr, sync::Arc};
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use turnout_protocol::{
    api::{API_PREFIX, HealthResponse, routes},
    codegraph::routes as cg_routes,
    commands::routes as cmd_routes,
    oauth::routes as oauth_routes,
    sandboxes::routes as sb_routes,
    usage::routes as usage_routes,
};

/// Router with its own [`Scheduler`] (tests / tools). The Hub binary uses [`router_with`]
/// so HTTP and iroh share one scheduler instance.
pub fn router(state: AppState) -> Router {
    let sched = Arc::new(Scheduler::new(state.clone()));
    router_with(state, sched)
}

pub fn router_with(state: AppState, sched: Arc<Scheduler>) -> Router {
    let protected = Router::new()
        .route(routes::AUTH_LOGOUT, post(auth::logout))
        .route(routes::AUTH_ME, get(auth::me).patch(auth::update_me))
        .route(routes::AUTH_PASSWORD, put(auth::change_password))
        .route(
            routes::AUTH_TOKENS,
            get(auth::list_tokens).post(auth::create_token),
        )
        .route(routes::AUTH_TOKEN, delete(auth::delete_token))
        .route(
            oauth_routes::OAUTH_AUTHORIZE_INFO,
            get(oauth::authorize_info),
        )
        .route(
            oauth_routes::OAUTH_AUTHORIZE_DECISION,
            post(oauth::authorize_decision),
        )
        .route(oauth_routes::OAUTH_GRANTS, get(oauth::list_grants))
        .route(oauth_routes::OAUTH_GRANT, delete(oauth::revoke_grant))
        .route(routes::USERS, get(users::list).post(users::create))
        .route(
            routes::USER,
            get(users::get_one)
                .patch(users::update)
                .delete(users::delete),
        )
        .route(routes::PROJECTS, get(projects::list).post(projects::create))
        .route(
            routes::PROJECT,
            get(projects::get_one)
                .patch(projects::update)
                .delete(projects::delete),
        )
        .route(routes::PROJECT_MERGE_PREVIEW, post(projects::merge_preview))
        .route(routes::PROJECT_FOLLOW, put(projects::follow))
        .route(routes::PROJECT_ARCHIVE, put(projects::archive))
        .route(routes::PROJECT_MERGE, post(projects::merge))
        .route(routes::PROJECT_BRANCHES, post(projects::create_branch))
        .route(routes::PROJECT_BRANCH_USAGE, get(projects::branch_usage))
        .route(
            routes::PROJECT_BRANCH_DELETE,
            post(projects::delete_branches),
        )
        .route(routes::PROJECT_PULL, post(projects::pull))
        .route(routes::PROJECT_RESTACK, post(projects::restack))
        .route(routes::PROJECT_PUSH, post(projects::push))
        .route(
            routes::PROJECT_UNDO,
            get(history::undo_points).post(history::go_back),
        )
        .route(routes::PROJECT_REWRITTEN, post(history::resolve_rewrite))
        .route(routes::PROJECT_CODE_FILES, get(code::files))
        .route(routes::PROJECT_CODE_FILE, get(code::file))
        .route(routes::PROJECT_CODE_COMMITS, get(code::commits))
        .route(routes::PROJECT_CODE_DIFF, get(code::diff))
        .route(routes::PROJECT_CODE_REFRESH, post(code::refresh))
        .route(routes::PROJECT_CODE_EDIT, post(code::open_edit))
        .route(
            routes::PROJECT_CODE_EDIT_SESSION,
            // Escaped, a text takes up to six times its size.
            post(code::save)
                .delete(code::close_edit)
                .layer(DefaultBodyLimit::max(6 * crate::edit::MAX_SAVE)),
        )
        .route(
            routes::PROJECT_CODE_COMMIT,
            post(code::commit).delete(code::cancel_commit),
        )
        .route(
            routes::PROJECT_CODE_COMMIT_SUGGEST,
            post(code::suggest_commit),
        )
        .route(routes::PROJECT_ARTIFACTS, get(artifacts::list))
        .route(
            routes::PROJECT_ARTIFACT_FILE,
            get(artifacts::file)
                .put(artifacts::put)
                .delete(artifacts::delete)
                .layer(DefaultBodyLimit::max(
                    turnout_protocol::artifacts::MAX_FILE_BYTES as usize + 1,
                )),
        )
        .route(routes::PROJECT_ARTIFACT_MOVE, post(artifacts::move_to))
        .route(routes::PROJECT_ARTIFACT_VIEW, post(artifacts::view_url))
        .route(routes::PROJECT_DASHBOARDS, get(dashboards::list))
        .route(routes::PROJECT_DASHBOARD, patch(dashboards::update))
        .route(routes::PROJECT_DASHBOARD_CALL, post(dashboards::call))
        .route(routes::PROJECT_DASHBOARD_VIEW, post(dashboards::view))
        .route(routes::PROJECT_DASHBOARD_LOG, get(dashboards::log))
        .route(
            routes::PROJECT_DASHBOARD_DATA,
            delete(dashboards::delete_data),
        )
        .route(
            cg_routes::PROJECT_CODEGRAPH,
            get(codegraph::status)
                .patch(codegraph::update)
                .delete(codegraph::clear),
        )
        .route(
            cg_routes::PROJECT_CODEGRAPH_INDEX,
            post(codegraph::trigger_index),
        )
        .route(
            cg_routes::PROJECT_CODEGRAPH_QUERY,
            post(codegraph::query_project),
        )
        .route(routes::PROJECT_SYNC, post(projects::sync))
        .route(routes::PROJECT_BRANCH_SYNC, get(projects::branch_sync))
        .route(routes::PROJECT_GRAPH, get(projects::graph))
        .route(routes::PROJECT_GRAPH_COMMITS, post(projects::graph_commits))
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
        .route(
            routes::BLOCK_REWIND,
            get(blocks::rewind_preview).post(blocks::rewind),
        )
        .route(routes::BLOCK_PIN, put(blocks::pin).delete(blocks::unpin))
        .route(routes::BLOCK_STEER, post(blocks::steer))
        .route(routes::BLOCK_MEDIA, get(media::get))
        .route(routes::BLOCK_EVENTS, get(blocks::events))
        .route(routes::BLOCK_TASK, post(tasks::action))
        .route(routes::BLOCK_PORT_STOP, post(blocks::stop_port))
        .route(routes::BLOCK_BG_OUTPUT, get(blocks::bg_output))
        .route(routes::BLOCK_BG_STOP, post(blocks::bg_stop))
        .route(routes::BLOCK_DESKTOP_TAKE, post(blocks::take_desktop))
        .route(routes::PROJECT_APPS, get(apps::project))
        .route(routes::PROJECT_APP_RUNS, post(apps::start))
        .route(routes::APP_RUN, delete(apps::forget))
        .route(routes::APP_RUN_STOP, post(apps::stop))
        .route(routes::APP_RUN_RESTART, post(apps::restart))
        .route(routes::APP_RUN_OUTPUT, get(apps::output))
        .route(routes::APP_RUN_PORT_STOP, post(apps::stop_port))
        .route(routes::APP_RUN_DESKTOP_TAKE, post(apps::take_desktop))
        .route(
            routes::PROJECT_TERMINALS,
            get(terminals::of_branch).post(terminals::open),
        )
        .route(routes::TERMINAL, delete(terminals::close))
        .route(routes::TERMINAL_PORT_STOP, post(terminals::stop_port))
        .route(routes::BLOCK_FAMILY_CONTINUE, post(blocks::continue_family))
        .route(cmd_routes::AGENT_COMMANDS, get(commands::list))
        .route(
            turnout_protocol::models::routes::AGENT_MODELS,
            get(commands::models),
        )
        .route(cmd_routes::BLOCK_CLEAR, post(commands::clear))
        .route(routes::NODES, get(nodes::list))
        .route(routes::NODE_JOIN_TOKENS, post(nodes::join_token))
        .route(routes::NODE_LINKS, get(nodes::links))
        .route(routes::NODE_DESTROY, post(nodes::destroy))
        .route(routes::NODE_START, post(nodes::start))
        .route(routes::NODE_STOP, post(nodes::stop))
        .route(routes::NODE_DRAIN, post(nodes::drain))
        .route(
            routes::NODE_CONFIG,
            get(nodes::get_config).patch(nodes::update_config),
        )
        .route(
            sb_routes::SANDBOX_BACKENDS,
            get(sandboxes::list).post(sandboxes::create),
        )
        .route(
            sb_routes::SANDBOX_BACKEND,
            patch(sandboxes::update).delete(sandboxes::delete),
        )
        .route(sb_routes::SANDBOX_BACKEND_TEST, post(sandboxes::test))
        .route(
            sb_routes::SANDBOX_BACKEND_PROVISION,
            post(sandboxes::provision),
        )
        .route(routes::NODE_AGENT_CONFIG, get(access::scan))
        .route(routes::NODE_AGENT_CONFIG_IMPORT, post(access::import))
        .route(routes::AGENT_ACCESS, get(access::list))
        .route(
            routes::AGENT_ACCESS_SHARED,
            get(access::get_shared).patch(access::update_shared),
        )
        .route(
            routes::CREDENTIALS,
            get(credentials::list).post(credentials::create),
        )
        .route(routes::CREDENTIAL_PRESETS, get(credentials::presets))
        .route(
            routes::CREDENTIAL,
            put(credentials::update).delete(credentials::delete),
        )
        .route(routes::CREDENTIAL_LOGIN, get(credentials::login))
        .route(routes::CREDENTIAL_CHECK, post(credentials::check))
        .route(
            routes::CREDENTIAL_REMOVE,
            post(credentials::remove_everywhere),
        )
        .route(routes::BLOCK_CREDENTIAL_REQUEST, post(credentials::answer))
        .route(routes::AGENT_ACCESS_HARNESS, patch(access::update))
        .route(routes::AGENT_ACCESS_SYNC, get(access::sync))
        .route(routes::AGENT_ACCESS_ENTRY, get(access::entry))
        .route(usage_routes::USAGE, get(usage::get))
        .route(
            routes::HARNESS_PROFILES,
            get(harness::list).post(harness::upsert),
        )
        .route(routes::HARNESS_PROFILE, delete(harness::delete))
        .route(routes::SETTINGS, get(settings::get).patch(settings::update))
        .route(
            routes::GIT_HOSTS,
            get(git_hosts::list).post(git_hosts::upsert),
        )
        .route(routes::GIT_HOST, delete(git_hosts::delete))
        .route(routes::GIT_HOST_CHECK, post(git_hosts::check))
        .route(
            routes::GIT_SSH_KEY,
            get(git_hosts::ssh_key)
                .put(git_hosts::set_ssh_key)
                .delete(git_hosts::delete_ssh_key),
        )
        .route(routes::VOICE, get(voice::get).put(voice::put))
        .route(
            routes::VOICE_TRANSCRIBE,
            post(voice::transcribe).layer(DefaultBodyLimit::max(
                turnout_protocol::voice::MAX_AUDIO_BYTES,
            )),
        )
        .route(routes::WS, get(ws::ws_handler))
        .merge(crate::proxy::api_routes())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        .layer(Extension(sched.clone()));

    let api = Router::new()
        .route(routes::HEALTH, get(health))
        .route(routes::AUTH_METHODS, get(auth::methods))
        .route(routes::LOGIN, post(auth::login))
        .route(routes::AUTH_OIDC_START, get(oidc::start))
        .route(routes::AUTH_OIDC_CALLBACK, get(oidc::callback))
        .route(oauth_routes::OAUTH_REGISTER, post(oauth::register_client))
        .route(
            oauth_routes::OAUTH_AUTHORIZE,
            get(oauth::authorize_redirect),
        )
        .route(oauth_routes::OAUTH_TOKEN, post(oauth::token_endpoint))
        .route(oauth_routes::OAUTH_REVOKE, post(oauth::revoke_endpoint))
        // The token is the permission; what it serves runs sandboxed.
        .route(routes::ARTIFACT_VIEW, get(artifacts::view))
        // Same for a dashboard's page: the shell, and the files of its `web/` (`dashboards/view.rs`).
        .route(routes::DASHBOARD_SHELL, get(crate::dashboards::view::shell))
        .route(routes::DASHBOARD_FILE, get(crate::dashboards::view::file))
        // The sandbox's unused join token is the permission.
        .route(sb_routes::GUEST_TURNOUTD, get(sandboxes::guest_turnoutd))
        .merge(protected);

    let mcp_route = Router::new()
        .route(
            oauth_routes::MCP,
            post(mcp::handle_post)
                .get(mcp::handle_get)
                .delete(mcp::handle_delete),
        )
        .layer(Extension(sched));

    // W3's `preview_routes()` owns the root fallback (host-based previews + SPA from
    // `config.web_dist`); do not add another fallback here or previews break.
    Router::new()
        .route(
            oauth_routes::WELL_KNOWN_PROTECTED_RESOURCE,
            get(oauth::protected_resource_metadata),
        )
        .route(
            oauth_routes::WELL_KNOWN_PROTECTED_RESOURCE_MCP,
            get(oauth::protected_resource_metadata),
        )
        .route(
            oauth_routes::WELL_KNOWN_AUTH_SERVER,
            get(oauth::authorization_server_metadata),
        )
        .merge(mcp_route)
        .nest(API_PREFIX, api.layer(middleware::from_fn(security_headers)))
        .merge(crate::proxy::preview_routes())
        .layer(cors(&state))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn security_headers(
    req: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let path = req.uri().path().to_owned();
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    h.entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    // Preserve intentional framing/CSP semantics on `/artifacts/view/*` and `/dashboards/view/*`.
    let view_route = path.starts_with("/artifacts/view/") || path.starts_with("/dashboards/view/");
    if !view_route && !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.entry(header::X_FRAME_OPTIONS)
            .or_insert_with(|| HeaderValue::from_static("DENY"));
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
    }
    res
}

/// Where the desktop app's bundled UI runs (Tauri's custom protocol: Linux/macOS, Windows). It
/// talks to the Hub from there, so it is always allowed.
pub const DESKTOP_ORIGINS: &[&str] = &["tauri://localhost", "http://tauri.localhost"];

fn cors(state: &AppState) -> CorsLayer {
    let origins: Vec<HeaderValue> = state
        .config
        .cors_origins
        .iter()
        .map(|o| o.trim())
        .chain(DESKTOP_ORIGINS.iter().copied())
        .filter(|o| !o.is_empty())
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            HeaderName::from_static(mcp::MCP_SESSION_HEADER),
            HeaderName::from_static(mcp::MCP_PROTOCOL_VERSION_HEADER),
        ])
        .expose_headers([
            HeaderName::from_static(mcp::MCP_SESSION_HEADER),
            HeaderName::from_static(mcp::MCP_PROTOCOL_VERSION_HEADER),
            header::WWW_AUTHENTICATE,
        ])
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let mut addrs: Vec<String> = state
        .config
        .hub_iroh_advertise_addrs
        .iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
        .collect();
    for a in state.nodes.hub_addrs() {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    }
    Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").into(),
        endpoint_id: Some(state.nodes.hub_endpoint_id()),
        addrs,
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
