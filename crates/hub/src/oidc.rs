//! OpenID Connect (OIDC) authorization-code + PKCE (S256) authentication.
//!
//! Security properties:
//! * Uses `crate::tls::http()` (never `reqwest::Client::new()`).
//! * Discovery (`<issuer>/.well-known/openid-configuration`) + cached JWKS with TTL and
//!   rate-limited refresh on unknown `kid`.
//! * Full asymmetric JWT signature verification via `ring` (`RS256`, `RS384`, `RS512`, `ES256`,
//!   `ES384`, `EdDSA`). Rejects `alg: "none"` and symmetric (`HS*`) algorithms.
//! * Strict `iss`, `aud` (incl. `azp` for multi-audience), `exp`, `nbf`, `nonce` checks.
//! * Single-use server-side `state` + `nonce` + PKCE `code_verifier` (TTL 10 min, max 1024)
//!   bound to an HttpOnly `SameSite=Lax` cookie (`turnout_oidc_state`) to block login CSRF.
//! * Never links an OIDC identity to an existing account by email unless `email_verified == true`.
//! * Only allows relative post-login redirects (starting with `/` and not `//`).

use crate::{
    auth, crypto,
    db::{self, users::UserRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{digest, signature};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::RwLock;
use turnout_protocol::{api::API_PREFIX, ids::UserId, now_ms, users::UserRole};

const OIDC_STATE_COOKIE: &str = "turnout_oidc_state";
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING: usize = 1024;
const DISCOVERY_TTL: Duration = Duration::from_secs(60 * 60);
const JWKS_TTL: Duration = Duration::from_secs(60 * 60);
const JWKS_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const CLOCK_SKEW_SECS: i64 = 60;
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
struct PendingAuth {
    nonce: String,
    code_verifier: String,
    cookie_binding: String,
    redirect_uri: String,
    return_to: String,
    created_at: Instant,
}

#[derive(Clone, Debug, Deserialize)]
struct DiscoveryDoc {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    userinfo_endpoint: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct JwksDoc {
    keys: Vec<Jwk>,
}

#[derive(Clone, Debug, Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default, rename = "use")]
    key_use: Option<String>,
    #[serde(default)]
    alg: Option<String>,
    // RSA
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
    // EC / OKP
    #[serde(default)]
    crv: Option<String>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
}

#[derive(Default)]
struct Cache {
    discovery: Option<(DiscoveryDoc, Instant)>,
    jwks: Option<(JwksDoc, Instant)>,
    last_jwks_refresh: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct OidcRuntime {
    pending: Arc<Mutex<HashMap<String, PendingAuth>>>,
    cache: Arc<RwLock<Cache>>,
}

impl OidcRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    fn insert_pending(&self, state_key: String, entry: PendingAuth) {
        let now = Instant::now();
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| now.saturating_duration_since(v.created_at) < PENDING_TTL);
        if map.len() >= MAX_PENDING {
            // Evict the oldest entry to bound memory strictly.
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(state_key, entry);
    }

    fn take_pending(&self, state_key: &str) -> Option<PendingAuth> {
        let now = Instant::now();
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| now.saturating_duration_since(v.created_at) < PENDING_TTL);
        map.remove(state_key)
    }

    async fn discovery(&self, issuer: &str) -> anyhow::Result<DiscoveryDoc> {
        let now = Instant::now();
        {
            let guard = self.cache.read().await;
            if let Some((doc, at)) = &guard.discovery
                && now.saturating_duration_since(*at) < DISCOVERY_TTL
            {
                return Ok(doc.clone());
            }
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let client = crate::tls::http().timeout(HTTP_TIMEOUT).build()?;
        let resp = client.get(&url).send().await?;
        anyhow::ensure!(
            resp.status().is_success(),
            "OIDC discovery failed ({}) at {url}",
            resp.status()
        );
        let doc: DiscoveryDoc = resp.json().await?;
        anyhow::ensure!(
            doc.issuer.trim().trim_end_matches('/') == issuer.trim().trim_end_matches('/'),
            "OIDC discovery issuer {:?} does not match configured issuer {:?}",
            doc.issuer,
            issuer
        );
        anyhow::ensure!(
            !doc.issuer.trim().is_empty()
                && !doc.authorization_endpoint.trim().is_empty()
                && !doc.token_endpoint.trim().is_empty()
                && !doc.jwks_uri.trim().is_empty(),
            "OIDC discovery document is missing required endpoints"
        );
        let mut guard = self.cache.write().await;
        guard.discovery = Some((doc.clone(), Instant::now()));
        Ok(doc)
    }

    async fn jwks(&self, jwks_uri: &str, force_refresh: bool) -> anyhow::Result<JwksDoc> {
        let now = Instant::now();
        {
            let guard = self.cache.read().await;
            if let Some((doc, at)) = &guard.jwks {
                let fresh = now.saturating_duration_since(*at) < JWKS_TTL;
                let throttled = force_refresh
                    && guard
                        .last_jwks_refresh
                        .is_some_and(|t| now.saturating_duration_since(t) < JWKS_REFRESH_COOLDOWN);
                if (!force_refresh && fresh) || throttled {
                    return Ok(doc.clone());
                }
            }
        }
        let client = crate::tls::http().timeout(HTTP_TIMEOUT).build()?;
        let resp = client.get(jwks_uri).send().await?;
        anyhow::ensure!(
            resp.status().is_success(),
            "JWKS fetch failed ({}) at {jwks_uri}",
            resp.status()
        );
        let doc: JwksDoc = resp.json().await?;
        let mut guard = self.cache.write().await;
        let ts = Instant::now();
        guard.jwks = Some((doc.clone(), ts));
        if force_refresh {
            guard.last_jwks_refresh = Some(ts);
        }
        Ok(doc)
    }
}

fn random_b64url(len: usize) -> String {
    let mut buf = vec![0u8; len];
    rand::fill(&mut buf[..]);
    URL_SAFE_NO_PAD.encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    let sum = digest::digest(&digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(sum.as_ref())
}

/// Only allow relative paths starting with `/` and NOT `//` (prevents open redirects).
pub fn safe_return_to(raw: Option<&str>) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "/".into();
    };
    if s.starts_with('/')
        && !s.starts_with("//")
        && !s.starts_with("/\\")
        && !s.contains('\\')
        && !s.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        s.to_owned()
    } else {
        "/".into()
    }
}

fn resolve_redirect_uri(state: &AppState, headers: &HeaderMap) -> ApiResult<String> {
    if let Some(u) = state
        .config
        .oidc_redirect_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(u.to_owned());
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiErr::BadRequest("cannot derive OIDC redirect URL without Host header".into())
        })?;
    let proto = auth::forwarded_proto(headers);
    Ok(format!("{proto}://{host}{API_PREFIX}/auth/oidc/callback"))
}

fn oidc_cookie_header(value: &str, max_age: u64, headers: &HeaderMap) -> String {
    let mut cookie = format!(
        "{OIDC_STATE_COOKIE}={value}; Path={API_PREFIX}/auth/oidc; HttpOnly; SameSite=Lax; Max-Age={max_age}"
    );
    if auth::forwarded_proto(headers) == "https" {
        cookie.push_str("; Secure");
    }
    cookie
}

fn error_redirect(headers: &HeaderMap, clear_cookie: bool, msg: &str) -> Response {
    let loc = format!("/?auth_error={}", url_encode(msg));
    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(&loc) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    if clear_cookie && let Ok(v) = HeaderValue::from_str(&oidc_cookie_header("", 0, headers)) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Deserialize)]
pub struct StartQuery {
    #[serde(default)]
    pub return_to: Option<String>,
}

/// `GET /api/v1/auth/oidc/start`: redirect the browser to the OIDC provider.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<StartQuery>,
) -> ApiResult<Response> {
    let issuer = state
        .config
        .oidc_issuer()
        .ok_or_else(|| ApiErr::NotFound("OIDC authentication is not configured".into()))?;
    let client_id = state
        .config
        .oidc_client_id()
        .ok_or_else(|| ApiErr::Conflict("TURNOUT_OIDC_CLIENT_ID is not configured".into()))?;
    let doc = state
        .oidc
        .discovery(issuer)
        .await
        .map_err(|e| ApiErr::BadRequest(format!("OIDC discovery failed: {e}")))?;

    let redirect_uri = resolve_redirect_uri(&state, &headers)?;
    let state_param = random_b64url(32);
    let nonce = random_b64url(32);
    let code_verifier = random_b64url(32);
    let code_challenge = pkce_challenge(&code_verifier);
    let cookie_binding = random_b64url(32);
    let return_to = safe_return_to(q.return_to.as_deref());

    state.oidc.insert_pending(
        state_param.clone(),
        PendingAuth {
            nonce: nonce.clone(),
            code_verifier,
            cookie_binding: cookie_binding.clone(),
            redirect_uri: redirect_uri.clone(),
            return_to,
            created_at: Instant::now(),
        },
    );

    let scopes = {
        let s = state.config.oidc_scopes.trim();
        if s.is_empty() {
            "openid profile email"
        } else {
            s
        }
    };
    let mut auth_url = reqwest::Url::parse(&doc.authorization_endpoint)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("invalid authorization_endpoint: {e}")))?;
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", scopes)
        .append_pair("state", &state_param)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256");

    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(auth_url.as_str()) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&oidc_cookie_header(
        &cookie_binding,
        PENDING_TTL.as_secs(),
        &headers,
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn contains(&self, client_id: &str) -> bool {
        match self {
            Self::One(a) => a == client_id,
            Self::Many(list) => list.iter().any(|a| a == client_id),
        }
    }
    fn len(&self) -> usize {
        match self {
            Self::One(_) => 1,
            Self::Many(list) => list.len(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct IdTokenClaims {
    iss: String,
    sub: String,
    aud: Audience,
    #[serde(default)]
    azp: Option<String>,
    exp: i64,
    #[serde(default)]
    nbf: Option<i64>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    groups: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct UserInfoClaims {
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    groups: Option<Vec<String>>,
}

/// `GET /api/v1/auth/oidc/callback`: validate state, exchange code, verify ID token, sign in.
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    match callback_inner(&state, &headers, q).await {
        Ok(resp) => resp,
        Err(msg) => {
            tracing::warn!(reason = %msg, "OIDC callback failed");
            error_redirect(&headers, true, &msg)
        }
    }
}

async fn callback_inner(
    state: &AppState,
    headers: &HeaderMap,
    q: CallbackQuery,
) -> Result<Response, String> {
    let issuer = state
        .config
        .oidc_issuer()
        .ok_or_else(|| "OIDC authentication is not configured".to_owned())?;
    let client_id = state
        .config
        .oidc_client_id()
        .ok_or_else(|| "OIDC client_id is not configured".to_owned())?;

    if let Some(err) = q.error.as_deref().filter(|s| !s.is_empty()) {
        let detail = q
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(err);
        return Err(format!("Identity provider returned an error: {detail}"));
    }

    let state_param = q
        .state
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing OIDC state parameter".to_owned())?;
    let code = q
        .code
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing OIDC authorization code".to_owned())?;

    // Single-use state lookup and login-CSRF cookie binding check.
    let pending = state
        .oidc
        .take_pending(state_param)
        .ok_or_else(|| "OIDC sign-in state expired or already used; try again".to_owned())?;
    let cookie_val = auth::cookie_value(headers, OIDC_STATE_COOKIE)
        .ok_or_else(|| "missing OIDC state cookie; ensure cookies are enabled".to_owned())?;
    if !crypto::ct_eq(&cookie_val, &pending.cookie_binding) {
        return Err("OIDC state cookie mismatch".to_owned());
    }

    let doc = state
        .oidc
        .discovery(issuer)
        .await
        .map_err(|e| format!("OIDC discovery failed: {e}"))?;

    // Exchange authorization code with PKCE verifier.
    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &pending.redirect_uri),
        ("client_id", client_id),
        ("code_verifier", &pending.code_verifier),
    ];
    if let Some(secret) = state
        .config
        .oidc_client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        form.push(("client_secret", secret));
    }
    let http = crate::tls::http()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let token_resp = http
        .post(&doc.token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("OIDC token exchange request failed: {e}"))?;
    if !token_resp.status().is_success() {
        return Err(format!(
            "OIDC token exchange failed (HTTP {})",
            token_resp.status().as_u16()
        ));
    }
    let tokens: TokenResponse = token_resp
        .json()
        .await
        .map_err(|e| format!("invalid OIDC token response: {e}"))?;
    let id_token = tokens
        .id_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OIDC token response did not include an id_token".to_owned())?;

    let mut claims = verify_id_token(
        &state.oidc,
        &doc,
        id_token,
        client_id,
        &pending.nonce,
        now_ms() / 1000,
    )
    .await?;

    // Optionally supplement email/name/groups from userinfo_endpoint when missing from id_token.
    if (claims.email.is_none() || claims.groups.is_none() || claims.name.is_none())
        && let (Some(userinfo_url), Some(access_token)) = (
            doc.userinfo_endpoint.as_deref(),
            tokens.access_token.as_deref(),
        )
        && let Ok(resp) = http
            .get(userinfo_url)
            .bearer_auth(access_token)
            .send()
            .await
        && resp.status().is_success()
        && let Ok(info) = resp.json::<UserInfoClaims>().await
    {
        // OIDC Core §5.3.4: MUST verify sub matches id_token sub.
        if info.sub.as_deref() == Some(claims.sub.as_str()) {
            if claims.email.is_none() && info.email.is_some() {
                claims.email = info.email;
                claims.email_verified = info.email_verified;
            }
            if claims.name.is_none() {
                claims.name = info.name;
            }
            if claims.preferred_username.is_none() {
                claims.preferred_username = info.preferred_username;
            }
            if claims.groups.is_none() {
                claims.groups = info.groups;
            }
        }
    }

    let email_verified = claims.email_verified == Some(true);
    let verified_email = if email_verified {
        claims
            .email
            .as_deref()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
    } else {
        None
    };
    let groups: Vec<String> = claims.groups.unwrap_or_default();

    // Enforce allowlists.
    check_allowlists(&state.config, verified_email.as_deref(), &groups)?;

    let is_admin = should_be_admin(&state.config, verified_email.as_deref(), &groups);
    let user = resolve_or_provision_user(
        state,
        &doc.issuer,
        &claims.sub,
        verified_email.as_deref(),
        claims.name.as_deref(),
        claims.preferred_username.as_deref(),
        is_admin,
    )
    .await?;

    let (session_token, _) = auth::create_session(state, user.id)
        .await
        .map_err(|e| format!("failed to create session: {e}"))?;
    let preview_domain = crate::settings::preview_domain(state).await;
    let session_cookie =
        auth::session_cookie_header(&session_token, headers, Some(&preview_domain));
    let clear_oidc = oidc_cookie_header("", 0, headers);

    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(&pending.return_to) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&session_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&clear_oidc) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(resp)
}

fn clean_list(list: &[String]) -> Vec<String> {
    list.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn check_allowlists(
    cfg: &crate::config::HubConfig,
    verified_email: Option<&str>,
    groups: &[String],
) -> Result<(), String> {
    let allowed_emails: Vec<String> = clean_list(&cfg.oidc_allowed_emails)
        .into_iter()
        .map(|e| e.to_ascii_lowercase())
        .collect();
    let allowed_domains: Vec<String> = clean_list(&cfg.oidc_allowed_domains)
        .into_iter()
        .map(|d| d.trim_start_matches('@').to_ascii_lowercase())
        .collect();
    let allowed_groups = clean_list(&cfg.oidc_allowed_groups);

    if !allowed_emails.is_empty() || !allowed_domains.is_empty() {
        let email = verified_email.ok_or_else(|| {
            "your identity provider did not return a verified email address".to_owned()
        })?;
        let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or("");
        let email_ok = allowed_emails.iter().any(|a| a == email);
        let domain_ok = allowed_domains.iter().any(|d| d == domain);
        if !email_ok && !domain_ok {
            return Err("your account is not permitted to sign in to this Hub".to_owned());
        }
    }
    if !allowed_groups.is_empty() && !groups.iter().any(|g| allowed_groups.iter().any(|a| a == g)) {
        return Err("your group membership is not permitted to sign in to this Hub".to_owned());
    }
    Ok(())
}

fn should_be_admin(
    cfg: &crate::config::HubConfig,
    verified_email: Option<&str>,
    groups: &[String],
) -> bool {
    let admin_emails: Vec<String> = clean_list(&cfg.oidc_admin_emails)
        .into_iter()
        .map(|e| e.to_ascii_lowercase())
        .collect();
    if let Some(email) = verified_email
        && admin_emails.iter().any(|a| a == email)
    {
        return true;
    }
    let admin_groups = clean_list(&cfg.oidc_admin_groups);
    groups.iter().any(|g| admin_groups.iter().any(|a| a == g))
}

async fn resolve_or_provision_user(
    state: &AppState,
    issuer: &str,
    sub: &str,
    verified_email: Option<&str>,
    display_name: Option<&str>,
    preferred_username: Option<&str>,
    is_admin: bool,
) -> Result<UserRow, String> {
    let now = now_ms();
    let display = display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // 1. Existing linked identity `(provider, subject)`.
    if let Some(mut user) = db::users::find_by_identity(&state.db, issuer, sub)
        .await
        .map_err(|e| format!("database error: {e}"))?
    {
        if user.is_disabled() {
            return Err("this account has been disabled".to_owned());
        }
        let mut changed = false;
        if is_admin && user.role != UserRole::Admin {
            user.role = UserRole::Admin;
            changed = true;
        }
        if display.is_some() && user.display_name.is_none() {
            user.display_name = display;
            changed = true;
        }
        if let Some(email) = verified_email
            && user.email.is_none()
        {
            user.email = Some(email.to_owned());
            changed = true;
        }
        if changed {
            user.updated_at = now;
            db::users::update(&state.db, &user)
                .await
                .map_err(|e| format!("database error: {e}"))?;
        }
        return Ok(user);
    }

    // 2. Link by verified email ONLY when `email_verified == true`.
    if let Some(email) = verified_email
        && let Some(mut user) = db::users::by_email(&state.db, email)
            .await
            .map_err(|e| format!("database error: {e}"))?
    {
        if user.is_disabled() {
            return Err("this account has been disabled".to_owned());
        }
        let mut tx = db::begin_write(&state.db)
            .await
            .map_err(|e| format!("database error: {e}"))?;
        db::users::link_identity(&mut *tx, user.id, issuer, sub, Some(email), now)
            .await
            .map_err(|e| format!("database error: {e}"))?;
        let mut changed = false;
        if is_admin && user.role != UserRole::Admin {
            user.role = UserRole::Admin;
            changed = true;
        }
        if display.is_some() && user.display_name.is_none() {
            user.display_name = display;
            changed = true;
        }
        if changed {
            user.updated_at = now;
            db::users::update(&mut *tx, &user)
                .await
                .map_err(|e| format!("database error: {e}"))?;
        }
        tx.commit()
            .await
            .map_err(|e| format!("database error: {e}"))?;
        return Ok(user);
    }

    // 3. Auto-provision if allowed.
    if !state.config.oidc_auto_provision {
        return Err(
            "account not provisioned; ask an administrator to create your account first".to_owned(),
        );
    }

    let base = sanitize_username(
        preferred_username
            .or_else(|| verified_email.and_then(|e| e.split('@').next()))
            .unwrap_or(sub),
    );
    let mut tx = db::begin_write(&state.db)
        .await
        .map_err(|e| format!("database error: {e}"))?;
    let mut username = base.clone();
    let mut suffix = 2u32;
    while db::users::by_username(&mut *tx, &username)
        .await
        .map_err(|e| format!("database error: {e}"))?
        .is_some()
    {
        username = format!("{base}-{suffix}");
        suffix += 1;
    }

    let user = UserRow {
        id: UserId::new(),
        username,
        display_name: display,
        email: verified_email.map(str::to_owned),
        git_name: None,
        git_email: None,
        dotfiles_repo: None,
        password_hash: None,
        role: if is_admin {
            UserRole::Admin
        } else {
            UserRole::User
        },
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    db::users::insert(&mut *tx, &user)
        .await
        .map_err(|e| format!("database error: {e}"))?;
    db::users::link_identity(&mut *tx, user.id, issuer, sub, verified_email, now)
        .await
        .map_err(|e| format!("database error: {e}"))?;
    tx.commit()
        .await
        .map_err(|e| format!("database error: {e}"))?;
    Ok(user)
}

fn sanitize_username(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_matches(['-', '.']).to_owned();
    if out.is_empty() {
        format!("user-{}", &uuid::Uuid::now_v7().to_string()[..8])
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// JWT cryptographic signature & claims verification (ring)
// ---------------------------------------------------------------------------

async fn verify_id_token(
    runtime: &OidcRuntime,
    doc: &DiscoveryDoc,
    jwt: &str,
    client_id: &str,
    expected_nonce: &str,
    now_secs: i64,
) -> Result<IdTokenClaims, String> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err("malformed id_token JWT".to_owned());
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(parts[0])
        .map_err(|_| "invalid id_token header encoding".to_owned())?;
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| "invalid id_token payload encoding".to_owned())?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|_| "invalid id_token signature encoding".to_owned())?;

    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|_| "invalid id_token header JSON".to_owned())?;
    if !matches!(
        header.alg.as_str(),
        "RS256" | "RS384" | "RS512" | "ES256" | "ES384" | "EdDSA"
    ) {
        return Err(format!("unsupported id_token algorithm `{}`", header.alg));
    }

    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let mut jwks = runtime
        .jwks(&doc.jwks_uri, false)
        .await
        .map_err(|e| format!("JWKS fetch failed: {e}"))?;

    let mut matched = find_matching_jwks(&jwks, &header);
    if matched.is_empty() {
        // Key may have rotated: refresh JWKS once (rate-limited).
        jwks = runtime
            .jwks(&doc.jwks_uri, true)
            .await
            .map_err(|e| format!("JWKS refresh failed: {e}"))?;
        matched = find_matching_jwks(&jwks, &header);
    }
    if matched.is_empty() {
        return Err("no matching signing key found in JWKS".to_owned());
    }

    let sig_ok = matched.iter().any(|k| {
        verify_jwk_signature(k, &header.alg, signing_input.as_bytes(), &sig_bytes).is_ok()
    });
    if !sig_ok {
        return Err("id_token signature verification failed".to_owned());
    }

    let claims: IdTokenClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| "invalid id_token payload JSON".to_owned())?;

    // Strict OIDC Core §3.1.3.7 claim checks.
    if claims.iss.trim_end_matches('/') != doc.issuer.trim_end_matches('/') {
        return Err("id_token issuer mismatch".to_owned());
    }
    if claims.sub.trim().is_empty() {
        return Err("id_token subject is empty".to_owned());
    }
    if !claims.aud.contains(client_id) {
        return Err("id_token audience mismatch".to_owned());
    }
    if claims.aud.len() > 1 && claims.azp.as_deref() != Some(client_id) {
        return Err("id_token azp does not match client_id".to_owned());
    }
    if claims.exp <= now_secs - CLOCK_SKEW_SECS {
        return Err("id_token has expired".to_owned());
    }
    if let Some(nbf) = claims.nbf
        && nbf > now_secs + CLOCK_SKEW_SECS
    {
        return Err("id_token is not yet valid".to_owned());
    }
    let nonce = claims
        .nonce
        .as_deref()
        .ok_or_else(|| "id_token is missing nonce".to_owned())?;
    if !crypto::ct_eq(nonce, expected_nonce) {
        return Err("id_token nonce mismatch".to_owned());
    }

    Ok(claims)
}

fn find_matching_jwks<'a>(jwks: &'a JwksDoc, header: &JwtHeader) -> Vec<&'a Jwk> {
    jwks.keys
        .iter()
        .filter(|k| k.key_use.as_deref().is_none_or(|u| u == "sig"))
        .filter(|k| k.alg.as_deref().is_none_or(|a| a == header.alg))
        .filter(|k| match (&header.kid, &k.kid) {
            (Some(hk), Some(kk)) => hk == kk,
            (Some(_), None) => false,
            (None, _) => true,
        })
        .collect()
}

fn verify_jwk_signature(jwk: &Jwk, alg: &str, message: &[u8], sig: &[u8]) -> Result<(), ()> {
    match (alg, jwk.kty.as_str()) {
        ("RS256" | "RS384" | "RS512", "RSA") => {
            let n = URL_SAFE_NO_PAD
                .decode(jwk.n.as_deref().ok_or(())?)
                .map_err(|_| ())?;
            let e = URL_SAFE_NO_PAD
                .decode(jwk.e.as_deref().ok_or(())?)
                .map_err(|_| ())?;
            let params: &signature::RsaParameters = match alg {
                "RS256" => &signature::RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &signature::RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &signature::RSA_PKCS1_2048_8192_SHA512,
                _ => return Err(()),
            };
            signature::RsaPublicKeyComponents { n, e }
                .verify(params, message, sig)
                .map_err(|_| ())
        }
        ("ES256", "EC") if jwk.crv.as_deref() == Some("P-256") => {
            verify_ec(jwk, &signature::ECDSA_P256_SHA256_FIXED, 32, message, sig)
        }
        ("ES384", "EC") if jwk.crv.as_deref() == Some("P-384") => {
            verify_ec(jwk, &signature::ECDSA_P384_SHA384_FIXED, 48, message, sig)
        }
        ("EdDSA", "OKP") if jwk.crv.as_deref() == Some("Ed25519") => {
            let x = URL_SAFE_NO_PAD
                .decode(jwk.x.as_deref().ok_or(())?)
                .map_err(|_| ())?;
            signature::UnparsedPublicKey::new(&signature::ED25519, x)
                .verify(message, sig)
                .map_err(|_| ())
        }
        _ => Err(()),
    }
}

fn verify_ec(
    jwk: &Jwk,
    alg: &'static signature::EcdsaVerificationAlgorithm,
    coord_len: usize,
    message: &[u8],
    sig: &[u8],
) -> Result<(), ()> {
    let x = URL_SAFE_NO_PAD
        .decode(jwk.x.as_deref().ok_or(())?)
        .map_err(|_| ())?;
    let y = URL_SAFE_NO_PAD
        .decode(jwk.y.as_deref().ok_or(())?)
        .map_err(|_| ())?;
    if x.len() > coord_len || y.len() > coord_len {
        return Err(());
    }
    let mut uncompressed = Vec::with_capacity(1 + 2 * coord_len);
    uncompressed.push(0x04);
    uncompressed.extend(std::iter::repeat_n(0u8, coord_len - x.len()));
    uncompressed.extend_from_slice(&x);
    uncompressed.extend(std::iter::repeat_n(0u8, coord_len - y.len()));
    uncompressed.extend_from_slice(&y);
    signature::UnparsedPublicKey::new(alg, uncompressed)
        .verify(message, sig)
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_to_blocks_open_redirects() {
        assert_eq!(safe_return_to(None), "/");
        assert_eq!(safe_return_to(Some("")), "/");
        assert_eq!(safe_return_to(Some("/")), "/");
        assert_eq!(safe_return_to(Some("/#/projects")), "/#/projects");
        assert_eq!(safe_return_to(Some("https://evil.example")), "/");
        assert_eq!(safe_return_to(Some("//evil.example/path")), "/");
        assert_eq!(safe_return_to(Some("/\\evil.example")), "/");
        assert_eq!(safe_return_to(Some("/foo\r\nLocation: evil")), "/");
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
