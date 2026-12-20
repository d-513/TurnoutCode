//! A dashboard's page: an address with a token ([`url`]), the shell it opens ([`shell`]) and the files of
//! `dashboards/<name>/web/` ([`file`]). Public routes (no login): the token is the permission, for one
//! dashboard of one project, and what it serves runs in a frame that has no login, no network and no way
//! to leave. The policies and the shell are in [`turnout_protocol::dashboards::frame`], shared with
//! the desktop app (`docs/Dashboards.md`, "Page").

use crate::{
    artifacts,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use turnout_protocol::{
    api::API_PREFIX,
    artifacts::mime_type,
    dashboards::{
        CLIENT_JS, DashboardViewUrl,
        frame::{self, Part, WebFile},
    },
    ids::ProjectId,
    now_ms,
};

/// Where the shell of `name` of project `p` is until the address expires. The same address for a long
/// while, so that browsers keep what it serves.
pub fn url(secret: &str, p: ProjectId, name: &str, now: i64) -> DashboardViewUrl {
    let expires_at = frame::expires_at(now);
    DashboardViewUrl {
        url: format!(
            "{API_PREFIX}/dashboards/view/{}/",
            frame::mint(secret, p, name, expires_at)
        ),
        expires_at,
    }
}

/// The project and dashboard a token is for, while it works.
pub fn check(secret: &str, token: &str, now: i64) -> Option<(ProjectId, String)> {
    frame::check(secret, token, now)
}

/// `GET /dashboards/view/{token}/`
pub async fn shell(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    check(&state.config.secret_key, &token, now_ms()).ok_or_else(expired)?;
    let csp = frame::shell_csp(own(&headers, &token).as_ref());
    let etag = format!(
        "\"{}\"",
        blake3::hash(frame::SHELL_HTML.as_bytes()).to_hex()
    );
    Ok(respond(
        Part::Shell,
        &csp,
        "",
        &etag,
        "text/html; charset=utf-8",
        frame::SHELL_HTML.as_bytes().to_vec(),
        &headers,
    ))
}

/// `GET /dashboards/view/{token}/{*path}`: a file of `web/`, and only of `web/`.
pub async fn file(
    State(state): State<AppState>,
    Path((token, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let (p, name) = check(&state.config.secret_key, &token, now_ms()).ok_or_else(expired)?;
    let found = || ApiErr::NotFound(format!("{path} in the page of {name}"));
    let own = own(&headers, &token);
    let csp = frame::page_csp(own.as_ref());
    let allow = frame::page_allowlist(own.as_ref());
    // Only `web/…` is a page's: the URL says so, and `resolve` keeps what follows inside it.
    let rel = path
        .strip_prefix("web/")
        .or_else(|| (path == "web").then_some(""))
        .ok_or_else(found)?;
    let (etag, mime, bytes) = match frame::resolve(&name, rel).ok_or_else(found)? {
        WebFile::Client => (
            format!("\"{}\"", blake3::hash(CLIENT_JS.as_bytes()).to_hex()),
            mime_type("turnout.js"),
            CLIENT_JS.as_bytes().to_vec(),
        ),
        WebFile::Artifact(path) => {
            let (a, bytes) = artifacts::read(&state, p, &path)
                .await
                .map_err(|e| match e {
                    ApiErr::NotFound(_) => found(),
                    e => e,
                })?;
            (format!("\"{}\"", a.hash), mime_type(&path), bytes)
        }
    };
    Ok(respond(
        Part::Page,
        &csp,
        &allow,
        &etag,
        mime,
        bytes,
        &headers,
    ))
}

fn expired() -> ApiErr {
    ApiErr::NotFound("this link has expired".into())
}

/// The shell's own path as the browser reaches it: the host it asked for (the one a proxy in front of the
/// Hub forwards, if it says) and the token's path. `None` when the host is not a plain name or address.
fn own(headers: &HeaderMap, token: &str) -> Option<frame::Own> {
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))?
        .to_str()
        .ok()?
        .split(',')
        .next()?
        .trim();
    frame::Own::new(
        None,
        host,
        &format!("{API_PREFIX}/dashboards/view/{token}/"),
    )
}

fn respond(
    part: Part,
    csp: &str,
    allowlist: &str,
    etag: &str,
    mime: &str,
    bytes: Vec<u8>,
    request: &HeaderMap,
) -> Response {
    let fresh = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mut res = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        bytes.into_response()
    };
    for (k, v) in frame::headers(part, csp, allowlist, etag, mime) {
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            res.headers_mut().insert(k, v);
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_hold_for_one_dashboard() {
        let p = ProjectId::new();
        let a = url("k", p, "fan-out", 1_000);
        assert!(a.url.starts_with("/api/v1/dashboards/view/") && a.url.ends_with('/'));
        assert!(a.expires_at >= 1_000 + frame::VIEW_TTL_MS);
        let token = a.url.trim_end_matches('/').rsplit('/').next().unwrap();
        assert_eq!(check("k", token, 1_000), Some((p, "fan-out".to_owned())));
        // The same address for the whole window; another dashboard's is another.
        assert_eq!(url("k", p, "fan-out", 5_000), a);
        assert_ne!(url("k", p, "fan-in", 1_000).url, a.url);
        assert_eq!(check("k", token, a.expires_at), None);
        // The artifacts' view tokens are not these.
        let art = artifacts::view_token("k", p, 1_000).0;
        assert_eq!(check("k", &art, 1_000), None);
    }

    #[test]
    fn the_address_comes_from_the_host() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "hub.lan:7878".parse().unwrap());
        assert_eq!(
            own(&h, "T"),
            frame::Own::new(None, "hub.lan:7878", "/api/v1/dashboards/view/T/")
        );
        assert!(own(&h, "T").is_some());
        // A proxy that rewrites the host says which one the browser used.
        h.insert("x-forwarded-host", "dev.test:5173, other".parse().unwrap());
        assert_eq!(
            own(&h, "T"),
            frame::Own::new(None, "dev.test:5173", "/api/v1/dashboards/view/T/")
        );
        // Anything that could widen the policy is not used.
        h.insert("x-forwarded-host", "a.test; script-src *".parse().unwrap());
        assert_eq!(own(&h, "T"), None);
        assert_eq!(own(&HeaderMap::new(), "T"), None);
    }
}
