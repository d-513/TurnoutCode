//! How the Hub reaches an API backend: an HTTP client over direct TCP/TLS, a local Unix socket,
//! or a node that forwards the bytes (`StreamHeader::Forward`).
//!
//! The forwarded case is a loopback listener on the Hub: each connection reqwest makes to it
//! becomes one `Forward` stream to the node, which connects to the configured target. With an
//! `https://` URL the TLS session runs end to end (the node sees only ciphertext); the URL's
//! host is resolved to the listener so certificates are still checked against it. An IP literal
//! can't be resolved like that: then the URL goes to `127.0.0.1`, which needs a pinned
//! `server_cert` (host names aren't checked against it) or `insecure_tls`.

use super::Problem;
use crate::{db, state::AppState};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;
use turnout_protocol::{
    ids::NodeId,
    model::{IsolationTier, NodeStatus},
    rpc::StreamHeader,
    sandboxes::{BackendRoute, BackendStatus, ForwardTarget, parse_target},
};

/// TLS choices of a backend.
#[derive(Clone, Debug, Default)]
pub struct Tls {
    /// PEM client certificate + key (Incus).
    pub identity: Option<(String, String)>,
    /// PEM server certificate to trust instead of the system roots.
    pub server_cert: Option<String>,
    pub insecure: bool,
}

/// A client for one backend, and where its API is. Keeps a forwarding listener alive.
#[derive(Clone)]
pub struct Http {
    pub client: reqwest::Client,
    /// `scheme://host[:port]` without a trailing slash.
    pub base: String,
    _forward: Option<Arc<LocalForward>>,
}

impl Http {
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

/// Where to connect.
pub enum Endpoint<'a> {
    /// `http(s)://host:port`.
    Url(&'a str),
    /// A Unix socket on the Hub (`direct`), or the path is irrelevant (`via_node` decides).
    Socket(PathBuf),
}

/// Requests may wait this long by default (Incus operation waits set their own).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn connect(
    state: &AppState,
    route: &BackendRoute,
    endpoint: Endpoint<'_>,
    tls: &Tls,
) -> Result<Http, Problem> {
    let builder = || -> Result<reqwest::ClientBuilder, Problem> {
        let mut b = crate::tls::http()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .danger_accept_invalid_certs(tls.insecure)
            .user_agent(concat!("turnout-hub/", env!("CARGO_PKG_VERSION")));
        if let Some((cert, key)) = &tls.identity {
            let pem = format!("{}\n{}", cert.trim(), key.trim());
            let id = reqwest::Identity::from_pem(pem.as_bytes())
                .map_err(|e| Problem::misconfigured(format!("client certificate: {e}")))?;
            b = b.identity(id);
        }
        if let Some(cert) = tls.server_cert.as_deref().filter(|c| !c.trim().is_empty()) {
            let c = reqwest::Certificate::from_pem(cert.as_bytes())
                .map_err(|e| Problem::misconfigured(format!("server certificate: {e}")))?;
            // Self-signed Incus certificates rarely name the host they are reached by.
            b = b.tls_certs_only([c]).danger_accept_invalid_hostnames(true);
        }
        Ok(b)
    };
    let build = |b: reqwest::ClientBuilder| {
        b.build()
            .map_err(|e| Problem::misconfigured(format!("HTTP client: {e}")))
    };
    match route {
        BackendRoute::Direct => match endpoint {
            Endpoint::Url(url) => Ok(Http {
                client: build(builder()?)?,
                base: base_of(url)?,
                _forward: None,
            }),
            Endpoint::Socket(path) => {
                #[cfg(unix)]
                {
                    Ok(Http {
                        client: build(builder()?.unix_socket(path))?,
                        base: "http://localhost".into(),
                        _forward: None,
                    })
                }
                #[cfg(not(unix))]
                {
                    let _ = path;
                    Err(Problem::misconfigured("no Unix sockets on this Hub"))
                }
            }
        },
        BackendRoute::ViaNode { node_id, target } => {
            usable_route(state, *node_id).await?;
            let parsed = parse_target(target).ok_or_else(|| {
                Problem::misconfigured(format!("`{target}` is neither host:port nor a socket path"))
            })?;
            let fwd = LocalForward::start(state.clone(), *node_id, target.clone())
                .await
                .map_err(|e| Problem::unreachable(format!("local forward: {e}")))?;
            let port = fwd.addr.port();
            let (client, base) = match (parsed, endpoint) {
                (ForwardTarget::Tcp(_), Endpoint::Url(url)) => {
                    let u = reqwest::Url::parse(url)
                        .map_err(|e| Problem::misconfigured(format!("URL `{url}`: {e}")))?;
                    let host = u.host_str().unwrap_or("localhost").to_owned();
                    let is_ip = host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[');
                    if is_ip {
                        let pinned = tls
                            .server_cert
                            .as_deref()
                            .is_some_and(|c| !c.trim().is_empty());
                        if u.scheme() == "https" && !pinned && !tls.insecure {
                            return Err(Problem::misconfigured(
                                "through a computer, an https URL with an IP address needs the \
                                 server certificate (server_cert), or use a host name",
                            ));
                        }
                        (
                            build(builder()?)?,
                            format!("{}://127.0.0.1:{port}", u.scheme()),
                        )
                    } else {
                        let b = builder()?.resolve(&host, fwd.addr);
                        (build(b)?, format!("{}://{host}:{port}", u.scheme()))
                    }
                }
                // A socket (or a TCP target without a URL) speaks plain HTTP.
                _ => (build(builder()?)?, format!("http://127.0.0.1:{port}")),
            };
            Ok(Http {
                client,
                base,
                _forward: Some(Arc::new(fwd)),
            })
        }
    }
}

fn base_of(url: &str) -> Result<String, Problem> {
    let u = reqwest::Url::parse(url.trim())
        .map_err(|e| Problem::misconfigured(format!("URL `{url}`: {e}")))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(Problem::misconfigured(format!(
            "URL `{url}` must start with https://"
        )));
    }
    Ok(u.as_str().trim_end_matches('/').to_owned())
}

/// The route node must be a computer that is online.
pub async fn usable_route(state: &AppState, node: NodeId) -> Result<(), Problem> {
    let n = db::nodes::get(&state.db, node)
        .await
        .map_err(|e| Problem::unreachable(e.to_string()))?
        .ok_or_else(|| Problem::misconfigured("the node it goes through was removed"))?;
    if n.isolation_tier == IsolationTier::Sandboxed {
        return Err(Problem::misconfigured(
            "a sandbox can't be a route; pick a computer",
        ));
    }
    if !matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
        || !state.nodes.is_online(node).await
    {
        return Err(Problem {
            status: BackendStatus::RouteOffline,
            reason: format!("{} is offline", n.name),
        });
    }
    Ok(())
}

/// A loopback listener whose connections are piped through a node.
struct LocalForward {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LocalForward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalForward {
    async fn start(state: AppState, node: NodeId, target: String) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let (state, target) = (state.clone(), target.clone());
                tokio::spawn(async move {
                    let header = StreamHeader::Forward {
                        target: target.clone(),
                    };
                    let (mut send, mut recv) = match state.nodes.open_stream(node, header).await {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::debug!(%node, error = %e, "forward stream");
                            return;
                        }
                    };
                    let (mut r, mut w) = sock.into_split();
                    let up = async {
                        tokio::io::copy(&mut r, &mut send).await?;
                        send.finish().map_err(std::io::Error::other)
                    };
                    let down = async {
                        tokio::io::copy(&mut recv, &mut w).await?;
                        w.shutdown().await
                    };
                    let _ = tokio::join!(up, down);
                });
            }
        });
        Ok(Self { addr, task })
    }
}
