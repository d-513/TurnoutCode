//! Thin typed HTTP client over `turnout_protocol::api`.

use anyhow::{Context, anyhow};
use reqwest::{Method, StatusCode};
use serde::{Serialize, de::DeserializeOwned};
use turnout_protocol::api::{API_PREFIX, ApiError};

#[derive(Clone)]
pub struct HubClient {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
}

/// Fill `{param}` placeholders of an axum-style route template (values are URL-escaped).
pub fn fill(template: &str, params: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (k, v) in params {
        out = out.replace(&format!("{{{k}}}"), &escape(v));
    }
    out
}

fn escape(s: &str) -> String {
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

/// Human message for a non-2xx response.
pub fn error_message(status: StatusCode, body: &str, what: &str) -> String {
    if let Ok(e) = serde_json::from_str::<ApiError>(body) {
        return format!(
            "{what}: {} ({}, HTTP {})",
            e.message,
            e.code,
            status.as_u16()
        );
    }
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
    ) && body.trim().is_empty()
    {
        return format!(
            "{what}: endpoint not supported by this Hub (HTTP {})",
            status.as_u16()
        );
    }
    let body = body.trim();
    if body.is_empty() {
        format!("{what}: HTTP {status}")
    } else {
        format!("{what}: HTTP {status}: {body}")
    }
}

impl HubClient {
    pub fn new(hub_url: &str, token: Option<String>) -> anyhow::Result<Self> {
        let hub = hub_url.trim_end_matches('/');
        if !(hub.starts_with("http://") || hub.starts_with("https://")) {
            return Err(anyhow!(
                "hub URL must start with http:// or https://: {hub_url}"
            ));
        }
        Ok(Self {
            base: format!("{hub}{API_PREFIX}"),
            token: token.filter(|t| !t.is_empty()),
            http: {
                // reqwest has no crypto provider of its own (see the workspace Cargo.toml). The
                // others use iroh's, with post-quantum key exchange; the CLI has no iroh and only
                // talks to the user's own Hub.
                #[allow(deprecated)]
                let ring = rustls::crypto::ring::default_provider();
                let _ = ring.install_default();
                reqwest::Client::builder()
            }
            .timeout(std::time::Duration::from_secs(60))
            .build()?,
        })
    }

    /// The WebSocket address of a route, with the token in the query (`ws://` for `http://`,
    /// `wss://` for `https://`).
    pub fn ws_url(&self, path: &str) -> anyhow::Result<String> {
        let url = self.url(path);
        let url = if let Some(rest) = url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if let Some(rest) = url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else {
            return Err(anyhow!("not an http(s) address: {}", self.base));
        };
        Ok(match &self.token {
            Some(t) => format!("{url}?token={}", escape(t)),
            None => url,
        })
    }

    /// The Hub's address without the API prefix: what `turnoutd join` takes.
    pub fn hub_url(&self) -> &str {
        self.base.strip_suffix(API_PREFIX).unwrap_or(&self.base)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn send<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> anyhow::Result<String> {
        let what = format!("{method} {path}");
        let mut req = self.http.request(method, self.url(path));
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.with_context(|| {
            format!("{what}: cannot reach Hub at {} (is it running?)", self.base)
        })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!(error_message(status, &text, &what)));
        }
        Ok(text)
    }

    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> anyhow::Result<T> {
        let text = self.send::<()>(Method::GET, path, query, None).await?;
        serde_json::from_str(&text).with_context(|| format!("decoding GET {path}"))
    }

    pub async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> anyhow::Result<T> {
        let text = self.send(Method::POST, path, &[], Some(body)).await?;
        serde_json::from_str(&text).with_context(|| format!("decoding POST {path}"))
    }

    pub async fn patch<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> anyhow::Result<T> {
        let text = self.send(Method::PATCH, path, &[], Some(body)).await?;
        serde_json::from_str(&text).with_context(|| format!("decoding PATCH {path}"))
    }

    /// Raw bytes both ways (artifacts).
    pub async fn raw(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<Vec<u8>> {
        let what = format!("{method} {path}");
        let mut req = self.http.request(method, self.url(path)).query(query);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let resp = req.send().await.with_context(|| {
            format!("{what}: cannot reach Hub at {} (is it running?)", self.base)
        })?;
        let status = resp.status();
        let bytes = resp.bytes().await.unwrap_or_default();
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            return Err(anyhow!(error_message(status, &text, &what)));
        }
        Ok(bytes.to_vec())
    }

    /// POST/DELETE whose response body may be empty; returns JSON (or `null`).
    pub async fn call_value(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        let text = self.send(method, path, &[], body).await?;
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::api::routes;

    #[test]
    fn fills_templates() {
        assert_eq!(
            fill(routes::BLOCK_EVENTS, &[("block_id", "abc")]),
            "/blocks/abc/events"
        );
        assert_eq!(
            fill("/x/{a}/{b}", &[("a", "1"), ("b", "a b/c")]),
            "/x/1/a%20b%2Fc"
        );
    }

    #[test]
    fn base_url() {
        let c = HubClient::new("http://h:7878/", None).unwrap();
        assert_eq!(c.url(routes::NODES), "http://h:7878/api/v1/nodes");
        assert!(HubClient::new("h:7878", None).is_err());
        let c = HubClient::new("https://hub", Some(String::new())).unwrap();
        assert!(c.token.is_none());
    }

    #[test]
    fn error_messages() {
        let body = r#"{"code":"conflict","message":"branch leased"}"#;
        assert_eq!(
            error_message(StatusCode::CONFLICT, body, "POST /x"),
            "POST /x: branch leased (conflict, HTTP 409)"
        );
        assert_eq!(
            error_message(StatusCode::METHOD_NOT_ALLOWED, "", "DELETE /p"),
            "DELETE /p: endpoint not supported by this Hub (HTTP 405)"
        );
        assert_eq!(
            error_message(StatusCode::BAD_GATEWAY, "oops", "GET /y"),
            "GET /y: HTTP 502 Bad Gateway: oops"
        );
    }
}
