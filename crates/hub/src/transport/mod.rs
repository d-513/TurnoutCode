//! iroh transport (blueprint §3). OWNER: W3.
//!
//! * [`bind_endpoint`]: load/create `<data_dir>/hub.key` (iroh `SecretKey`), bind an
//!   `iroh::Endpoint` with ALPN `turnout_protocol::rpc::ALPN`, write the `EndpointId` to
//!   `<data_dir>/hub.endpoint` for local daemons, plus loopback direct-address hints in
//!   `<data_dir>/hub.addrs` (one `SocketAddr` per line) for fast/offline local dials. The
//!   endpoint's current direct addresses (all interfaces) are kept in
//!   [`NodeRegistry::hub_addrs`] and served by `GET /health`, so nodes on a LAN dial them
//!   directly (no relay, no internet). Relays (n0) and n0 DNS lookup stay on for nodes elsewhere.
//! * [`serve`]: accept connections; per connection read the `StreamHeader::Control` stream,
//!   run the `Hello`/`Welcome` handshake through `DaemonHandler::node_connected`, then
//!   dispatch control frames and accept `Git` / `BlobPut` / `BlobGet` streams.
//! * [`NodeRegistry`]: map `NodeId` -> live connection; request/response correlation by
//!   `req_id`; open hub->daemon streams (`Pty`, `Vnc`, `Tcp`).
//!
//! Connection lifecycle: the daemon's **first** bi-stream must be `Control` + `Hello`
//! (20s deadline). On `Welcome` the node is registered (replacing — and closing — any older
//! connection of the same node). Data streams are accepted only after the handshake. When
//! the connection dies, pending hub->daemon requests fail with `node_offline` and
//! `DaemonHandler::node_disconnected` is called (unless a newer connection replaced it).
//!
//! `DaemonEvent`s are delivered to the handler **in order** (one task per connection);
//! `DaemonRequest`s are handled concurrently. `DaemonRequest::MissingBlobs` ("has" query)
//! is answered by the transport directly from the vault.

pub mod git_stream;
pub mod vault;

use crate::{
    config::HubConfig,
    state::{AppState, DaemonHandler},
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Mutex, RwLock, mpsc, oneshot},
};
use turnout_protocol::{
    PROTOCOL_VERSION,
    framing::{read_frame, write_frame},
    ids::NodeId,
    link::{LinkPath, NodeLink},
    rpc::{
        BlobAck, DaemonEvent, DaemonRequest, DaemonResponse, DaemonToHub, HubRequest, HubResponse,
        HubToDaemon, ReqId, RpcError, RpcResult, StreamHeader, rpc_error_codes,
    },
};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Default deadline for [`NodeRegistry::request`].
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Foundation implementation (W3 may extend: relay config, metrics, ...).
pub async fn bind_endpoint(cfg: &HubConfig) -> anyhow::Result<iroh::Endpoint> {
    let key_path = cfg.hub_data_dir.join("hub.key");
    let secret = match tokio::fs::read(&key_path).await {
        Ok(bytes) => {
            let arr: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} must contain 32 raw bytes", key_path.display()))?;
            iroh::SecretKey::from_bytes(&arr)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let k = iroh::SecretKey::generate();
            write_secret(&key_path, &k.to_bytes()).await?;
            k
        }
        Err(e) => return Err(e.into()),
    };
    let mut builder = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(secret)
        .alpns(vec![turnout_protocol::rpc::ALPN.to_vec()])
        .transport_config(transport_config());
    if cfg.hub_iroh_port != 0 {
        // A fixed port on both families (a firewall rule can name it); IPv6 may be missing.
        builder = builder
            .bind_addr(std::net::SocketAddr::from((
                [0, 0, 0, 0],
                cfg.hub_iroh_port,
            )))?
            .bind_addr_with_opts(
                std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, cfg.hub_iroh_port)),
                iroh::endpoint::BindOpts::default().set_is_required(false),
            )?;
    }
    let endpoint = builder.bind().await?;
    tokio::fs::write(
        cfg.hub_data_dir.join("hub.endpoint"),
        endpoint.id().to_string(),
    )
    .await?;
    // Direct-address hints for daemons on this machine (read by turnoutd next to
    // `hub.endpoint`), so local dials don't depend on relay/DNS discovery.
    let hints = local_addr_hints(&endpoint.bound_sockets());
    tokio::fs::write(cfg.hub_data_dir.join("hub.addrs"), hints.join("\n")).await?;
    tracing::info!(endpoint_id = %endpoint.id(), addrs = ?hints, "iroh endpoint bound");
    Ok(endpoint)
}

/// QUIC settings shared by the Hub and nodes (`turnoutd` uses the same function's twin).
///
/// iroh's defaults allow 100 concurrent bi-streams per direction; every PTY, VNC, preview TCP
/// connection, sandbox-route forward, Git and blob transfer is one, so a busy preview page
/// could make the next `open_bi` wait. Everything else (keep-alive 5 s, idle timeout 30 s,
/// per-path idle 15 s direct / 30 s relay) stays iroh's: tuned for its holepunching.
pub fn transport_config() -> iroh::endpoint::QuicTransportConfig {
    iroh::endpoint::QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(MAX_STREAMS.into())
        .build()
}

/// Concurrent bi-streams each side may open on one Hub <-> node connection.
pub const MAX_STREAMS: u32 = 1024;

/// What carries a connection now: the selected path, or `None` before one is chosen.
pub fn selected_path(conn: &iroh::endpoint::Connection) -> Option<(LinkPath, String, Duration)> {
    let paths = conn.paths();
    let p = paths.iter().find(|p| p.is_selected())?;
    let (path, via) = describe(p.remote_addr());
    Some((path, via, p.rtt()))
}

/// A path's kind and where it goes, in words for logs and the Nodes page.
pub fn describe(addr: &iroh::TransportAddr) -> (LinkPath, String) {
    match addr {
        iroh::TransportAddr::Ip(a) => (LinkPath::Direct, a.to_string()),
        iroh::TransportAddr::Relay(url) => (
            LinkPath::Relay,
            url.host_str()
                .map(str::to_owned)
                .unwrap_or_else(|| url.to_string()),
        ),
        other => (LinkPath::Relay, format!("{other:?}")),
    }
}

/// Log every change of the path that carries `conn` (direct <-> relay, new address after a
/// network change) until the connection closes.
pub async fn log_paths(conn: iroh::endpoint::Connection, peer: String) {
    use futures::StreamExt;
    let mut events = conn.path_events();
    while let Some(ev) = events.next().await {
        match ev {
            iroh::endpoint::PathEvent::Selected { remote_addr, .. } => {
                let (path, via) = describe(&remote_addr);
                tracing::info!(%peer, ?path, %via, "iroh path selected");
            }
            iroh::endpoint::PathEvent::Opened { remote_addr, .. } => {
                tracing::debug!(%peer, addr = ?remote_addr, "iroh path opened")
            }
            iroh::endpoint::PathEvent::Closed { remote_addr, .. } => {
                tracing::debug!(%peer, addr = ?remote_addr, "iroh path closed")
            }
            _ => {}
        }
    }
}

/// Bound sockets as dialable local addresses (unspecified IPs -> loopback).
fn local_addr_hints(bound: &[std::net::SocketAddr]) -> Vec<String> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    bound
        .iter()
        .map(|a| {
            let mut a = *a;
            if a.ip().is_unspecified() {
                a.set_ip(match a.ip() {
                    IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                    IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
                });
            }
            a.to_string()
        })
        .collect()
}

async fn write_secret(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts.open(path).await?;
    f.write_all(bytes).await?;
    f.sync_all().await
}

/// Accept loop. Runs until the endpoint is closed.
pub async fn serve(state: AppState, endpoint: iroh::Endpoint, handler: Arc<dyn DaemonHandler>) {
    tracing::info!(endpoint_id = %endpoint.id(), "iroh transport accepting daemons");
    tokio::spawn(follow_own_addrs(state.nodes.clone(), endpoint.clone()));
    while let Some(incoming) = endpoint.accept().await {
        let state = state.clone();
        let handler = handler.clone();
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => c,
                Err(e) => {
                    tracing::debug!(error = %e, "incoming iroh connection failed");
                    return;
                }
            };
            if conn.alpn() != turnout_protocol::rpc::ALPN {
                conn.close(1u32.into(), b"bad alpn");
                return;
            }
            let remote = conn.remote_id();
            if let Err(e) = handle_connection(state, handler, conn).await {
                tracing::info!(%remote, error = %e, "daemon connection ended");
            }
        });
    }
    tracing::info!("iroh endpoint closed; transport stopped");
}

/// Keep [`NodeRegistry::hub_addrs`] (served by `GET /health`) at the endpoint's current
/// direct addresses: they change with the network (Wi-Fi, DHCP, VPN up or down).
async fn follow_own_addrs(nodes: NodeRegistry, endpoint: iroh::Endpoint) {
    use iroh::Watcher;
    let mut watch = endpoint.watch_addr();
    let closed = endpoint.closed();
    tokio::pin!(closed);
    loop {
        let addrs: Vec<String> = watch.get().ip_addrs().map(|a| a.to_string()).collect();
        if *nodes.hub_addrs.read().expect("hub_addrs lock") != addrs {
            tracing::info!(?addrs, "hub iroh addresses");
            *nodes.hub_addrs.write().expect("hub_addrs lock") = addrs;
        }
        tokio::select! {
            _ = &mut closed => return,
            r = watch.updated() => if r.is_err() { return },
        }
    }
}

type Pending = Mutex<HashMap<ReqId, oneshot::Sender<RpcResult<DaemonResponse>>>>;

/// One live daemon connection.
struct NodeConn {
    conn: iroh::endpoint::Connection,
    endpoint_id: String,
    tx: mpsc::Sender<HubToDaemon>,
    pending: Pending,
}

impl NodeConn {
    async fn fail_pending(&self) {
        let mut p = self.pending.lock().await;
        for (_, tx) in p.drain() {
            let _ = tx.send(Err(offline_err("connection closed")));
        }
    }
}

fn offline_err(msg: &str) -> RpcError {
    RpcError {
        code: rpc_error_codes::NODE_OFFLINE.into(),
        message: msg.into(),
    }
}

async fn handle_connection(
    state: AppState,
    handler: Arc<dyn DaemonHandler>,
    conn: iroh::endpoint::Connection,
) -> anyhow::Result<()> {
    let endpoint_id = conn.remote_id().to_string();

    // ---- handshake -------------------------------------------------------------------
    let handshake = async {
        let (send, mut recv) = conn.accept_bi().await?;
        let header: StreamHeader = read_frame(&mut recv).await?;
        anyhow::ensure!(
            header == StreamHeader::Control,
            "first stream must be Control, got {header:?}"
        );
        let hello = match read_frame::<_, DaemonToHub>(&mut recv).await? {
            DaemonToHub::Hello(h) => h,
            other => anyhow::bail!("expected Hello, got {other:?}"),
        };
        anyhow::Ok((send, recv, hello))
    };
    let (mut send, recv, hello) = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake)
        .await
        .map_err(|_| anyhow::anyhow!("handshake timed out"))??;

    let verdict = if hello.protocol_version != PROTOCOL_VERSION {
        Err(format!(
            "protocol version {} unsupported (hub speaks {PROTOCOL_VERSION})",
            hello.protocol_version
        ))
    } else {
        handler.node_connected(hello, endpoint_id.clone()).await
    };
    let welcome = match verdict {
        Ok(w) => w,
        Err(reason) => {
            tracing::warn!(%endpoint_id, %reason, "daemon rejected");
            let _ = write_frame(&mut send, &HubToDaemon::Rejected { reason }).await;
            let _ = send.finish();
            let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
            conn.close(2u32.into(), b"rejected");
            return Ok(());
        }
    };
    let node_id = welcome.node_id;
    write_frame(&mut send, &HubToDaemon::Welcome(welcome)).await?;

    // ---- register ----------------------------------------------------------------------
    let (tx, mut rx) = mpsc::channel::<HubToDaemon>(256);
    let node = Arc::new(NodeConn {
        conn: conn.clone(),
        endpoint_id: endpoint_id.clone(),
        tx: tx.clone(),
        pending: Mutex::new(HashMap::new()),
    });
    state.nodes.register(node_id, node.clone()).await;
    let path = selected_path(&conn);
    tracing::info!(%node_id, %endpoint_id, ?path, "daemon connected");
    let paths = tokio::spawn(log_paths(conn.clone(), node_id.to_string()));

    // Writer: serializes all hub->daemon control frames.
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Err(e) = write_frame(&mut send, &msg).await {
                tracing::debug!(error = %e, "control write failed");
                break;
            }
        }
        let _ = send.finish();
    });

    // Ordered event delivery.
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<DaemonEvent>();
    let ev_handler = handler.clone();
    let events = tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            ev_handler.on_event(node_id, ev).await;
        }
    });

    // Data streams (Git / BlobPut / BlobGet).
    let data_state = state.clone();
    let data_conn = conn.clone();
    let data = tokio::spawn(async move {
        while let Ok((send, recv)) = data_conn.accept_bi().await {
            let st = data_state.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_data_stream(st, node_id, send, recv).await {
                    tracing::debug!(%node_id, error = %e, "data stream failed");
                }
            });
        }
    });

    // Control reader.
    let res = control_reader(&state, &handler, node_id, &node, recv, &tx, &ev_tx).await;

    // ---- teardown ----------------------------------------------------------------------
    drop(ev_tx);
    data.abort();
    paths.abort();
    writer.abort();
    let _ = events.await;
    node.fail_pending().await;
    conn.close(0u32.into(), b"bye");
    if state.nodes.unregister(node_id, &node).await {
        handler.node_disconnected(node_id).await;
        tracing::info!(%node_id, "daemon disconnected");
    }
    res
}

async fn control_reader(
    state: &AppState,
    handler: &Arc<dyn DaemonHandler>,
    node_id: NodeId,
    node: &Arc<NodeConn>,
    mut recv: iroh::endpoint::RecvStream,
    tx: &mpsc::Sender<HubToDaemon>,
    ev_tx: &mpsc::UnboundedSender<DaemonEvent>,
) -> anyhow::Result<()> {
    loop {
        let msg: DaemonToHub = match read_frame(&mut recv).await {
            Ok(m) => m,
            Err(turnout_protocol::framing::FrameError::Closed) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        match msg {
            DaemonToHub::Hello(_) => tracing::warn!(%node_id, "duplicate Hello ignored"),
            // Not behind events that take long, such as one that starts the next chat.
            DaemonToHub::Notify(ev @ (DaemonEvent::Live { .. } | DaemonEvent::Sync(_))) => {
                handler.on_event(node_id, ev).await
            }
            DaemonToHub::Notify(ev) => {
                let _ = ev_tx.send(ev);
            }
            DaemonToHub::Request { req_id, body } => {
                let handler = handler.clone();
                let tx = tx.clone();
                let vault = state.vault.clone();
                tokio::spawn(async move {
                    let result = match body {
                        DaemonRequest::MissingBlobs { hashes } => Ok(HubResponse::MissingBlobs(
                            vault::missing(&vault, &hashes).await,
                        )),
                        other => handler.on_request(node_id, other).await,
                    };
                    let _ = tx.send(HubToDaemon::Response { req_id, result }).await;
                });
            }
            DaemonToHub::Response { req_id, result } => {
                if let Some(waiter) = node.pending.lock().await.remove(&req_id) {
                    let _ = waiter.send(result);
                } else {
                    tracing::debug!(%node_id, req_id, "response for unknown request");
                }
            }
        }
    }
}

async fn handle_data_stream(
    state: AppState,
    node_id: NodeId,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> anyhow::Result<()> {
    let header: StreamHeader = read_frame(&mut recv).await?;
    match header {
        StreamHeader::BlobPut { hash, size } => {
            let ack = match vault::put_stream(&state.vault, &hash, size, &mut recv).await {
                Ok(size) => BlobAck {
                    ok: true,
                    size,
                    error: None,
                },
                Err(e) => {
                    tracing::warn!(%node_id, %hash, error = %e, "blob upload rejected");
                    let _ = recv.stop(0u32.into());
                    BlobAck {
                        ok: false,
                        size: 0,
                        error: Some(e.to_string()),
                    }
                }
            };
            write_frame(&mut send, &ack).await?;
            send.finish()?;
            let _ = send.stopped().await;
        }
        StreamHeader::BlobGet { hash } => {
            match vault::open(&state.vault, &hash).await {
                Ok((mut file, size)) => {
                    write_frame(
                        &mut send,
                        &BlobAck {
                            ok: true,
                            size,
                            error: None,
                        },
                    )
                    .await?;
                    tokio::io::copy(&mut file, &mut send).await?;
                }
                Err(e) => {
                    write_frame(
                        &mut send,
                        &BlobAck {
                            ok: false,
                            size: 0,
                            error: Some(e.to_string()),
                        },
                    )
                    .await?;
                }
            }
            send.finish()?;
            let _ = send.stopped().await;
        }
        StreamHeader::Git {
            project_id,
            service,
            advertise_refs,
        } => {
            git_stream::serve(
                &state,
                node_id,
                project_id,
                service,
                advertise_refs,
                send,
                recv,
            )
            .await?;
        }
        other => {
            let _ = send.reset(1u32.into());
            anyhow::bail!("unexpected daemon->hub stream {other:?}");
        }
    }
    Ok(())
}

/// Live daemon connections. Cheap to clone (W3: keep internals behind `Arc`).
/// Holds no `Endpoint` so W2 tests can construct it without networking.
#[derive(Clone)]
pub struct NodeRegistry {
    hub_endpoint_id: Arc<str>,
    /// The Hub endpoint's direct addresses (kept current by `serve`).
    hub_addrs: Arc<std::sync::RwLock<Vec<String>>>,
    nodes: Arc<RwLock<HashMap<NodeId, Arc<NodeConn>>>>,
    next_req: Arc<AtomicU64>,
}

impl NodeRegistry {
    pub fn new(hub_endpoint_id: String) -> Self {
        Self {
            hub_endpoint_id: hub_endpoint_id.into(),
            hub_addrs: Default::default(),
            nodes: Default::default(),
            next_req: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Hub's iroh `EndpointId` as a string (what a node dials).
    pub fn hub_endpoint_id(&self) -> String {
        self.hub_endpoint_id.to_string()
    }

    /// The Hub's direct iroh addresses, for `GET /health`.
    pub fn hub_addrs(&self) -> Vec<String> {
        self.hub_addrs.read().expect("hub_addrs lock").clone()
    }

    /// How each connected node is reached right now.
    pub async fn links(&self) -> Vec<NodeLink> {
        let nodes = self.nodes.read().await;
        let mut out: Vec<NodeLink> = nodes
            .iter()
            .filter_map(|(id, n)| {
                let (path, via, rtt) = selected_path(&n.conn)?;
                Some(NodeLink {
                    node_id: *id,
                    path,
                    via,
                    rtt_ms: u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX),
                })
            })
            .collect();
        out.sort_by_key(|l| l.node_id);
        out
    }

    async fn register(&self, node_id: NodeId, node: Arc<NodeConn>) {
        let old = self.nodes.write().await.insert(node_id, node);
        if let Some(old) = old {
            tracing::info!(%node_id, "replacing previous daemon connection");
            old.fail_pending().await;
            old.conn.close(3u32.into(), b"replaced by newer connection");
        }
    }

    /// Remove `node` if it is still the current connection. Returns whether it was.
    async fn unregister(&self, node_id: NodeId, node: &Arc<NodeConn>) -> bool {
        let mut map = self.nodes.write().await;
        match map.get(&node_id) {
            Some(cur) if Arc::ptr_eq(cur, node) => {
                map.remove(&node_id);
                true
            }
            _ => false,
        }
    }

    async fn get(&self, node_id: NodeId) -> Option<Arc<NodeConn>> {
        self.nodes.read().await.get(&node_id).cloned()
    }

    pub async fn is_online(&self, node_id: NodeId) -> bool {
        self.nodes.read().await.contains_key(&node_id)
    }

    /// Currently connected nodes.
    pub async fn online_nodes(&self) -> Vec<NodeId> {
        self.nodes.read().await.keys().copied().collect()
    }

    /// iroh `EndpointId` of a connected node.
    pub async fn endpoint_id_of(&self, node_id: NodeId) -> Option<String> {
        self.get(node_id).await.map(|n| n.endpoint_id.clone())
    }

    /// Close a node's connection (e.g. node destroyed). `node_disconnected` still fires.
    pub async fn disconnect(&self, node_id: NodeId, reason: &str) {
        if let Some(n) = self.get(node_id).await {
            n.conn.close(4u32.into(), reason.as_bytes());
        }
    }

    /// Send a request on the node's control stream and await its response.
    pub async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        self.request_with_timeout(node_id, req, REQUEST_TIMEOUT)
            .await
    }

    pub async fn request_with_timeout(
        &self,
        node_id: NodeId,
        req: HubRequest,
        timeout: Duration,
    ) -> RpcResult<DaemonResponse> {
        let node = self
            .get(node_id)
            .await
            .ok_or_else(|| offline_err(&format!("node {node_id} is not connected")))?;
        let req_id = self.next_req.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        node.pending.lock().await.insert(req_id, tx);
        if node
            .tx
            .send(HubToDaemon::Request { req_id, body: req })
            .await
            .is_err()
        {
            node.pending.lock().await.remove(&req_id);
            return Err(offline_err("control stream closed"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(offline_err("connection closed")),
            Err(_) => {
                node.pending.lock().await.remove(&req_id);
                Err(RpcError {
                    code: rpc_error_codes::TIMEOUT.into(),
                    message: format!("no response from node {node_id} within {timeout:?}"),
                })
            }
        }
    }

    /// Open a hub->daemon bi-stream and write `header` (PTY / VNC / TCP tunnels).
    pub async fn open_stream(
        &self,
        node_id: NodeId,
        header: StreamHeader,
    ) -> anyhow::Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let node = self
            .get(node_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("node {node_id} is not connected"))?;
        let (mut send, recv) = node.conn.open_bi().await?;
        write_frame(&mut send, &header).await?;
        Ok((send, recv))
    }
}
