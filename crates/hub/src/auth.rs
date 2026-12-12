//! Single-user auth (blueprint §10). OWNER: W2.
//!
//! * `POST /auth/login`: constant-time compare against `config.admin_user/admin_password`,
//!   issue a random `ts_…` session token, store `blake3(token)` in `api_sessions`
//!   ([`SESSION_TTL_MS`]). The token is returned in JSON and also set as the
//!   `turnout_session` HttpOnly cookie (browser/PWA convenience).
//! * [`require_auth`] middleware accepts, in order: `Authorization: Bearer <token>`,
//!   `?token=<token>` (WebSocket upgrades can't set headers), `turnout_session` cookie.
//!   A token is valid if it equals `config.api_token` (constant time) or is a live session.

use crate::{
    crypto, db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use turnout_protocol::{
    api::{LoginRequest, LoginResponse},
    now_ms,
};

/// Session lifetime: 30 days.
pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const SESSION_COOKIE: &str = "turnout_session";
pub const SESSION_TOKEN_PREFIX: &str = "ts";

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    let user_ok = crypto::ct_eq(&req.username, &state.config.admin_user);
    let pass_ok = crypto::ct_eq(&req.password, &state.config.admin_password);
    if !(user_ok & pass_ok) || state.config.admin_password.is_empty() {
        tracing::warn!("failed login attempt");
        return Err(ApiErr::Unauthorized);
    }
    let token = crypto::random_token(SESSION_TOKEN_PREFIX);
    let now = now_ms();
    let expires_at = now + SESSION_TTL_MS;
    db::sessions::insert(&state.db, &crypto::hash_token(&token), now, expires_at).await?;
    let cookie = format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        SESSION_TTL_MS / 1000
    );
    let mut resp = Json(LoginResponse { token, expires_at }).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

/// Extract the presented token (header, then `?token=`, then cookie).
pub fn extract_token(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(v) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let v = v.trim();
        if let Some(t) = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
        {
            let t = t.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some(t) = pair.strip_prefix("token=")
                && !t.is_empty()
            {
                return Some(percent_decode(t));
            }
        }
    }
    for v in headers.get_all(header::COOKIE) {
        let Ok(s) = v.to_str() else { continue };
        for c in s.split(';') {
            if let Some(t) = c.trim().strip_prefix(&format!("{SESSION_COOKIE}="))
                && !t.is_empty()
            {
                return Some(t.to_owned());
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) =
                u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `true` if `token` is the static API token or a live session.
pub async fn verify_token(state: &AppState, token: &str) -> ApiResult<bool> {
    if let Some(static_tok) = state.config.api_token.as_deref()
        && !static_tok.is_empty()
        && crypto::ct_eq(token, static_tok)
    {
        return Ok(true);
    }
    Ok(db::sessions::is_valid(&state.db, &crypto::hash_token(token), now_ms()).await?)
}

/// axum middleware guarding everything except `/health` and `/auth/login`.
pub async fn require_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let token = extract_token(req.headers(), req.uri().query());
    match token {
        Some(t) => match verify_token(&state, &t).await {
            Ok(true) => next.run(req).await,
            Ok(false) => ApiErr::Unauthorized.into_response(),
            Err(e) => e.into_response(),
        },
        None => ApiErr::Unauthorized.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_extraction_order() {
        let mut h = HeaderMap::new();
        assert_eq!(extract_token(&h, None), None);
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=b; turnout_session=ck"),
        );
        assert_eq!(extract_token(&h, None).as_deref(), Some("ck"));
        assert_eq!(
            extract_token(&h, Some("x=1&token=q%5Fv")).as_deref(),
            Some("q_v")
        );
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer hdr"),
        );
        assert_eq!(extract_token(&h, Some("token=q")).as_deref(), Some("hdr"));
    }
}
