//! Zero-config Hub discovery + enrollment over the Hub's HTTP API. OWNER: W4.
//!
//! * [`discover`]: `GET {hub_url}/api/v1/health` → Hub iroh `EndpointId` (public route), used
//!   when neither `TURNOUT_HUB_ENDPOINT_ID` nor a readable `TURNOUT_HUB_ENDPOINT_FILE` is set,
//!   and the Hub's direct UDP addresses, dialed directly (a LAN needs no relay or internet).
//! * [`mint_join_token`]: auto-enroll. When the node has never joined and no
//!   `TURNOUT_JOIN_TOKEN` is configured, but `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` are, mint a
//!   one-time join token via `POST /api/v1/nodes/join-tokens`. The token is used for exactly one
//!   `Hello` and never persisted; afterwards the Hub recognizes the node by `node_id` + iroh
//!   `EndpointId`.

use std::time::Duration;
use turnout_protocol::api::{
    API_PREFIX, CreateJoinTokenRequest, HealthResponse, JoinTokenResponse, routes,
};

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(crate::tls::http().timeout(HTTP_TIMEOUT).build()?)
}

fn url(base: &str, route: &str) -> String {
    format!("{}{API_PREFIX}{route}", base.trim_end_matches('/'))
}

/// Ask the Hub for its iroh `EndpointId` and direct addresses (`GET /health`, public).
pub async fn discover(hub_url: &str) -> anyhow::Result<HealthResponse> {
    Ok(client()?
        .get(url(hub_url, routes::HEALTH))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// The Hub's direct addresses from `/health` (unparsable ones skipped).
pub fn health_addrs(h: &HealthResponse) -> Vec<std::net::SocketAddr> {
    h.addrs
        .iter()
        .filter_map(|a| a.trim().parse().ok())
        .collect()
}

/// Mint a one-time join token for a top-level node called `name`.
pub async fn mint_join_token(
    hub_url: &str,
    api_token: &str,
    name: &str,
) -> anyhow::Result<JoinTokenResponse> {
    let resp = client()?
        .post(url(hub_url, routes::NODE_JOIN_TOKENS))
        .bearer_auth(api_token)
        .json(&CreateJoinTokenRequest {
            name: name.to_owned(),
            parent_node_id: None,
        })
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("POST join-tokens failed ({status}): {}", body.trim());
    }
    Ok(resp.json().await?)
}

/// Read `hub.addrs` (one `SocketAddr` per line; bad lines skipped). Missing file = none.
pub async fn read_addr_hints(path: &std::path::Path) -> Vec<std::net::SocketAddr> {
    match tokio::fs::read_to_string(path).await {
        Ok(s) => s.lines().filter_map(|l| l.trim().parse().ok()).collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;

    #[tokio::test]
    async fn addr_hints_and_enroll_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.addrs");
        assert!(read_addr_hints(&path).await.is_empty());
        std::fs::write(&path, "127.0.0.1:4242\n garbage \n[::1]:4243\n").unwrap();
        let hints = read_addr_hints(&path).await;
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[0].port(), 4242);

        let mut cfg = DaemonConfig::for_home(dir.path());
        cfg.hub_endpoint_file = Some(dir.path().join("hub.endpoint"));
        assert_eq!(cfg.hub_addrs_file(), Some(path));
        cfg.hub_url = Some("http://127.0.0.1:7878".into());
        cfg.api_token = Some("  ".into());
        assert!(
            cfg.auto_enroll().is_none(),
            "blank token disables auto-enroll"
        );
        cfg.api_token = Some("tok".into());
        assert_eq!(cfg.auto_enroll(), Some(("http://127.0.0.1:7878", "tok")));
        cfg.join_token = Some(String::new());
        assert!(cfg.configured_join_token().is_none());
        let health = HealthResponse {
            ok: true,
            version: "1".into(),
            endpoint_id: None,
            addrs: vec![
                "192.168.1.10:4242".into(),
                "nonsense".into(),
                "[fd00::1]:4242".into(),
            ],
        };
        assert_eq!(health_addrs(&health).len(), 2);
        assert_eq!(
            url("http://h:1/", routes::HEALTH),
            "http://h:1/api/v1/health"
        );
    }
}
