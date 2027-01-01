//! Multi-user authentication & session management (password, OIDC, personal API tokens, static token).
//!
//! * `GET /auth/methods`: public sign-in methods (`password`, optional `oidc`).
//! * `POST /auth/login`: Argon2id verification against `users`, rate-limited per client key,
//!   issues a random `ts_…` session token stored as `blake3(token)` in `api_sessions`
//!   ([`SESSION_TTL_MS`]), sets `turnout_session` HttpOnly cookie.
//! * `POST /auth/logout`: deletes current session from `api_sessions` and clears `turnout_session`.
//! * `GET /auth/me`, `PUT /auth/password`, `GET|POST /auth/tokens`, `DELETE /auth/tokens/{id}`.
//! * [`require_auth`] middleware accepts `Authorization: Bearer <token>`, `?token=<token>`, or
//!   `turnout_session` cookie; resolves `AuthUser { user_id, username, role }`, immediately rejects
//!   disabled users, and inserts [`AuthUser`] into request extensions.

use crate::{
    config::HubConfig,
    crypto,
    db::{self, users::UserRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{FromRequestParts, Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use turnout_protocol::{
    api::{ApiError, LoginRequest, LoginResponse},
    ids::{UserId, UserTokenId},
    now_ms,
    users::{
        AuthMethods, ChangePasswordRequest, CreateUserTokenRequest, CreateUserTokenResponse,
        OidcMethod, UpdateProfileRequest, User, UserRole, UserToken,
    },
};

/// Session lifetime: 30 days.
pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const SESSION_COOKIE: &str = "turnout_session";
pub const SESSION_TOKEN_PREFIX: &str = "ts";
pub const USER_TOKEN_PREFIX: &str = "tu";
pub const MIN_PASSWORD_LEN: usize = 8;
/// Maximum password length accepted before Argon2id hashing (prevents CPU DoS).
pub const MAX_PASSWORD_LEN: usize = 1024;

/// Login rate limit: max failed attempts per client bucket within the sliding window.
pub const LOGIN_MAX_FAILURES: usize = 10;
/// Higher per-username burst limit across IPs (prevents distributed credential stuffing without
/// allowing a single IP's 10 failures to lock out the legitimate user from another IP).
const USER_LOGIN_MAX_FAILURES: usize = 50;
pub const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_BUCKETS: usize = 2048;

static LOGIN_FAILS: Mutex<Option<HashMap<String, Vec<Instant>>>> = Mutex::new(None);

/// Authenticated user resolved by [`require_auth`] and available to handlers as an extractor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthUser {
    pub user_id: UserId,
    pub username: String,
    pub role: UserRole,
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        self.role.is_admin()
    }

    pub fn require_admin(&self) -> ApiResult<()> {
        if self.role.is_admin() {
            Ok(())
        } else {
            Err(ApiErr::Forbidden(
                "administrator privileges required".into(),
            ))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthUser>()
            .cloned()
            .ok_or(ApiErr::Unauthorized)
    }
}

/// Presented token string stored in request extensions so `POST /auth/logout` can revoke it.
#[derive(Clone, Debug)]
pub struct PresentedToken(pub(crate) String);

/// Ensure the configured bootstrap admin user exists when `admin_password` or `api_token` is set,
/// and adopt any pre-multi-user rows (`owner_user_id IS NULL`) into that admin.
pub async fn ensure_bootstrap_admin(
    db: &SqlitePool,
    cfg: &HubConfig,
) -> anyhow::Result<Option<UserId>> {
    let username = cfg.admin_user.trim();
    let has_pw = !cfg.admin_password.is_empty();
    let has_api_token = cfg
        .api_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if username.is_empty() || (!has_pw && !has_api_token) {
        return Ok(None);
    }

    let now = now_ms();
    if let Some(mut existing) = db::users::by_username(db, username).await? {
        let mut changed = false;
        if existing.role != UserRole::Admin {
            existing.role = UserRole::Admin;
            changed = true;
        }
        if has_pw && existing.password_hash.is_none() {
            let pw = cfg.admin_password.clone();
            let hash = tokio::task::spawn_blocking(move || crypto::hash_password(&pw))
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))??;
            existing.password_hash = Some(hash);
            changed = true;
        }
        if changed {
            existing.updated_at = now;
            db::users::update(db, &existing).await?;
        }
        db::users::adopt_unowned(db, existing.id).await?;
        return Ok(Some(existing.id));
    }

    let password_hash = if has_pw {
        let pw = cfg.admin_password.clone();
        Some(
            tokio::task::spawn_blocking(move || crypto::hash_password(&pw))
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))??,
        )
    } else {
        None
    };

    let row = UserRow {
        id: UserId::new(),
        username: username.to_owned(),
        display_name: Some("Administrator".into()),
        email: None,
        git_name: None,
        git_email: None,
        dotfiles_repo: None,
        password_hash,
        role: UserRole::Admin,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    match db::users::insert(db, &row).await {
        Ok(()) => {
            db::users::adopt_unowned(db, row.id).await?;
            Ok(Some(row.id))
        }
        Err(_) => {
            // Concurrent bootstrap (e.g. parallel calls): re-read the created row.
            let existing = db::users::by_username(db, username)
                .await?
                .ok_or_else(|| anyhow::anyhow!("bootstrap admin user vanished"))?;
            db::users::adopt_unowned(db, existing.id).await?;
            Ok(Some(existing.id))
        }
    }
}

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

fn check_rate_limit_max(key: &str, now: Instant, max_failures: usize) -> Option<u64> {
    let mut guard = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let times = map.get_mut(key)?;
    times.retain(|t| now.saturating_duration_since(*t) < LOGIN_WINDOW);
    if times.len() >= max_failures {
        let oldest = times[0];
        let wait = LOGIN_WINDOW
            .saturating_sub(now.saturating_duration_since(oldest))
            .as_secs()
            .max(1);
        return Some(wait);
    }
    None
}

fn check_rate_limit(key: &str, now: Instant) -> Option<u64> {
    check_rate_limit_max(key, now, LOGIN_MAX_FAILURES)
}

fn record_failure(key: &str, now: Instant) {
    let mut guard = LOGIN_FAILS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= MAX_BUCKETS && !map.contains_key(key) {
        map.retain(|_, times| {
            times.retain(|t| now.saturating_duration_since(*t) < LOGIN_WINDOW);
            !times.is_empty()
        });
        // Evict only the oldest bucket rather than clearing all active rate limits.
        if map.len() >= MAX_BUCKETS
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, times)| times.last().copied().unwrap_or(now))
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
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

/// Build a `Set-Cookie` header that clears `turnout_session`.
pub fn clear_session_cookie_header(headers: &HeaderMap, preview_domain: Option<&str>) -> String {
    let mut cookie = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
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

/// `GET /api/v1/auth/methods`: public sign-in methods supported by this Hub.
pub async fn methods(State(state): State<AppState>) -> Json<AuthMethods> {
    let oidc = state.config.oidc_enabled().then(|| {
        let name = state.config.oidc_provider_name.trim();
        OidcMethod {
            name: if name.is_empty() {
                "SSO".into()
            } else {
                name.to_owned()
            },
        }
    });
    Json(AuthMethods {
        password: !state.config.disable_password_login,
        oidc,
    })
}

/// Create a new session in `api_sessions` and return `(raw_token, expires_at)`.
pub async fn create_session(state: &AppState, user_id: UserId) -> ApiResult<(String, i64)> {
    let token = crypto::random_token(SESSION_TOKEN_PREFIX);
    let now = now_ms();
    let expires_at = now + SESSION_TTL_MS;
    db::sessions::insert(
        &state.db,
        &crypto::hash_token(&token),
        user_id,
        now,
        expires_at,
    )
    .await?;
    Ok((token, expires_at))
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    if state.config.disable_password_login {
        return Err(ApiErr::Forbidden("password sign-in is disabled".into()));
    }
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

    let username = req.username.trim();
    let user_key =
        (!username.is_empty()).then(|| format!("user:{}", username.to_ascii_lowercase()));
    if let Some(uk) = user_key.as_deref()
        && let Some(wait) = check_rate_limit_max(uk, now_inst, USER_LOGIN_MAX_FAILURES)
    {
        tracing::warn!(client = %key, retry_after = wait, "rate-limited login attempt (user)");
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

    if req.password.len() > MAX_PASSWORD_LEN {
        record_failure(&key, now_inst);
        if let Some(uk) = user_key.as_deref() {
            record_failure(uk, now_inst);
        }
        return Err(ApiErr::Unauthorized);
    }

    let user_row = if username.is_empty() {
        None
    } else {
        db::users::by_username(&state.db, username).await?
    };

    let pw = req.password.clone();
    let verified = match user_row.as_ref().and_then(|u| u.password_hash.clone()) {
        Some(hash) if !pw.is_empty() => {
            tokio::task::spawn_blocking(move || crypto::verify_password(&pw, &hash))
                .await
                .map_err(|e| ApiErr::Internal(e.into()))?
        }
        _ => {
            // Timing equalizer: always spend Argon2id time even for unknown/passwordless users.
            tokio::task::spawn_blocking(move || crypto::dummy_verify_password(&pw))
                .await
                .map_err(|e| ApiErr::Internal(e.into()))?;
            false
        }
    };

    let Some(user_row) = user_row.filter(|u| verified && !u.is_disabled()) else {
        record_failure(&key, now_inst);
        if let Some(uk) = user_key.as_deref() {
            record_failure(uk, now_inst);
        }
        tracing::warn!(client = %key, "failed login attempt");
        return Err(ApiErr::Unauthorized);
    };

    clear_failures(&key);
    if let Some(uk) = user_key.as_deref() {
        clear_failures(uk);
    }
    let (token, expires_at) = create_session(&state, user_row.id).await?;
    let user = db::users::to_public(&state.db, user_row).await?;
    let preview_domain = crate::settings::preview_domain(&state).await;
    let cookie = session_cookie_header(&token, &headers, Some(&preview_domain));
    let mut resp = Json(LoginResponse {
        token,
        expires_at,
        user,
    })
    .into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

/// `POST /api/v1/auth/logout`: revoke the current session token and clear `turnout_session`.
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    presented: Option<axum::Extension<PresentedToken>>,
) -> ApiResult<Response> {
    if let Some(axum::Extension(PresentedToken(tok))) = presented {
        db::sessions::delete(&state.db, &crypto::hash_token(&tok)).await?;
    }
    if let Some(cookie_tok) = cookie_token(&headers) {
        db::sessions::delete(&state.db, &crypto::hash_token(&cookie_tok)).await?;
    }
    let preview_domain = crate::settings::preview_domain(&state).await;
    let clear = clear_session_cookie_header(&headers, Some(&preview_domain));
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(v) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

/// `GET /api/v1/auth/me`: return the signed-in user's profile and role.
pub async fn me(State(state): State<AppState>, auth: AuthUser) -> ApiResult<Json<User>> {
    let row = db::users::get(&state.db, auth.user_id)
        .await?
        .ok_or(ApiErr::Unauthorized)?;
    if row.is_disabled() {
        return Err(ApiErr::Unauthorized);
    }
    Ok(Json(db::users::to_public(&state.db, row).await?))
}

fn validate_git_identity_field(field: &str, v: &str) -> ApiResult<()> {
    if v.len() > 256 || v.chars().any(|c| c.is_control()) {
        return Err(ApiErr::BadRequest(format!(
            "{field} must be 256 characters or fewer with no control characters"
        )));
    }
    Ok(())
}

fn validate_dotfiles_repo(url: &str) -> ApiResult<()> {
    if url.len() > 512 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ApiErr::BadRequest(
            "dotfiles_repo must be a valid Git URL without whitespace".into(),
        ));
    }
    let ok = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("git@");
    if !ok {
        return Err(ApiErr::BadRequest(
            "dotfiles_repo must start with https://, http://, ssh://, or git@".into(),
        ));
    }
    Ok(())
}

/// `PATCH /api/v1/auth/me`: update the signed-in user's sandbox Git identity and dotfiles repo.
pub async fn update_me(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<UpdateProfileRequest>, JsonRejection>,
) -> ApiResult<Json<User>> {
    let req = crate::api::body(req)?;
    let mut row = db::users::get(&state.db, auth.user_id)
        .await?
        .ok_or(ApiErr::Unauthorized)?;
    if row.is_disabled() {
        return Err(ApiErr::Unauthorized);
    }
    if let Some(name) = req.git_name {
        row.git_name = match name.map(|s| s.trim().to_owned()) {
            Some(s) if !s.is_empty() => {
                validate_git_identity_field("git_name", &s)?;
                Some(s)
            }
            _ => None,
        };
    }
    if let Some(email) = req.git_email {
        row.git_email = match email.map(|s| s.trim().to_owned()) {
            Some(s) if !s.is_empty() => {
                validate_git_identity_field("git_email", &s)?;
                Some(s)
            }
            _ => None,
        };
    }
    if let Some(repo) = req.dotfiles_repo {
        row.dotfiles_repo = match repo.map(|s| s.trim().to_owned()) {
            Some(s) if !s.is_empty() => {
                validate_dotfiles_repo(&s)?;
                Some(s)
            }
            _ => None,
        };
    }
    row.updated_at = now_ms();
    db::users::update(&state.db, &row).await?;
    Ok(Json(db::users::to_public(&state.db, row).await?))
}

/// `PUT /api/v1/auth/password`: change the signed-in user's own password.
pub async fn change_password(
    State(state): State<AppState>,
    auth: AuthUser,
    presented: Option<axum::Extension<PresentedToken>>,
    req: Result<Json<ChangePasswordRequest>, JsonRejection>,
) -> ApiResult<StatusCode> {
    if state.config.disable_password_login {
        return Err(ApiErr::Forbidden("password sign-in is disabled".into()));
    }
    let rl_key = format!("pwchg:{}", auth.user_id);
    let now_inst = Instant::now();
    if let Some(wait) = check_rate_limit(&rl_key, now_inst) {
        return Err(ApiErr::Forbidden(format!(
            "too many failed password attempts; try again in {wait}s"
        )));
    }
    let req = crate::api::body(req)?;
    if req.new_password.len() < MIN_PASSWORD_LEN {
        return Err(ApiErr::BadRequest(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }
    if req.new_password.len() > MAX_PASSWORD_LEN {
        return Err(ApiErr::BadRequest(format!(
            "password must be at most {MAX_PASSWORD_LEN} characters"
        )));
    }
    let row = db::users::get(&state.db, auth.user_id)
        .await?
        .ok_or(ApiErr::Unauthorized)?;
    if let Some(existing_hash) = row.password_hash {
        let cur = req.current_password.unwrap_or_default();
        if cur.len() > MAX_PASSWORD_LEN {
            record_failure(&rl_key, now_inst);
            return Err(ApiErr::BadRequest("current password is incorrect".into()));
        }
        let ok = tokio::task::spawn_blocking(move || crypto::verify_password(&cur, &existing_hash))
            .await
            .map_err(|e| ApiErr::Internal(e.into()))?;
        if !ok {
            record_failure(&rl_key, now_inst);
            return Err(ApiErr::BadRequest("current password is incorrect".into()));
        }
    }
    clear_failures(&rl_key);
    let new_pw = req.new_password;
    let hash = tokio::task::spawn_blocking(move || crypto::hash_password(&new_pw))
        .await
        .map_err(|e| ApiErr::Internal(e.into()))?
        .map_err(|e| ApiErr::Internal(e.into()))?;
    db::users::set_password_hash(&state.db, auth.user_id, Some(&hash), now_ms()).await?;
    // Revoke all other sessions on password change so compromised sessions cannot persist.
    if let Some(axum::Extension(PresentedToken(tok))) = presented {
        db::sessions::delete_for_user_except(&state.db, auth.user_id, &crypto::hash_token(&tok))
            .await?;
    } else {
        db::sessions::delete_for_user(&state.db, auth.user_id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/auth/tokens`: list personal API tokens of the signed-in user.
pub async fn list_tokens(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<UserToken>>> {
    Ok(Json(db::users::list_tokens(&state.db, auth.user_id).await?))
}

/// `POST /api/v1/auth/tokens`: mint a new personal API token (raw token returned once).
pub async fn create_token(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<CreateUserTokenRequest>, JsonRejection>,
) -> ApiResult<Json<CreateUserTokenResponse>> {
    let req = crate::api::body(req)?;
    let label = req.label.trim();
    if label.is_empty() || label.len() > 100 {
        return Err(ApiErr::BadRequest(
            "token label must be between 1 and 100 characters".into(),
        ));
    }
    let now = now_ms();
    let expires_at = match req.expires_in_days {
        Some(0) => {
            return Err(ApiErr::BadRequest(
                "expires_in_days must be at least 1".into(),
            ));
        }
        Some(days) => {
            if days > 3650 {
                return Err(ApiErr::BadRequest(
                    "expires_in_days must be 3650 or fewer".into(),
                ));
            }
            Some(now + i64::from(days) * 24 * 60 * 60 * 1000)
        }
        None => None,
    };
    let id = UserTokenId::new();
    let token = crypto::random_token(USER_TOKEN_PREFIX);
    let hash = crypto::hash_token(&token);
    db::users::insert_token(&state.db, id, auth.user_id, label, &hash, now, expires_at).await?;
    Ok(Json(CreateUserTokenResponse {
        token,
        info: UserToken {
            id,
            label: label.to_owned(),
            created_at: now,
            last_used_at: None,
            expires_at,
        },
    }))
}

/// `DELETE /api/v1/auth/tokens/{token_id}`: revoke one of the signed-in user's personal API tokens.
pub async fn delete_token(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id: UserTokenId = crate::api::parse_id(&id, "token")?;
    if !db::users::delete_token(&state.db, auth.user_id, id).await? {
        return Err(ApiErr::NotFound(format!("token {id}")));
    }
    Ok(StatusCode::NO_CONTENT)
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
    cookie_value(headers, SESSION_COOKIE)
}

/// Extract any named cookie value from `Cookie` headers.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for v in headers.get_all(header::COOKIE) {
        let Ok(s) = v.to_str() else { continue };
        for c in s.split(';') {
            if let Some(t) = c.trim().strip_prefix(&prefix)
                && !t.is_empty()
            {
                return Some(t.to_owned());
            }
        }
    }
    None
}

pub(crate) fn percent_decode(s: &str) -> String {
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

fn to_auth_user(u: UserRow) -> Option<AuthUser> {
    if u.is_disabled() {
        return None;
    }
    Some(AuthUser {
        user_id: u.id,
        username: u.username,
        role: u.role,
    })
}

/// Resolve a presented token (static `TURNOUT_API_TOKEN`, live `api_sessions` session, or
/// revocable `user_tokens` personal API token) into an active [`AuthUser`].
pub async fn verify_token(state: &AppState, token: &str) -> ApiResult<Option<AuthUser>> {
    let now = now_ms();
    if let Some(static_tok) = state.config.api_token.as_deref()
        && !static_tok.is_empty()
        && crypto::ct_eq(token, static_tok)
    {
        let admin = match db::users::by_username(&state.db, state.config.admin_user.trim()).await? {
            Some(u) => Some(u),
            None => db::users::first_admin(&state.db).await?,
        };
        if let Some(u) = admin {
            return Ok(to_auth_user(u));
        }
        // Fallback for unit tests that did not call `ensure_bootstrap_admin` explicitly.
        if let Some(id) = ensure_bootstrap_admin(&state.db, &state.config)
            .await
            .map_err(ApiErr::Internal)?
            && let Some(u) = db::users::get(&state.db, id).await?
        {
            return Ok(to_auth_user(u));
        }
        return Ok(None);
    }

    let hash = crypto::hash_token(token);
    if let Some(uid) = db::sessions::resolve_user(&state.db, &hash, now).await? {
        return Ok(db::users::get(&state.db, uid).await?.and_then(to_auth_user));
    }

    if let Some((token_id, user)) = db::users::resolve_token(&state.db, &hash, now).await? {
        if let Some(auth) = to_auth_user(user) {
            let _ = db::users::touch_token(&state.db, token_id, now).await;
            return Ok(Some(auth));
        }
        return Ok(None);
    }

    Ok(None)
}

/// Check whether an `Origin` header value is allowed to access this Hub (desktop app origins,
/// explicitly configured `cors_origins`, or the Hub's exact own `Host` origin).
///
/// Crucially, preview subdomains (`<port>-<branch>.<project>.<preview_domain>` and `*.localhost`)
/// are NOT equal to the Hub's own `Host`, so cross-origin WebSocket upgrades and same-site CSRF
/// requests from preview apps are rejected even when `turnout_session` is shared across subdomains.
pub fn is_allowed_origin(origin: &str, headers: &HeaderMap, state: &AppState) -> bool {
    let origin = origin.trim();
    if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
        return false;
    }
    if crate::api::DESKTOP_ORIGINS
        .iter()
        .any(|o| o.eq_ignore_ascii_case(origin))
    {
        return true;
    }
    if state
        .config
        .cors_origins
        .iter()
        .map(|o| o.trim())
        .any(|o| !o.is_empty() && o.eq_ignore_ascii_case(origin))
    {
        return true;
    }
    let Some(req_host) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(rest) = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
    else {
        return false;
    };
    // Exact host[:port] match with no path/userinfo/trailing characters.
    !rest.contains(['/', '?', '#', '@']) && rest.eq_ignore_ascii_case(req_host)
}

/// Reject cross-origin WebSocket upgrades (CSWSH protection). Non-browser clients (CLI, tests)
/// that omit `Origin` are permitted; browser clients always send `Origin` on WS handshakes.
pub fn check_ws_origin(headers: &HeaderMap, state: &AppState) -> ApiResult<()> {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let ok = origin
            .to_str()
            .is_ok_and(|o| is_allowed_origin(o, headers, state));
        if !ok {
            return Err(ApiErr::Forbidden(
                "cross-origin WebSocket connection rejected".into(),
            ));
        }
    }
    Ok(())
}

/// Extract token and whether it came solely from the `turnout_session` cookie.
fn extract_token_with_source(headers: &HeaderMap, query: Option<&str>) -> Option<(String, bool)> {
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
                return Some((t.to_owned(), false));
            }
        }
    }
    if let Some(t) = query_token(query) {
        return Some((t, false));
    }
    cookie_token(headers).map(|t| (t, true))
}

/// axum middleware guarding every protected route. Inserts [`AuthUser`] into request extensions
/// and enforces Origin / Sec-Fetch-Site CSRF protection for cookie-authenticated mutations.
pub async fn require_auth(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some((t, via_cookie)) = extract_token_with_source(req.headers(), req.uri().query()) else {
        return ApiErr::Unauthorized.into_response();
    };
    if via_cookie
        && !matches!(
            *req.method(),
            axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
        )
    {
        if let Some(origin) = req.headers().get(header::ORIGIN) {
            let ok = origin
                .to_str()
                .is_ok_and(|o| is_allowed_origin(o, req.headers(), &state));
            if !ok {
                return ApiErr::Forbidden("cross-origin request blocked".into()).into_response();
            }
        } else if let Some(sfs) = req
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            && !sfs.eq_ignore_ascii_case("same-origin")
            && !sfs.eq_ignore_ascii_case("none")
        {
            return ApiErr::Forbidden("cross-site request blocked".into()).into_response();
        }
    }
    match verify_token(&state, &t).await {
        Ok(Some(user)) => {
            req.extensions_mut().insert(user);
            req.extensions_mut().insert(PresentedToken(t));
            next.run(req).await
        }
        Ok(None) => ApiErr::Unauthorized.into_response(),
        Err(e) => e.into_response(),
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
