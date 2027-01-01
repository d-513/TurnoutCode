//! MCP OAuth 2.1 Authorization Server served by the Hub.
//!
//! Implements:
//! * `GET /.well-known/oauth-protected-resource` (+ `/mcp` suffix) — RFC 9728 Protected Resource Metadata
//! * `GET /.well-known/oauth-authorization-server` — RFC 8414 Authorization Server Metadata
//! * `POST /api/v1/oauth/register` — RFC 7591 Dynamic Client Registration (strict loopback/HTTPS redirect URIs)
//! * `GET /api/v1/oauth/authorize` — OAuth 2.1 authorization entry (redirects to Web consent UI `#/oauth/authorize`)
//! * `GET /api/v1/oauth/authorize/info` & `POST /api/v1/oauth/authorize/decision` — authenticated user consent
//! * `POST /api/v1/oauth/token` — authorization_code (PKCE S256 required) & refresh_token (with rotation)
//! * `POST /api/v1/oauth/revoke` — RFC 7009 token revocation
//! * `GET /api/v1/oauth/grants` & `DELETE /api/v1/oauth/grants/{grant_id}` — user grant management in Settings

use crate::{
    auth::{self, AuthUser},
    crypto,
    db::{
        self,
        oauth::{OAuthAuthCodeRow, OAuthClientRow, OAuthTokenRow},
    },
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD},
};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use turnout_protocol::{
    api::API_PREFIX,
    now_ms,
    oauth::{
        OAuthConsentInfo, OAuthConsentScope, OAuthDecisionRequest, OAuthDecisionResponse,
        OAuthGrant, SCOPE_FULL, SCOPE_READ, SUPPORTED_SCOPES, routes as oauth_routes,
    },
};
use uuid::Uuid;

const AUTH_CODE_TTL_MS: i64 = 5 * 60 * 1000;
const ACCESS_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
const ACCESS_TOKEN_TTL_SECS: i64 = ACCESS_TOKEN_TTL_MS / 1000;
const REFRESH_TOKEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

const CLIENT_ID_PREFIX: &str = "tc";
const CLIENT_SECRET_PREFIX: &str = "tcs";
const AUTH_CODE_PREFIX: &str = "tac";
const ACCESS_TOKEN_PREFIX: &str = "toa";
const REFRESH_TOKEN_PREFIX: &str = "tor";

/// Resolved identity and granted scopes for an `/mcp` request.
#[derive(Clone, Debug)]
pub struct McpAuth {
    pub user: AuthUser,
    pub scope: String,
    pub grant_id: Option<String>,
}

impl McpAuth {
    pub fn can_write(&self) -> bool {
        self.scope
            .split_whitespace()
            .any(|s| s == SCOPE_FULL || s == "*")
    }
}

// ---------------------------------------------------------------------------------------
// Origin & OAuth error helpers
// ---------------------------------------------------------------------------------------

/// Validate an HTTP `Host` / `X-Forwarded-Host` value (RFC 3986 host + optional numeric port).
fn valid_host(h: &str) -> bool {
    if h.is_empty() || h.len() > 255 {
        return false;
    }
    if h.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'"' | b'\'' | b'\\' | b'/' | b'?' | b'#' | b'@')
    }) {
        return false;
    }
    let host_part = if let Some(rest) = h.strip_prefix('[') {
        let Some((ip, tail)) = rest.split_once(']') else {
            return false;
        };
        if !tail.is_empty()
            && !tail
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        ip
    } else if let Some((host, port)) = h.rsplit_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        host
    } else {
        h
    };
    !host_part.is_empty()
        && host_part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'))
}

/// Derive the Hub's public origin (`http(s)://<host>`) from request headers.
pub fn hub_origin(headers: &HeaderMap) -> String {
    let proto = auth::forwarded_proto(headers);
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| valid_host(s))
        .unwrap_or("localhost:7878");
    format!("{proto}://{host}")
}

fn oauth_error(status: StatusCode, error: &str, description: impl Into<String>) -> Response {
    let mut resp = (
        status,
        Json(serde_json::json!({
            "error": error,
            "error_description": description.into(),
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

/// Build an RFC 9728 / MCP-compliant `401 Unauthorized` response with `WWW-Authenticate`.
pub fn mcp_unauthorized(headers: &HeaderMap, message: &str) -> Response {
    let origin = hub_origin(headers);
    let metadata_url = format!("{origin}{}", oauth_routes::WELL_KNOWN_PROTECTED_RESOURCE);
    let www = format!(r#"Bearer realm="turnout-mcp", resource_metadata="{metadata_url}""#);
    let mut resp = (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "error": "unauthorized",
            "error_description": message,
        })),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&www) {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    resp
}

/// Authenticate an `/mcp` request using either an OAuth access token or a personal/static Turnout
/// API Bearer token. Returns `Err(Response)` with `401` + `WWW-Authenticate` on failure.
pub async fn authenticate_mcp(state: &AppState, headers: &HeaderMap) -> Result<McpAuth, Response> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(token) = raw else {
        return Err(mcp_unauthorized(
            headers,
            "missing Bearer token; authorize via OAuth or supply a personal API token",
        ));
    };

    let now = now_ms();
    let hash = crypto::hash_token(token);

    // 1. OAuth 2.1 access token issued by this Hub.
    match db::oauth::resolve_access_token(&state.db, &hash, now).await {
        Ok(Some(row)) => {
            if let Some(ref res) = row.resource
                && validate_resource(headers, Some(res)).is_err()
            {
                return Err(mcp_unauthorized(
                    headers,
                    "access token is not valid for this resource",
                ));
            }
            let user_row = db::users::get(&state.db, row.user_id)
                .await
                .map_err(|_| mcp_unauthorized(headers, "failed to load user"))?;
            let Some(user_row) = user_row.filter(|u| !u.is_disabled()) else {
                return Err(mcp_unauthorized(headers, "user account is disabled"));
            };
            let _ = db::oauth::touch_token(&state.db, &row.id, now).await;
            return Ok(McpAuth {
                user: AuthUser {
                    user_id: user_row.id,
                    username: user_row.username,
                    role: user_row.role,
                },
                scope: row.scope,
                grant_id: Some(row.id),
            });
        }
        Ok(None) => {}
        Err(e) => {
            tracing::error!(error = %e, "oauth token lookup failed");
            return Err(mcp_unauthorized(headers, "token lookup error"));
        }
    }

    // 2. Fallback: Turnout personal API token (`tu_...`), session token, or static `TURNOUT_API_TOKEN`.
    // Reject OAuth access tokens that are expired/revoked (prefix `toa_`) instead of falling through.
    if token.starts_with(&format!("{ACCESS_TOKEN_PREFIX}_")) {
        return Err(mcp_unauthorized(
            headers,
            "access token is invalid, expired, or revoked",
        ));
    }

    match auth::verify_token(state, token).await {
        Ok(Some(user)) => Ok(McpAuth {
            user,
            scope: SCOPE_FULL.to_owned(),
            grant_id: None,
        }),
        Ok(None) => Err(mcp_unauthorized(headers, "invalid or expired Bearer token")),
        Err(e) => {
            tracing::error!(error = %e, "token verification failed");
            Err(mcp_unauthorized(headers, "authentication failed"))
        }
    }
}

// ---------------------------------------------------------------------------------------
// Discovery metadata (RFC 9728 + RFC 8414)
// ---------------------------------------------------------------------------------------

/// `GET /.well-known/oauth-protected-resource` (and `/.well-known/oauth-protected-resource/mcp`).
pub async fn protected_resource_metadata(headers: HeaderMap) -> impl IntoResponse {
    let origin = hub_origin(&headers);
    Json(serde_json::json!({
        "resource": format!("{origin}{}", oauth_routes::MCP),
        "authorization_servers": [origin],
        "bearer_methods_supported": ["header"],
        "scopes_supported": SUPPORTED_SCOPES,
        "resource_name": "Turnout Hub MCP",
    }))
}

/// `GET /.well-known/oauth-authorization-server`.
pub async fn authorization_server_metadata(headers: HeaderMap) -> impl IntoResponse {
    let origin = hub_origin(&headers);
    Json(serde_json::json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}{API_PREFIX}{}", oauth_routes::OAUTH_AUTHORIZE),
        "token_endpoint": format!("{origin}{API_PREFIX}{}", oauth_routes::OAUTH_TOKEN),
        "registration_endpoint": format!("{origin}{API_PREFIX}{}", oauth_routes::OAUTH_REGISTER),
        "revocation_endpoint": format!("{origin}{API_PREFIX}{}", oauth_routes::OAUTH_REVOKE),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "code_challenge_methods_supported": ["S256"],
        "scopes_supported": SUPPORTED_SCOPES,
    }))
}

// ---------------------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------------------

/// Strict redirect URI validation per OAuth 2.1 + MCP spec:
/// - Only `https://` with a non-empty host, OR `http://` strictly on loopback (`localhost`,
///   `127.0.0.1`, `[::1]`).
/// - No fragments (`#`), no userinfo (`user:pass@`), no whitespace or control characters.
pub fn validate_redirect_uri(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > 2048 {
        return Err("redirect_uri must be between 1 and 2048 characters".into());
    }
    if raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("redirect_uri must not contain whitespace or control characters".into());
    }
    let parsed =
        reqwest::Url::parse(raw).map_err(|_| "redirect_uri is not a valid URL".to_owned())?;
    if parsed.fragment().is_some() {
        return Err("redirect_uri must not contain a fragment (#)".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("redirect_uri must not contain userinfo".into());
    }
    match parsed.scheme() {
        "https" => {
            if parsed.host_str().is_none_or(|h| h.is_empty()) {
                return Err("https redirect_uri must have a host".into());
            }
            Ok(raw.to_owned())
        }
        "http" => {
            if !is_loopback_host(parsed.host_str()) {
                return Err(
                    "http redirect_uri is only allowed for loopback hosts (localhost, 127.0.0.1, [::1])"
                        .into(),
                );
            }
            Ok(raw.to_owned())
        }
        other => Err(format!(
            "unsupported redirect_uri scheme {other:?}; use https or loopback http"
        )),
    }
}

fn is_loopback_host(host: Option<&str>) -> bool {
    let Some(h) = host else {
        return false;
    };
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = h.trim_matches(['[', ']']);
    bare.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn validate_client_uri(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.len() > 2048 || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("invalid client_uri".into());
    }
    let parsed = reqwest::Url::parse(s).map_err(|_| "client_uri is not a valid URL".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("client_uri must be an http or https URL".into());
    }
    Ok(Some(s.to_owned()))
}

fn normalize_scopes(raw: Option<&str>) -> Result<Vec<String>, String> {
    let s = raw.map(str::trim).unwrap_or("");
    if s.is_empty() {
        return Ok(vec![SCOPE_FULL.to_owned()]);
    }
    let mut out = Vec::new();
    for part in s.split_whitespace() {
        if !SUPPORTED_SCOPES.contains(&part) {
            return Err(format!(
                "unsupported scope {part:?}; supported scopes are {}",
                SUPPORTED_SCOPES.join(", ")
            ));
        }
        if !out.iter().any(|existing| existing == part) {
            out.push(part.to_owned());
        }
    }
    if out.is_empty() {
        out.push(SCOPE_FULL.to_owned());
    }
    Ok(out)
}

fn resolve_requested_scopes(
    requested: Option<&str>,
    client_scope: &str,
) -> Result<Vec<String>, String> {
    let allowed = normalize_scopes(Some(client_scope))?;
    let raw = requested.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return Ok(allowed);
    }
    let req = normalize_scopes(Some(raw))?;
    let has_full = allowed.iter().any(|s| s == SCOPE_FULL);
    let within_ceiling = req
        .iter()
        .all(|s| has_full || allowed.iter().any(|a| a == s));
    if !within_ceiling {
        return Err(format!(
            "requested scope exceeds client's registered scope ({})",
            allowed.join(" ")
        ));
    }
    Ok(req)
}

/// Validate an optional RFC 8707 `resource` indicator against this Hub's origin / `/mcp` endpoint.
fn validate_resource(headers: &HeaderMap, raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.len() > 2048 || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("invalid resource indicator".into());
    }
    let parsed =
        reqwest::Url::parse(s).map_err(|_| "resource must be a valid absolute URI".to_owned())?;
    if parsed.fragment().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("resource must not contain a fragment or userinfo".into());
    }
    let origin = hub_origin(headers);
    let expected_origin = reqwest::Url::parse(&origin)
        .map_err(|_| "failed to derive Hub resource origin".to_owned())?;
    let expected_mcp = reqwest::Url::parse(&format!("{origin}{}", oauth_routes::MCP))
        .map_err(|_| "failed to derive Hub MCP resource URI".to_owned())?;

    let same_origin = parsed
        .scheme()
        .eq_ignore_ascii_case(expected_origin.scheme())
        && parsed
            .host_str()
            .zip(expected_origin.host_str())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        && parsed.port_or_known_default() == expected_origin.port_or_known_default();
    let trimmed_path = parsed.path().trim_end_matches('/');
    let valid_path = trimmed_path.is_empty() || trimmed_path == oauth_routes::MCP;
    if !same_origin || !valid_path || parsed.query().is_some() {
        return Err(format!(
            "resource {s:?} does not target this Hub's MCP endpoint ({})",
            expected_mcp.as_str()
        ));
    }
    Ok(Some(format!(
        "{}{}",
        origin.trim_end_matches('/'),
        trimmed_path
    )))
}

fn describe_scope(scope: &str) -> OAuthConsentScope {
    let description = match scope {
        SCOPE_FULL => {
            "Full access to your projects, branches, chats, nodes, sandboxes, artifacts, apps, and code graph on this Hub."
        }
        SCOPE_READ => {
            "Read-only access to inspect your projects, branches, chats, files, diffs, nodes, artifacts, and code graph."
        }
        _ => "Access to Turnout Hub MCP tools.",
    };
    OAuthConsentScope {
        name: scope.to_owned(),
        description: description.to_owned(),
    }
}

fn validate_pkce_challenge(challenge: &str, method: &str) -> Result<(), String> {
    if method != "S256" {
        return Err("code_challenge_method must be S256".into());
    }
    if !(43..=128).contains(&challenge.len())
        || !challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("code_challenge must be a valid base64url S256 digest".into());
    }
    Ok(())
}

fn verify_pkce_s256(verifier: &str, expected_challenge: &str) -> bool {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    {
        return false;
    }
    let sum = digest::digest(&digest::SHA256, verifier.as_bytes());
    let actual = URL_SAFE_NO_PAD.encode(sum.as_ref());
    crypto::ct_eq(&actual, expected_challenge)
}

fn append_query_params(base: &str, params: &[(&str, &str)]) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base).map_err(|_| "invalid redirect_uri".to_owned())?;
    {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in params {
            pairs.append_pair(k, v);
        }
    }
    Ok(url.into())
}

// ---------------------------------------------------------------------------------------
// RFC 7591 Dynamic Client Registration
// ---------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct RegisterClientRequest {
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub client_uri: Option<String>,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub grant_types: Option<Vec<String>>,
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RegisterClientResponse {
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub client_id_issued_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret_expires_at: Option<i64>,
    pub client_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
    pub token_endpoint_auth_method: String,
    pub scope: String,
}

/// Rate limit for unauthenticated dynamic client registration (per client key).
const DCR_MAX_PER_WINDOW: usize = 30;
const DCR_WINDOW: std::time::Duration = std::time::Duration::from_secs(5 * 60);
static DCR_HITS: std::sync::Mutex<
    Option<std::collections::HashMap<String, Vec<std::time::Instant>>>,
> = std::sync::Mutex::new(None);

fn check_dcr_rate_limit(headers: &HeaderMap) -> bool {
    let key = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit(',').map(str::trim).find(|p| !p.is_empty()))
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("direct")
        .to_owned();
    let now = std::time::Instant::now();
    let mut guard = DCR_HITS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(std::collections::HashMap::new);
    if map.len() >= 1024 && !map.contains_key(&key) {
        map.retain(|_, v| {
            v.retain(|t| now.saturating_duration_since(*t) < DCR_WINDOW);
            !v.is_empty()
        });
        if map.len() >= 1024
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.last().copied().unwrap_or(now))
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    let times = map.entry(key).or_default();
    times.retain(|t| now.saturating_duration_since(*t) < DCR_WINDOW);
    if times.len() >= DCR_MAX_PER_WINDOW {
        return false;
    }
    times.push(now);
    true
}

/// `POST /api/v1/oauth/register` (RFC 7591 Dynamic Client Registration).
pub async fn register_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: Result<Json<RegisterClientRequest>, JsonRejection>,
) -> Response {
    if !check_dcr_rate_limit(&headers) {
        return oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "temporarily_unavailable",
            "too many client registrations; try again later",
        );
    }
    let Json(req) = match req {
        Ok(r) => r,
        Err(e) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                e.body_text(),
            );
        }
    };

    if req.redirect_uris.is_empty() || req.redirect_uris.len() > 16 {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect_uris must contain between 1 and 16 entries",
        );
    }
    let mut redirect_uris = Vec::with_capacity(req.redirect_uris.len());
    for uri in &req.redirect_uris {
        match validate_redirect_uri(uri) {
            Ok(valid) => {
                if !redirect_uris.contains(&valid) {
                    redirect_uris.push(valid);
                }
            }
            Err(msg) => {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", msg);
            }
        }
    }

    let client_name = req
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("MCP Client");
    if client_name.len() > 120 {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "client_name must be 120 characters or fewer",
        );
    }

    let client_uri = match validate_client_uri(req.client_uri.as_deref()) {
        Ok(u) => u,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", msg),
    };

    let grant_types = req
        .grant_types
        .unwrap_or_else(|| vec!["authorization_code".into(), "refresh_token".into()]);
    if grant_types.is_empty()
        || !grant_types
            .iter()
            .all(|g| matches!(g.as_str(), "authorization_code" | "refresh_token"))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "grant_types may only contain authorization_code and refresh_token",
        );
    }

    let response_types = req.response_types.unwrap_or_else(|| vec!["code".into()]);
    if response_types != ["code"] {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "response_types must be [\"code\"]",
        );
    }

    let auth_method = req
        .token_endpoint_auth_method
        .as_deref()
        .unwrap_or("none")
        .trim()
        .to_owned();
    if !matches!(
        auth_method.as_str(),
        "none" | "client_secret_post" | "client_secret_basic"
    ) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "token_endpoint_auth_method must be none, client_secret_post, or client_secret_basic",
        );
    }

    let scopes = match normalize_scopes(req.scope.as_deref()) {
        Ok(s) => s,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", msg),
    };
    let scope = scopes.join(" ");

    let client_id = crypto::random_token(CLIENT_ID_PREFIX);
    let (client_secret, client_secret_hash, client_secret_expires_at) = if auth_method == "none" {
        (None, None, None)
    } else {
        let sec = crypto::random_token(CLIENT_SECRET_PREFIX);
        let hash = crypto::hash_token(&sec);
        (Some(sec), Some(hash), Some(0))
    };

    let now = now_ms();
    let row = OAuthClientRow {
        client_id: client_id.clone(),
        client_secret_hash,
        client_name: client_name.to_owned(),
        client_uri: client_uri.clone(),
        redirect_uris: redirect_uris.clone(),
        grant_types: grant_types.clone(),
        response_types: response_types.clone(),
        token_endpoint_auth_method: auth_method.clone(),
        scope: scope.clone(),
        created_at: now,
    };

    if let Err(e) = db::oauth::insert_client(&state.db, &row).await {
        tracing::error!(error = %e, "failed to register OAuth client");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "failed to persist OAuth client",
        );
    }

    (
        StatusCode::CREATED,
        Json(RegisterClientResponse {
            client_id,
            client_secret,
            client_id_issued_at: now / 1000,
            client_secret_expires_at,
            client_name: row.client_name,
            client_uri,
            redirect_uris,
            grant_types,
            response_types,
            token_endpoint_auth_method: auth_method,
            scope,
        }),
    )
        .into_response()
}

// ---------------------------------------------------------------------------------------
// Authorization Endpoint & User Consent
// ---------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AuthorizeQuery {
    #[serde(default)]
    pub response_type: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub redirect_uri: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: String,
    #[serde(default)]
    pub resource: Option<String>,
}

async fn load_and_verify_client_redirect(
    state: &AppState,
    client_id: &str,
    redirect_uri: &str,
) -> Result<OAuthClientRow, String> {
    let client = db::oauth::get_client(&state.db, client_id)
        .await
        .map_err(|_| "failed to load OAuth client".to_owned())?
        .ok_or_else(|| "unknown client_id".to_owned())?;
    if !client.redirect_uris.iter().any(|u| u == redirect_uri) {
        return Err("redirect_uri is not registered for this client".to_owned());
    }
    Ok(client)
}

/// `GET /api/v1/oauth/authorize`: validates client + redirect_uri + PKCE and redirects the browser
/// to the Web consent screen (`/#/oauth/authorize?...`).
pub async fn authorize_redirect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    // Per OAuth 2.1 §4.1.2.1: NEVER redirect if client_id or redirect_uri is invalid.
    let client = match load_and_verify_client_redirect(&state, &q.client_id, &q.redirect_uri).await
    {
        Ok(c) => c,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", msg),
    };

    let redirect_302 = |url: &str| {
        let mut resp = StatusCode::FOUND.into_response();
        if let Ok(v) = HeaderValue::from_str(url) {
            resp.headers_mut().insert(header::LOCATION, v);
        }
        resp
    };

    let redirect_err = |code: &str, desc: &str| {
        let mut params = vec![("error", code), ("error_description", desc)];
        if let Some(st) = q.state.as_deref() {
            params.push(("state", st));
        }
        match append_query_params(&q.redirect_uri, &params) {
            Ok(url) => redirect_302(&url),
            Err(_) => oauth_error(StatusCode::BAD_REQUEST, code, desc),
        }
    };

    if q.response_type != "code" {
        return redirect_err(
            "unsupported_response_type",
            "only response_type=code is supported",
        );
    }
    if let Err(msg) = validate_pkce_challenge(&q.code_challenge, &q.code_challenge_method) {
        return redirect_err("invalid_request", &msg);
    }
    let scopes = match resolve_requested_scopes(q.scope.as_deref(), &client.scope) {
        Ok(s) => s,
        Err(msg) => return redirect_err("invalid_scope", &msg),
    };
    let resource = match validate_resource(&headers, q.resource.as_deref()) {
        Ok(r) => r,
        Err(msg) => return redirect_err("invalid_target", &msg),
    };

    let mut ser = reqwest::Url::parse("http://turnout.local/").expect("valid base url");
    {
        let mut pairs = ser.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", &q.client_id);
        pairs.append_pair("redirect_uri", &q.redirect_uri);
        pairs.append_pair("scope", &scopes.join(" "));
        pairs.append_pair("code_challenge", &q.code_challenge);
        pairs.append_pair("code_challenge_method", &q.code_challenge_method);
        if let Some(st) = q.state.as_deref().filter(|s| !s.is_empty()) {
            pairs.append_pair("state", st);
        }
        if let Some(res) = resource.as_deref() {
            pairs.append_pair("resource", res);
        }
    }
    let query = ser.query().unwrap_or("");
    redirect_302(&format!("/#/oauth/authorize?{query}"))
}

/// `GET /api/v1/oauth/authorize/info` (authenticated): returns validated client + scopes for the
/// Web consent UI.
pub async fn authorize_info(
    State(state): State<AppState>,
    _auth: AuthUser,
    headers: HeaderMap,
    Query(q): Query<AuthorizeQuery>,
) -> ApiResult<Json<OAuthConsentInfo>> {
    let client = load_and_verify_client_redirect(&state, &q.client_id, &q.redirect_uri)
        .await
        .map_err(ApiErr::BadRequest)?;
    validate_pkce_challenge(&q.code_challenge, &q.code_challenge_method)
        .map_err(ApiErr::BadRequest)?;
    let scopes = resolve_requested_scopes(q.scope.as_deref(), &client.scope)
        .map_err(ApiErr::BadRequest)?
        .into_iter()
        .map(|s| describe_scope(&s))
        .collect();
    let resource =
        validate_resource(&headers, q.resource.as_deref()).map_err(ApiErr::BadRequest)?;
    Ok(Json(OAuthConsentInfo {
        client_id: client.client_id,
        client_name: client.client_name,
        client_uri: client.client_uri,
        redirect_uri: q.redirect_uri,
        scopes,
        state: q.state.filter(|s| !s.is_empty()),
        resource,
    }))
}

/// `POST /api/v1/oauth/authorize/decision` (authenticated): user explicitly approves or denies the
/// MCP client request. On approval, mints a short-lived single-use PKCE-bound authorization code.
pub async fn authorize_decision(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    req: Result<Json<OAuthDecisionRequest>, JsonRejection>,
) -> ApiResult<Json<OAuthDecisionResponse>> {
    let req = crate::api::body(req)?;
    let client = load_and_verify_client_redirect(&state, &req.client_id, &req.redirect_uri)
        .await
        .map_err(ApiErr::BadRequest)?;
    validate_pkce_challenge(&req.code_challenge, &req.code_challenge_method)
        .map_err(ApiErr::BadRequest)?;
    let scopes = resolve_requested_scopes(req.scope.as_deref(), &client.scope)
        .map_err(ApiErr::BadRequest)?;
    let resource =
        validate_resource(&headers, req.resource.as_deref()).map_err(ApiErr::BadRequest)?;

    if !req.approved {
        let mut params = vec![
            ("error", "access_denied"),
            (
                "error_description",
                "the user denied the authorization request",
            ),
        ];
        if let Some(st) = req.state.as_deref().filter(|s| !s.is_empty()) {
            params.push(("state", st));
        }
        let redirect_to =
            append_query_params(&req.redirect_uri, &params).map_err(ApiErr::BadRequest)?;
        return Ok(Json(OAuthDecisionResponse { redirect_to }));
    }

    let now = now_ms();
    let _ = db::oauth::prune_expired_auth_codes(&state.db, now).await;

    let code = crypto::random_token(AUTH_CODE_PREFIX);
    let row = OAuthAuthCodeRow {
        code_hash: crypto::hash_token(&code),
        client_id: client.client_id,
        user_id: auth.user_id,
        redirect_uri: req.redirect_uri.clone(),
        scope: scopes.join(" "),
        code_challenge: req.code_challenge,
        code_challenge_method: req.code_challenge_method,
        resource,
        created_at: now,
        expires_at: now + AUTH_CODE_TTL_MS,
        used_at: None,
    };
    db::oauth::insert_auth_code(&state.db, &row).await?;

    let mut params = vec![("code", code.as_str())];
    if let Some(st) = req.state.as_deref().filter(|s| !s.is_empty()) {
        params.push(("state", st));
    }
    let redirect_to =
        append_query_params(&req.redirect_uri, &params).map_err(ApiErr::BadRequest)?;
    Ok(Json(OAuthDecisionResponse { redirect_to }))
}

// ---------------------------------------------------------------------------------------
// Token Endpoint & Revocation (form-urlencoded or JSON)
// ---------------------------------------------------------------------------------------

fn parse_form_or_json(
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<HashMap<String, String>, String> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let trimmed = body.iter().copied().find(|b| !b.is_ascii_whitespace());
    if ct.to_ascii_lowercase().contains("application/json") || trimmed == Some(b'{') {
        let val: serde_json::Value =
            serde_json::from_slice(body).map_err(|e| format!("invalid JSON body: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "request body must be a JSON object".to_owned())?;
        let mut map = HashMap::with_capacity(obj.len());
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_owned());
            } else if !v.is_null() {
                map.insert(k.clone(), v.to_string());
            }
        }
        return Ok(map);
    }
    let s = std::str::from_utf8(body).map_err(|_| "request body must be UTF-8".to_owned())?;
    let mut map = HashMap::new();
    for pair in s.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(auth::percent_decode(k), auth::percent_decode(v));
    }
    Ok(map)
}

fn extract_basic_client_auth(headers: &HeaderMap) -> Option<(String, String)> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?
        .trim();
    let b64 = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))?
        .trim();
    let decoded = B64_STD.decode(b64).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (id, secret) = text.split_once(':')?;
    Some((auth::percent_decode(id), auth::percent_decode(secret)))
}

fn verify_client_auth(
    client: &OAuthClientRow,
    secret_presented: Option<&str>,
) -> Result<(), Response> {
    if client.token_endpoint_auth_method == "none" {
        return Ok(());
    }
    let Some(expected_hash) = client.client_secret_hash.as_deref() else {
        return Err(oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "client authentication misconfigured",
        ));
    };
    let Some(presented) = secret_presented.filter(|s| !s.is_empty()) else {
        return Err(oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "client_secret is required",
        ));
    };
    if !crypto::ct_eq(&crypto::hash_token(presented), expected_hash) {
        return Err(oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "invalid client_secret",
        ));
    }
    Ok(())
}

/// `POST /api/v1/oauth/token` (OAuth 2.1 `authorization_code` + `refresh_token` with rotation).
pub async fn token_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let params = match parse_form_or_json(&headers, &body) {
        Ok(p) => p,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", msg),
    };

    let basic = extract_basic_client_auth(&headers);
    let client_id = params
        .get("client_id")
        .cloned()
        .or_else(|| basic.as_ref().map(|(id, _)| id.clone()))
        .unwrap_or_default();
    let client_secret = params
        .get("client_secret")
        .cloned()
        .or_else(|| basic.as_ref().map(|(_, s)| s.clone()));

    if client_id.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "client_id is required",
        );
    }

    let client = match db::oauth::get_client(&state.db, &client_id).await {
        Ok(Some(c)) => c,
        Ok(None) => {
            return oauth_error(
                StatusCode::UNAUTHORIZED,
                "invalid_client",
                "unknown client_id",
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "oauth client lookup failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    };

    if let Err(resp) = verify_client_auth(&client, client_secret.as_deref()) {
        return resp;
    }

    let grant_type = params.get("grant_type").map(String::as_str).unwrap_or("");
    match grant_type {
        "authorization_code" => exchange_auth_code(&state, &headers, &client, &params).await,
        "refresh_token" => exchange_refresh_token(&state, &headers, &client, &params).await,
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "grant_type must be authorization_code or refresh_token",
        ),
    }
}

async fn exchange_auth_code(
    state: &AppState,
    headers: &HeaderMap,
    client: &OAuthClientRow,
    params: &HashMap<String, String>,
) -> Response {
    let code = params.get("code").map(String::as_str).unwrap_or("");
    let redirect_uri = params.get("redirect_uri").map(String::as_str).unwrap_or("");
    let code_verifier = params
        .get("code_verifier")
        .map(String::as_str)
        .unwrap_or("");

    if code.is_empty() || redirect_uri.is_empty() || code_verifier.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code, redirect_uri, and code_verifier are required",
        );
    }

    let req_resource = match validate_resource(headers, params.get("resource").map(String::as_str))
    {
        Ok(r) => r,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_target", msg),
    };

    let now = now_ms();
    let code_hash = crypto::hash_token(code);
    let mut tx = match db::begin_write(&state.db).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(error = %e, "begin_write failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    };

    let row = match db::oauth::get_auth_code(&mut *tx, &code_hash).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "invalid or unknown authorization code",
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "auth code lookup failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    };

    if row.used_at.is_some() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "authorization code has already been used",
        );
    }
    if row.expires_at <= now {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "authorization code has expired",
        );
    }
    if row.client_id != client.client_id || row.redirect_uri != redirect_uri {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "client_id or redirect_uri does not match the authorization request",
        );
    }
    if row.code_challenge_method != "S256" || !verify_pkce_s256(code_verifier, &row.code_challenge)
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "PKCE code_verifier verification failed",
        );
    }
    if let (Some(bound), Some(requested)) = (row.resource.as_deref(), req_resource.as_deref())
        && bound != requested
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "resource does not match the authorization request",
        );
    }
    let bound_resource = row.resource.or(req_resource);

    match db::users::get(&mut *tx, row.user_id).await {
        Ok(Some(u)) if !u.is_disabled() => {}
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "authorizing user is no longer active",
            );
        }
    }

    match db::oauth::mark_auth_code_used(&mut *tx, &code_hash, now).await {
        Ok(true) => {}
        Ok(false) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "authorization code has already been used",
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "mark_auth_code_used failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    }

    let access_token = crypto::random_token(ACCESS_TOKEN_PREFIX);
    let refresh_token = crypto::random_token(REFRESH_TOKEN_PREFIX);
    let tok_row = OAuthTokenRow {
        id: Uuid::now_v7().to_string(),
        client_id: client.client_id.clone(),
        user_id: row.user_id,
        access_token_hash: crypto::hash_token(&access_token),
        refresh_token_hash: Some(crypto::hash_token(&refresh_token)),
        scope: row.scope.clone(),
        resource: bound_resource,
        created_at: now,
        access_expires_at: now + ACCESS_TOKEN_TTL_MS,
        refresh_expires_at: Some(now + REFRESH_TOKEN_TTL_MS),
        last_used_at: None,
        revoked_at: None,
    };

    if let Err(e) = db::oauth::insert_token(&mut *tx, &tok_row).await {
        tracing::error!(error = %e, "insert_token failed");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "database error",
        );
    }
    if let Err(e) = tx.commit().await {
        tracing::error!(error = %e, "tx commit failed");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "database error",
        );
    }

    token_success_response(&access_token, &refresh_token, &row.scope)
}

async fn exchange_refresh_token(
    state: &AppState,
    headers: &HeaderMap,
    client: &OAuthClientRow,
    params: &HashMap<String, String>,
) -> Response {
    let refresh_token = params
        .get("refresh_token")
        .map(String::as_str)
        .unwrap_or("");
    if refresh_token.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token is required",
        );
    }

    let req_resource = match validate_resource(headers, params.get("resource").map(String::as_str))
    {
        Ok(r) => r,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_target", msg),
    };

    let now = now_ms();
    let old_refresh_hash = crypto::hash_token(refresh_token);
    let mut tx = match db::begin_write(&state.db).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(error = %e, "begin_write failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    };

    let row = match db::oauth::get_by_refresh_hash(&mut *tx, &old_refresh_hash).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "invalid, rotated, or revoked refresh_token",
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "refresh token lookup failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    };

    if row.client_id != client.client_id {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "refresh_token does not belong to this client",
        );
    }
    if row.refresh_expires_at.is_some_and(|exp| exp <= now) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "refresh_token has expired",
        );
    }
    if let (Some(bound), Some(requested)) = (row.resource.as_deref(), req_resource.as_deref())
        && bound != requested
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "resource does not match the authorized grant",
        );
    }
    match db::users::get(&mut *tx, row.user_id).await {
        Ok(Some(u)) if !u.is_disabled() => {}
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "authorizing user is no longer active",
            );
        }
    }

    // Scope on refresh may stay the same or be narrowed (never widened).
    let granted_scopes: Vec<&str> = row.scope.split_whitespace().collect();
    let new_scope = if let Some(req_scope) = params.get("scope").map(String::as_str)
        && !req_scope.trim().is_empty()
    {
        let requested = match normalize_scopes(Some(req_scope)) {
            Ok(s) => s,
            Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_scope", msg),
        };
        let is_subset = requested
            .iter()
            .all(|s| granted_scopes.contains(&s.as_str()) || granted_scopes.contains(&SCOPE_FULL));
        if !is_subset {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_scope",
                "requested scope exceeds originally granted scope",
            );
        }
        requested.join(" ")
    } else {
        row.scope.clone()
    };

    let new_access = crypto::random_token(ACCESS_TOKEN_PREFIX);
    let new_refresh = crypto::random_token(REFRESH_TOKEN_PREFIX);
    match db::oauth::rotate_token(
        &mut *tx,
        &row.id,
        &old_refresh_hash,
        &crypto::hash_token(&new_access),
        &crypto::hash_token(&new_refresh),
        &new_scope,
        now + ACCESS_TOKEN_TTL_MS,
        now + REFRESH_TOKEN_TTL_MS,
        now,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "refresh_token was already rotated or revoked",
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "rotate_token failed");
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "database error",
            );
        }
    }

    if let Err(e) = tx.commit().await {
        tracing::error!(error = %e, "tx commit failed");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "database error",
        );
    }

    token_success_response(&new_access, &new_refresh, &new_scope)
}

fn token_success_response(access_token: &str, refresh_token: &str, scope: &str) -> Response {
    let mut resp = (
        StatusCode::OK,
        Json(serde_json::json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_TTL_SECS,
            "refresh_token": refresh_token,
            "scope": scope,
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

/// `POST /api/v1/oauth/revoke` (RFC 7009 token revocation).
pub async fn revoke_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let params = match parse_form_or_json(&headers, &body) {
        Ok(p) => p,
        Err(msg) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", msg),
    };
    let token = params.get("token").map(String::as_str).unwrap_or("");
    if token.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "token is required",
        );
    }

    let basic = extract_basic_client_auth(&headers);
    let client_id = params
        .get("client_id")
        .cloned()
        .or_else(|| basic.as_ref().map(|(id, _)| id.clone()));
    let client_secret = params
        .get("client_secret")
        .cloned()
        .or_else(|| basic.as_ref().map(|(_, s)| s.clone()));

    if let Some(cid) = client_id.as_deref()
        && let Ok(Some(client)) = db::oauth::get_client(&state.db, cid).await
        && let Err(resp) = verify_client_auth(&client, client_secret.as_deref())
    {
        return resp;
    }

    let hash = crypto::hash_token(token);
    // Look up the token's owning client before revoking so confidential clients always require
    // authentication and cross-client revocation is blocked.
    if let Ok(Some(tok)) = db::oauth::get_token_by_any_hash(&state.db, &hash).await {
        if let Some(cid) = client_id.as_deref()
            && cid != tok.client_id
        {
            return oauth_error(
                StatusCode::UNAUTHORIZED,
                "invalid_client",
                "token does not belong to this client",
            );
        }
        if let Ok(Some(owner_client)) = db::oauth::get_client(&state.db, &tok.client_id).await
            && owner_client.token_endpoint_auth_method != "none"
        {
            if client_id.as_deref() != Some(owner_client.client_id.as_str()) {
                return oauth_error(
                    StatusCode::UNAUTHORIZED,
                    "invalid_client",
                    "client authentication is required to revoke this token",
                );
            }
            if let Err(resp) = verify_client_auth(&owner_client, client_secret.as_deref()) {
                return resp;
            }
        }
        let _ = db::oauth::revoke_by_hash(&state.db, &hash, Some(&tok.client_id), now_ms()).await;
    }
    // RFC 7009 §2.2: return 200 OK even if the token was unknown or already revoked.
    StatusCode::OK.into_response()
}

// ---------------------------------------------------------------------------------------
// User Grant Management (Settings -> Account)
// ---------------------------------------------------------------------------------------

/// `GET /api/v1/oauth/grants`: list the signed-in user's active OAuth authorizations.
pub async fn list_grants(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<OAuthGrant>>> {
    Ok(Json(
        db::oauth::list_grants_for_user(&state.db, auth.user_id).await?,
    ))
}

/// `DELETE /api/v1/oauth/grants/{grant_id}`: revoke one of the signed-in user's OAuth grants.
pub async fn revoke_grant(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(grant_id): Path<String>,
) -> ApiResult<StatusCode> {
    if !db::oauth::revoke_grant_for_user(&state.db, auth.user_id, &grant_id, now_ms()).await? {
        return Err(ApiErr::NotFound(format!("oauth grant {grant_id}")));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uri_validation_is_strict() {
        assert!(validate_redirect_uri("https://claude.ai/api/mcp/auth_callback").is_ok());
        assert!(validate_redirect_uri("http://localhost:8080/callback").is_ok());
        assert!(validate_redirect_uri("http://127.0.0.1:43210/cb").is_ok());
        assert!(validate_redirect_uri("http://[::1]:5555/cb").is_ok());

        // Reject non-loopback http, fragments, userinfo, non-http(s) schemes.
        assert!(validate_redirect_uri("http://example.com/cb").is_err());
        assert!(validate_redirect_uri("http://192.168.1.5:8080/cb").is_err());
        assert!(validate_redirect_uri("https://example.com/cb#frag").is_err());
        assert!(validate_redirect_uri("https://user:pass@example.com/cb").is_err());
        assert!(validate_redirect_uri("javascript:alert(1)").is_err());
        assert!(validate_redirect_uri("file:///etc/passwd").is_err());
        assert!(validate_redirect_uri("cursor://callback").is_err());
    }

    #[test]
    fn pkce_s256_verification() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let sum = digest::digest(&digest::SHA256, verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(sum.as_ref());
        assert!(validate_pkce_challenge(&challenge, "S256").is_ok());
        assert!(validate_pkce_challenge(&challenge, "plain").is_err());
        assert!(verify_pkce_s256(verifier, &challenge));
        assert!(!verify_pkce_s256(
            "wrong-verifier-of-sufficient-length-1234567890",
            &challenge
        ));
    }
}
