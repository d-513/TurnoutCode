//! Single-user auth (blueprint §10). OWNER: W2.
//!
//! * `POST /auth/login`: constant-time compare against `config.admin_user/admin_password`,
//!   issue a random `ts_…` session token, store `blake3(token)` in `api_sessions`
//!   ([`SESSION_TTL_MS`]). The token is returned in JSON and also set as the
//!   `turnout_session` HttpOnly cookie (with `Secure` behind HTTPS, and `Domain` when the Hub
//!   host sits on/under `preview_domain` so authenticated web previews share the session).
//! * Rate-limited per client key ([`LOGIN_MAX_FAILURES`] failed logins per [`LOGIN_WINDOW`]).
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
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use turnout_protocol::{
    api::{ApiError, LoginRequest, LoginResponse},
    now_ms,
};

/// Session lifetime: 30 days.
pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const SESSION_COOKIE: &str = "turnout_session";
pub const SESSION_TOKEN_PREFIX: &str = "ts";

/// Login rate limit: max failed attempts per client bucket within the sliding window.
pub const LOGIN_MAX_FAILURES: usize = 10;
pub const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_BUCKETS: usize = 2048;

static LOGIN_FAILS: Mutex<Option<HashMap<String, Vec<Instant>>>> = Mutex::new(None);

fn client_key(headers: &HeaderMap) -> String {
    // Reverse proxies append the connecting client IP to X-Forwarded-For; take the rightmost
    // entry so a client cannot spoof earlier entries to bypass rate limiting.
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit(',').map(str::trim).find(|p| !p.is_empty()))
    {
        return xff.to_owned();
    }
    if let Some(ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_owned();
    }
    "direct".to_owned()
}

fn check_rate_limit(key: &str, now: Instant) -> Option<u64> {
    let mut guard = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let times = map.get_mut(key)?;
    times.retain(|t| now.saturating_duration_since(*t) < LOGIN_WINDOW);
    if times.len() >= LOGIN_MAX_FAILURES {
        let oldest = times[0];
        let wait = LOGIN_WINDOW
            .saturating_sub(now.saturating_duration_since(oldest))
            .as_secs()
            .max(1);
        return Some(wait);
    }
    None
}

fn record_failure(key: &str, now: Instant) {
    let mut guard = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= MAX_BUCKETS && !map.contains_key(key) {
        map.retain(|_, times| {
            times.retain(|t| now.saturating_duration_since(*t) < LOGIN_WINDOW);
            !times.is_empty()
        });
        if map.len() >= MAX_BUCKETS {
            map.clear();
        }
    }
    let times = map.entry(key.to_owned()).or_default();
    times.retain(|t| now.saturating_duration_since(*t) < LOGIN_WINDOW);
    times.push(now);
}

fn clear_failures(key: &str) {
    if let Some(map) = LOGIN_FAILS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        map.remove(key);
    }
}

/// Detect whether the client reached the Hub over HTTPS (via reverse-proxy headers).
pub fn forwarded_proto(headers: &HeaderMap) -> &'static str {
    if let Some(proto) = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        && proto.eq_ignore_ascii_case("https")
    {
        return "https";
    }
    if let Some(fwd) = headers.get(header::FORWARDED).and_then(|v| v.to_str().ok()) {
        for part in fwd.split([',', ';']) {
            let p = part.trim();
            if let Some(v) = p
                .strip_prefix("proto=")
                .or_else(|| p.strip_prefix("PROTO="))
                && v.trim_matches('"').eq_ignore_ascii_case("https")
            {
                return "https";
            }
        }
    }
    "http"
}

/// Shared cookie `Domain` when the Hub host sits on or under `preview_domain` (never for
/// `localhost` or IP addresses), so browsers send `turnout_session` to subdomain previews too.
pub fn cookie_domain(host: Option<&str>, preview_domain: &str) -> Option<String> {
    let domain = preview_domain.trim().trim_matches('.').to_ascii_lowercase();
    if domain.is_empty()
        || domain == "localhost"
        || !domain.contains('.')
        || domain.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    let host = host?.trim().to_ascii_lowercase();
    let host = host.rsplit_once(':').map_or(host.as_str(), |(h, p)| {
        if p.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            host.as_str()
        }
    });
    let host = host.trim_matches(['[', ']']);
    if host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    if host == domain || host.ends_with(&format!(".{domain}")) {
        Some(domain)
    } else {
        None
    }
}

/// Build the `Set-Cookie` header value for `turnout_session`.
pub fn session_cookie_header(
    token: &str,
    headers: &HeaderMap,
    preview_domain: Option<&str>,
) -> String {
    let mut cookie = format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        SESSION_TTL_MS / 1000
    );
    if forwarded_proto(headers) == "https" {
        cookie.push_str("; Secure");
    }
    if let Some(pd) = preview_domain {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        if let Some(d) = cookie_domain(host, pd) {
            cookie.push_str(&format!("; Domain={d}"));
        }
    }
    cookie
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    let key = client_key(&headers);
    let now_inst = Instant::now();
    if let Some(wait) = check_rate_limit(&key, now_inst) {
        tracing::warn!(client = %key, retry_after = wait, "rate-limited login attempt");
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(ApiError {
                code: "rate_limited".into(),
                message: format!("too many failed sign-in attempts; try again in {wait}s"),
            }),
        )
            .into_response();
        if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return Ok(resp);
    }
    let user_ok = crypto::ct_eq(&req.username, &state.config.admin_user);
    let pass_ok = crypto::ct_eq(&req.password, &state.config.admin_password);
    if !(user_ok & pass_ok) || state.config.admin_password.is_empty() {
        record_failure(&key, now_inst);
        tracing::warn!(client = %key, "failed login attempt");
        return Err(ApiErr::Unauthorized);
    }
    clear_failures(&key);
    let token = crypto::random_token(SESSION_TOKEN_PREFIX);
    let now = now_ms();
    let expires_at = now + SESSION_TTL_MS;
    db::sessions::insert(&state.db, &crypto::hash_token(&token), now, expires_at).await?;
    let preview_domain = crate::settings::preview_domain(&state).await;
    let cookie = session_cookie_header(&token, &headers, Some(&preview_domain));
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
    if let Some(t) = query_token(query) {
        return Some(t);
    }
    cookie_token(headers)
}

/// Extract `?token=` from a URL query string.
pub fn query_token(query: Option<&str>) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        if let Some(t) = pair.strip_prefix("token=")
            && !t.is_empty()
        {
            return Some(percent_decode(t));
        }
    }
    None
}

/// Extract the `turnout_session` cookie value.
pub fn cookie_token(headers: &HeaderMap) -> Option<String> {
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

    #[test]
    fn cookie_secure_and_domain_attributes() {
        let mut h = HeaderMap::new();
        h.insert(
            header::HOST,
            HeaderValue::from_static("turnout.example.com"),
        );
        let plain = session_cookie_header("tok", &h, Some("turnout.example.com"));
        assert!(!plain.contains("; Secure"), "{plain}");
        assert!(plain.contains("; Domain=turnout.example.com"), "{plain}");

        h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        let tls = session_cookie_header("tok", &h, Some("turnout.example.com"));
        assert!(tls.contains("; Secure"), "{tls}");
        assert!(tls.contains("; Domain=turnout.example.com"), "{tls}");

        // Never emit Domain for localhost or unrelated hosts.
        let mut local = HeaderMap::new();
        local.insert(header::HOST, HeaderValue::from_static("localhost:7878"));
        assert!(!session_cookie_header("tok", &local, Some("localhost")).contains("Domain="));
        assert!(
            !session_cookie_header("tok", &local, Some("turnout.example.com")).contains("Domain=")
        );
    }

    #[test]
    fn rate_limit_blocks_after_threshold_and_resets() {
        let key = "test-rate-limit-unique-ip";
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_FAILURES {
            assert!(check_rate_limit(key, t0).is_none());
            record_failure(key, t0);
        }
        assert!(check_rate_limit(key, t0).is_some());
        clear_failures(key);
        assert!(check_rate_limit(key, t0).is_none());
    }
}
