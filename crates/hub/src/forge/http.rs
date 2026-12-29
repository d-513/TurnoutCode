//! What the HTTP clients of all forges share: auth header, errors, conditional GETs.

use super::Conditional;
use serde::de::DeserializeOwned;
use std::time::Duration;

pub struct Http {
    client: reqwest::Client,
    /// API base without a trailing slash, e.g. `https://gitlab.example.com/api/v4`.
    base: String,
    auth: (&'static str, String),
    /// Extra headers every request carries.
    extra: Vec<(&'static str, &'static str)>,
    /// For error messages: "GitHub", "GitLab", …
    name: &'static str,
}

impl Http {
    pub fn new(
        name: &'static str,
        base: &str,
        auth: (&'static str, String),
        extra: Vec<(&'static str, &'static str)>,
    ) -> anyhow::Result<Self> {
        let client = crate::tls::http()
            .user_agent(concat!("turnout-hub/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            client,
            base: base.trim_end_matches('/').to_owned(),
            auth,
            extra,
            name,
        })
    }

    /// `path` is relative to the API base, or a full URL.
    pub fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else {
            format!("{}{path}", self.base)
        };
        let mut rb = self
            .client
            .request(method, url)
            .header(self.auth.0, &self.auth.1);
        for (k, v) in &self.extra {
            rb = rb.header(*k, *v);
        }
        rb
    }

    pub async fn check(&self, resp: reqwest::Response) -> anyhow::Result<reqwest::Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!(
            "{} API {status}: {}",
            self.name,
            body.chars().take(500).collect::<String>()
        )
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        let resp = self.req(reqwest::Method::GET, path).send().await?;
        Ok(self.check(resp).await?.json().await?)
    }

    pub async fn get_text(&self, path: &str) -> anyhow::Result<String> {
        let resp = self.req(reqwest::Method::GET, path).send().await?;
        Ok(self.check(resp).await?.text().await?)
    }

    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> anyhow::Result<T> {
        let resp = self
            .req(reqwest::Method::POST, path)
            .json(body)
            .send()
            .await?;
        Ok(self.check(resp).await?.json().await?)
    }

    /// GET with `If-None-Match`. A host that sends no ETag gets one made from the body, so an
    /// unchanged answer is `NotModified` either way.
    pub async fn conditional<T: DeserializeOwned>(
        &self,
        path: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<T>> {
        let mut rb = self.req(reqwest::Method::GET, path);
        if let Some(e) = etag.filter(|e| !e.starts_with(BODY_TAG)) {
            rb = rb.header(reqwest::header::IF_NONE_MATCH, e);
        }
        let resp = rb.send().await?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(Conditional::NotModified);
        }
        let resp = self.check(resp).await?;
        let header = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = resp.bytes().await?;
        let tag =
            header.unwrap_or_else(|| format!("{BODY_TAG}{}", &blake3::hash(&body).to_hex()[..32]));
        if etag == Some(tag.as_str()) {
            return Ok(Conditional::NotModified);
        }
        Ok(Conditional::Modified {
            etag: Some(tag),
            value: serde_json::from_slice(&body)?,
        })
    }
}

/// Marks an ETag that Turnout made from a body (never sent to the host).
const BODY_TAG: &str = "turnout:";

/// Keep an optional string only when it has non-whitespace content (forges like Gitea often
/// send `""` for absent URLs or descriptions).
pub fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.trim().is_empty())
}

/// Split a composite ETag made by [`join_etags`] (`"<primary>\n<secondary>"`).
pub fn split_etags(etag: Option<&str>) -> (Option<&str>, Option<&str>) {
    let Some(e) = etag else {
        return (None, None);
    };
    match e.split_once('\n') {
        Some((a, b)) => ((!a.is_empty()).then_some(a), (!b.is_empty()).then_some(b)),
        None => ((!e.is_empty()).then_some(e), None),
    }
}

/// Join two optional ETags into one composite tag.
pub fn join_etags(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(format!(
            "{}\n{}",
            a.unwrap_or_default(),
            b.unwrap_or_default()
        )),
    }
}

/// Percent-encode one path segment (GitLab wants `group%2Frepo` as a project id).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
