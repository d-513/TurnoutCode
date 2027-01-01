//! `/projects/{id}/artifacts/**` and the public `/artifacts/view/{token}/{*path}`; the logic is in
//! [`crate::artifacts`].

use super::{body, projects::project};
use crate::{
    artifacts,
    auth::AuthUser,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::{
    api::API_PREFIX,
    artifacts::{Artifact, ArtifactList, ArtifactViewUrl, MoveArtifactRequest, mime_type},
    now_ms,
};

#[derive(Debug, Deserialize)]
pub struct FileQuery {
    path: String,
    /// `PUT`: the hash the edit started from.
    base: Option<String>,
}

type Q = Result<Query<FileQuery>, QueryRejection>;

fn query(q: Q) -> ApiResult<FileQuery> {
    q.map(|Query(q)| q)
        .map_err(|e| ApiErr::BadRequest(e.body_text()))
}

/// Never runs at the Hub's origin, where the user is logged in. Chromium shows no PDF in a sandboxed
/// document, and no browser runs a PDF's scripts with the page's origin.
const NEVER_RUNS: &str = "sandbox";
/// Non-HTML public artifact views (e.g. SVG) run with scripts and network egress disabled.
const VIEW_NO_SCRIPTS: &str =
    "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:";
/// HTML artifacts run sandboxed with network egress blocked so scripts cannot exfiltrate the
/// view token from `location.href` to external origins.
fn html_view_csp(headers: &HeaderMap, token: &str) -> String {
    let own = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|h| {
            !h.is_empty()
                && !h
                    .bytes()
                    .any(|b| b <= 0x20 || b == b';' || b == b'\'' || b == b'"')
        })
        .map(|host| {
            let proto = crate::auth::forwarded_proto(headers);
            format!("{proto}://{host}{API_PREFIX}/artifacts/view/{token}/ ")
        })
        .unwrap_or_default();
    format!(
        "sandbox allow-scripts allow-popups allow-forms allow-modals allow-downloads; \
         default-src 'none'; \
         script-src {own}'unsafe-inline' 'wasm-unsafe-eval' blob: data:; \
         style-src {own}'unsafe-inline' blob: data:; \
         img-src {own}data: blob:; font-src {own}data: blob:; media-src {own}data: blob:; \
         connect-src {own}data: blob:; worker-src {own}blob:; \
         frame-src 'none'; form-action 'none'; base-uri 'none'; object-src 'none'"
    )
}

fn raw(a: &Artifact, bytes: Vec<u8>, headers: &HeaderMap, csp: &str) -> Response {
    let etag = format!("\"{}\"", a.hash);
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mime = mime_type(&a.path);
    let mut res = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        bytes.into_response()
    };
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(h, header::CONTENT_TYPE, mime);
    set(h, header::ETAG, &etag);
    set(h, header::CACHE_CONTROL, "private, no-cache");
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(h, header::REFERRER_POLICY, "no-referrer");
    if mime != "application/pdf" {
        set(h, header::CONTENT_SECURITY_POLICY, csp);
    }
    res
}

pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ArtifactList>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(artifacts::list(&state, p.id).await?))
}

pub async fn file(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    q: Q,
) -> ApiResult<Response> {
    let p = project(&state, auth.user_id, &id).await?;
    let (a, bytes) = artifacts::read(&state, p.id, &query(q)?.path).await?;
    Ok(raw(&a, bytes, &headers, NEVER_RUNS))
}

pub async fn put(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
    bytes: Bytes,
) -> ApiResult<Json<Artifact>> {
    let p = project(&state, auth.user_id, &id).await?;
    let q = query(q)?;
    let base = q
        .base
        .filter(|b| !b.is_empty())
        .map(|b| b.parse())
        .transpose()
        .map_err(|_| ApiErr::BadRequest("base is not a hash".into()))?;
    Ok(Json(sched.put_artifact(p.id, &q.path, base, &bytes).await?))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    q: Q,
) -> ApiResult<StatusCode> {
    let p = project(&state, auth.user_id, &id).await?;
    sched.delete_artifact(p.id, &query(q)?.path).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn move_to(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<MoveArtifactRequest>, JsonRejection>,
) -> ApiResult<Json<ArtifactList>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.move_artifact(p.id, &req.from, &req.to).await?))
}

pub async fn view_url(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ArtifactViewUrl>> {
    let p = project(&state, auth.user_id, &id).await?;
    let (token, expires_at) = artifacts::view_token(&state.config.secret_key, p.id, now_ms());
    Ok(Json(ArtifactViewUrl {
        url: format!("{API_PREFIX}/artifacts/view/{token}"),
        expires_at,
    }))
}

/// No login: the token is the permission.
pub async fn view(
    State(state): State<AppState>,
    Path((token, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let p = artifacts::check_view_token(&state.config.secret_key, &token, now_ms())
        .ok_or_else(|| ApiErr::NotFound("this link has expired".into()))?;
    let norm = turnout_protocol::artifacts::normalize_path(&path)
        .ok_or_else(|| ApiErr::BadRequest("invalid artifact path".into()))?;
    // Dashboard definitions (`backend.js`, `dashboard.toml`) are served exclusively through the
    // per-dashboard token routes under `/dashboards/view/*`, never via project artifact tokens.
    if norm == "dashboards" || norm.starts_with("dashboards/") {
        return Err(ApiErr::NotFound(format!("artifact {norm}")));
    }
    let (a, bytes) = artifacts::read(&state, p, &norm).await?;
    let mime = mime_type(&a.path);
    let csp = if mime.starts_with("text/html") {
        html_view_csp(&headers, &token)
    } else {
        VIEW_NO_SCRIPTS.to_owned()
    };
    Ok(raw(&a, bytes, &headers, &csp))
}
