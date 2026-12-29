//! Outbound iroh connection to the Hub (ALPN `turnout_protocol::rpc::ALPN`). OWNER: W4.
//! Control stream: `StreamHeader::Control` -> `DaemonToHub::Hello` -> `Welcome`; then
//! dispatch `HubRequest`s to runner/provider, send `DaemonEvent`s, replay outbox; accept
//! hub-opened `Pty`/`Vnc`/`Tcp` streams. Exponential-backoff reconnect.
//!
//! * [`HubLink`]: cheap-to-clone handle used by the rest of the daemon: [`HubLink::emit`]
//!   (events go through the persistent outbox, so they survive disconnects/restarts),
//!   [`HubLink::request`] (`DaemonRequest` -> `HubResponse`, needs a live session),
//!   [`HubLink::open_stream`] (raw iroh bi-streams for Git / BlobPut / BlobGet).
//! * [`run_session`]: transport-agnostic control loop over any `AsyncRead`/`AsyncWrite`
//!   (unit-tested against an in-memory fake Hub).
//! * [`run`]: iroh endpoint + dial + reconnect loop around [`run_session`].

use crate::local_cache::{LocalCache, meta_keys};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, RwLock, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    framing::{read_frame, write_frame},
    ids::BlockId,
    now_ms,
    rpc::{
        ALPN, DaemonEvent, DaemonRequest, DaemonResponse, DaemonToHub, Hello, HubRequest,
        HubResponse, HubToDaemon, ReqId, RpcError, RpcResult, StreamHeader, Welcome,
        rpc_error_codes,
    },
};

/// Wire protocol version sent in `Hello`.
pub const PROTOCOL_VERSION: u32 = 1;
/// Timeout for daemon -> hub requests.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Error returned by the Hub for a `DaemonRequest` (downcast from `anyhow::Error`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("hub rpc error {code}: {message}")]
pub struct HubRpcError {
    pub code: String,
    pub message: String,
}

impl From<RpcError> for HubRpcError {
    fn from(e: RpcError) -> Self {
        Self {
            code: e.code,
            message: e.message,
        }
    }
}

/// `true` if `err` is a Hub `stale_epoch` fencing error.
pub fn is_stale_epoch(err: &anyhow::Error) -> bool {
    err.downcast_ref::<HubRpcError>()
        .is_some_and(|e| e.code == rpc_error_codes::STALE_EPOCH)
}

/// Not connected to the Hub.
#[derive(Debug, Clone, thiserror::Error)]
#[error("hub offline")]
pub struct HubOffline;

pub fn rpc_err(code: &str, e: impl std::fmt::Display) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: format!("{e:#}"),
    }
}

type Pending = Arc<std::sync::Mutex<HashMap<ReqId, oneshot::Sender<RpcResult<HubResponse>>>>>;

#[derive(Clone)]
struct LiveSession {
    tx: mpsc::Sender<DaemonToHub>,
    pending: Pending,
    conn: Option<iroh::endpoint::Connection>,
    welcome: Welcome,
}

struct LinkInner {
    cache: LocalCache,
    masker: crate::mask::Masker,
    session: RwLock<Option<LiveSession>>,
    outbox_wake: Notify,
    next_req: AtomicU64,
    online: watch::Sender<bool>,
}

/// Handle to the (possibly offline) Hub connection.
#[derive(Clone)]
pub struct HubLink {
    inner: Arc<LinkInner>,
}

impl HubLink {
    pub fn new(cache: LocalCache) -> Self {
        Self {
            inner: Arc::new(LinkInner {
                cache,
                masker: Default::default(),
                session: RwLock::new(None),
                outbox_wake: Notify::new(),
                next_req: AtomicU64::new(1),
                online: watch::channel(false).0,
            }),
        }
    }

    pub fn cache(&self) -> &LocalCache {
        &self.inner.cache
    }

    /// Hides credentials in what [`Self::emit`] sends.
    pub fn masker(&self) -> &crate::mask::Masker {
        &self.inner.masker
    }

    pub fn is_online(&self) -> bool {
        *self.inner.online.borrow()
    }

    pub fn watch_online(&self) -> watch::Receiver<bool> {
        self.inner.online.subscribe()
    }

    pub async fn welcome(&self) -> Option<Welcome> {
        self.inner
            .session
            .read()
            .await
            .as_ref()
            .map(|s| s.welcome.clone())
    }

    /// Ship an event to the Hub. Heartbeats and live text are sent only when online; everything else
    /// is persisted in the outbox first (delivered now or replayed after reconnect).
    pub async fn emit(&self, mut ev: DaemonEvent) {
        if !self.inner.masker.mask(&mut ev) {
            return;
        }
        if matches!(
            ev,
            DaemonEvent::Heartbeat { .. }
                | DaemonEvent::Live { .. }
                | DaemonEvent::Sync(_)
                | DaemonEvent::Commands { .. }
                | DaemonEvent::Browser { .. }
                | DaemonEvent::Desktop { .. }
                | DaemonEvent::Ports { .. }
                | DaemonEvent::Models { .. }
                | DaemonEvent::App(_)
                | DaemonEvent::AppOutput { .. }
                | DaemonEvent::AppGone { .. }
        ) {
            if let Some(s) = self.inner.session.read().await.clone() {
                let _ = s.tx.send(DaemonToHub::Notify(ev)).await;
            }
            return;
        }
        match self.inner.cache.outbox_enqueue_event(&ev).await {
            Ok(_) => self.inner.outbox_wake.notify_one(),
            Err(e) => tracing::error!(error = %e, "outbox enqueue failed; event dropped"),
        }
    }

    /// Send a request and await the Hub's answer. Fails fast with [`HubOffline`] when not
    /// connected; Hub-side errors come back as [`HubRpcError`].
    pub async fn request(&self, body: DaemonRequest) -> anyhow::Result<HubResponse> {
        let session = self.inner.session.read().await.clone().ok_or(HubOffline)?;
        let req_id = self.inner.next_req.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        session.pending.lock().unwrap().insert(req_id, tx);
        if session
            .tx
            .send(DaemonToHub::Request { req_id, body })
            .await
            .is_err()
        {
            session.pending.lock().unwrap().remove(&req_id);
            return Err(HubOffline.into());
        }
        let res = tokio::time::timeout(REQUEST_TIMEOUT, rx).await;
        session.pending.lock().unwrap().remove(&req_id);
        match res {
            Err(_) => anyhow::bail!("hub request {req_id} timed out"),
            Ok(Err(_)) => Err(HubOffline.into()),
            Ok(Ok(Ok(resp))) => Ok(resp),
            Ok(Ok(Err(e))) => Err(HubRpcError::from(e).into()),
        }
    }

    /// Open a daemon -> hub bi-stream and write its header frame.
    pub async fn open_stream(
        &self,
        header: &StreamHeader,
    ) -> anyhow::Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let conn = self
            .inner
            .session
            .read()
            .await
            .as_ref()
            .and_then(|s| s.conn.clone())
            .ok_or(HubOffline)?;
        let (mut send, recv) = conn.open_bi().await?;
        write_frame(&mut send, header).await?;
        Ok((send, recv))
    }

    /// Wake the outbox pump (e.g. after enqueueing rows directly in the cache).
    pub fn wake_outbox(&self) {
        self.inner.outbox_wake.notify_one();
    }
}

/// Daemon-side handling of Hub-initiated traffic.
#[async_trait::async_trait]
pub trait HubHandler: Send + Sync + 'static {
    async fn handle_request(&self, req: HubRequest) -> RpcResult<DaemonResponse>;
    /// A Hub-opened bi-stream (`Pty`, `Vnc`, `Tcp`). Header already consumed.
    async fn handle_stream(
        &self,
        header: StreamHeader,
        send: iroh::endpoint::SendStream,
        recv: iroh::endpoint::RecvStream,
    );
    async fn active_blocks(&self) -> Vec<BlockId>;
    /// Called after every successful handshake (offline reconciliation etc.).
    async fn on_connected(&self, _welcome: &Welcome) {}
}

/// Has the Hub read everything this session sent so far? Asked on the same ordered stream, so its
/// answer comes after all of it was read. A request of this session only: one that a new session
/// answered would say nothing about what the old one sent.
fn confirm_read(
    link: &HubLink,
    tx: &mpsc::Sender<DaemonToHub>,
    pending: &Pending,
) -> impl std::future::Future<Output = bool> + Send + 'static {
    let req_id = link.inner.next_req.fetch_add(1, Ordering::Relaxed);
    let (done, rx) = oneshot::channel();
    pending.lock().unwrap().insert(req_id, done);
    let (tx, pending) = (tx.clone(), pending.clone());
    async move {
        // `MissingBlobs` of nothing: the Hub answers it as soon as it has read it.
        let body = DaemonRequest::MissingBlobs { hashes: vec![] };
        let read = tx.send(DaemonToHub::Request { req_id, body }).await.is_ok()
            && matches!(
                tokio::time::timeout(REQUEST_TIMEOUT, rx).await,
                Ok(Ok(Ok(_)))
            );
        pending.lock().unwrap().remove(&req_id);
        read
    }
}

/// How a control session ended.
#[derive(Debug)]
pub enum SessionEnd {
    /// Hub refused us (bad/used join token, ...).
    Rejected(String),
    /// Connection lost after a successful handshake.
    Disconnected {
        welcomed_for: Duration,
        error: Option<String>,
    },
    Shutdown,
}

/// Run one control session over an established control stream. Writes the
/// `StreamHeader::Control` + `Hello`, awaits `Welcome`, then serves until the stream
/// closes or `shutdown` fires.
#[allow(clippy::too_many_arguments)]
pub async fn run_session<R, W>(
    link: &HubLink,
    handler: Arc<dyn HubHandler>,
    hello: Hello,
    mut reader: R,
    mut writer: W,
    conn: Option<iroh::endpoint::Connection>,
    heartbeat: Duration,
    shutdown: CancellationToken,
) -> anyhow::Result<SessionEnd>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    write_frame(&mut writer, &StreamHeader::Control).await?;
    write_frame(&mut writer, &DaemonToHub::Hello(hello)).await?;
    let first: HubToDaemon = tokio::select! {
        _ = shutdown.cancelled() => return Ok(SessionEnd::Shutdown),
        r = tokio::time::timeout(Duration::from_secs(30), read_frame(&mut reader)) => r
            .map_err(|_| anyhow::anyhow!("handshake timed out"))??,
    };
    let welcome = match first {
        HubToDaemon::Welcome(w) => w,
        HubToDaemon::Rejected { reason } => return Ok(SessionEnd::Rejected(reason)),
        other => anyhow::bail!("unexpected first frame from hub: {other:?}"),
    };
    let cache = link.cache().clone();
    cache.set_node_id(welcome.node_id).await?;
    match welcome.parent_node_id {
        Some(p) => {
            cache
                .meta_set(meta_keys::PARENT_NODE_ID, &p.to_string())
                .await?
        }
        None => cache.meta_delete(meta_keys::PARENT_NODE_ID).await?,
    }
    cache.meta_set(meta_keys::JOINED, "1").await?;
    cache
        .meta_set(meta_keys::LAST_CONNECTED_AT, &now_ms().to_string())
        .await?;
    tracing::info!(node_id = %welcome.node_id, hub_version = %welcome.hub_version, "connected to hub");

    let (tx, mut rx) = mpsc::channel::<DaemonToHub>(256);
    let pending: Pending = Default::default();
    let session_cancel = shutdown.child_token();
    *link.inner.session.write().await = Some(LiveSession {
        tx: tx.clone(),
        pending: pending.clone(),
        conn: conn.clone(),
        welcome: welcome.clone(),
    });
    link.inner.online.send_replace(true);
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();

    // Writer: owns the send half.
    {
        let cancel = session_cancel.clone();
        tasks.spawn(async move {
            while let Some(msg) = rx.recv().await {
                if let Err(e) = write_frame(&mut writer, &msg).await {
                    tracing::debug!(error = %e, "control write failed");
                    break;
                }
            }
            cancel.cancel();
        });
    }

    // Outbox pump: replay pending rows, then deliver new ones as they are enqueued.
    {
        let cache = cache.clone();
        let tx = tx.clone();
        let link = link.clone();
        let pending = pending.clone();
        let cancel = session_cancel.clone();
        tasks.spawn(async move {
            let mut last_id = 0i64;
            loop {
                let rows = match cache.outbox_pending(200).await {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(error = %e, "outbox read failed");
                        Vec::new()
                    }
                };
                let rows: Vec<_> = rows.into_iter().filter(|r| r.id > last_id).collect();
                if rows.is_empty() {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = link.inner.outbox_wake.notified() => continue,
                        // Safety net in case a wake-up was lost or acks failed.
                        _ = tokio::time::sleep(Duration::from_secs(30)) => { last_id = 0; continue }
                    }
                }
                let mut sent = Vec::with_capacity(rows.len());
                for row in rows {
                    last_id = row.id;
                    let msg = match row.kind.as_str() {
                        crate::local_cache::OUTBOX_EVENT => match row.event() {
                            Ok(ev) => DaemonToHub::Notify(ev),
                            Err(e) => {
                                tracing::error!(op_id = %row.op_id, error = %e, "undecodable outbox row; dropping");
                                let _ = cache.outbox_mark_acked(row.id).await;
                                continue;
                            }
                        },
                        other => {
                            tracing::error!(kind = other, "unknown outbox kind; dropping");
                            let _ = cache.outbox_mark_acked(row.id).await;
                            continue;
                        }
                    };
                    let _ = cache.outbox_attempt(row.id).await;
                    if tx.send(msg).await.is_err() {
                        return;
                    }
                    sent.push(row.id);
                }
                // Written is not received: what the connection still held when it broke is sent
                // again next time (the Hub drops what it has already).
                let confirm = confirm_read(&link, &tx, &pending);
                let cache = cache.clone();
                tokio::spawn(async move {
                    if confirm.await {
                        for id in sent {
                            if let Err(e) = cache.outbox_mark_acked(id).await {
                                tracing::warn!(error = %e, "outbox ack failed");
                            }
                        }
                    }
                });
            }
        });
    }

    // Heartbeats.
    {
        let tx = tx.clone();
        let handler = handler.clone();
        let cancel = session_cancel.clone();
        tasks.spawn(async move {
            let mut tick = tokio::time::interval(heartbeat);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tick.tick() => {
                        let active_blocks = handler.active_blocks().await;
                        let msg = DaemonToHub::Notify(DaemonEvent::Heartbeat { active_blocks });
                        if tx.send(msg).await.is_err() { break; }
                    }
                }
            }
        });
    }

    // Hub-opened streams.
    if let Some(conn) = conn.clone() {
        let handler = handler.clone();
        let cancel = session_cancel.clone();
        tasks.spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = cancel.cancelled() => break,
                    a = conn.accept_bi() => a,
                };
                let (send, mut recv) = match accepted {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::debug!(error = %e, "accept_bi ended");
                        cancel.cancel();
                        break;
                    }
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    match read_frame::<_, StreamHeader>(&mut recv).await {
                        Ok(h) => handler.handle_stream(h, send, recv).await,
                        Err(e) => tracing::warn!(error = %e, "bad stream header from hub"),
                    }
                });
            }
        });
    }

    {
        let handler = handler.clone();
        let welcome = welcome.clone();
        tasks.spawn(async move { handler.on_connected(&welcome).await });
    }

    // Reader (this task).
    let error = loop {
        let frame = tokio::select! {
            _ = session_cancel.cancelled() => break None,
            f = read_frame::<_, HubToDaemon>(&mut reader) => f,
        };
        match frame {
            Ok(HubToDaemon::Request { req_id, body }) => {
                let handler = handler.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = handler.handle_request(body).await;
                    let _ = tx.send(DaemonToHub::Response { req_id, result }).await;
                });
            }
            Ok(HubToDaemon::Response { req_id, result }) => {
                if let Some(waiter) = pending.lock().unwrap().remove(&req_id) {
                    let _ = waiter.send(result);
                }
            }
            Ok(other) => tracing::warn!(?other, "unexpected control frame"),
            Err(e) => break Some(e.to_string()),
        }
    };

    // Teardown.
    *link.inner.session.write().await = None;
    link.inner.online.send_replace(false);
    session_cancel.cancel();
    drop(tx);
    pending.lock().unwrap().clear(); // waiters see HubOffline
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    if shutdown.is_cancelled() {
        return Ok(SessionEnd::Shutdown);
    }
    Ok(SessionEnd::Disconnected {
        welcomed_for: started.elapsed(),
        error,
    })
}

/// Exponential backoff with jitter: 1s, 2s, 4s ... capped at `max`.
#[derive(Debug, Clone)]
pub struct Backoff {
    attempt: u32,
    max: Duration,
}

impl Backoff {
    pub fn new(max: Duration) -> Self {
        Self { attempt: 0, max }
    }
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
    /// Next delay (without jitter) and advance.
    pub fn next_base(&mut self) -> Duration {
        let d = Duration::from_secs(1u64 << self.attempt.min(16)).min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        d
    }
    /// Next delay with up to +25% jitter.
    pub fn next_delay(&mut self) -> Duration {
        let base = self.next_base();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        base + base.mul_f64(f64::from(nanos % 1000) / 4000.0)
    }
}

/// Parameters for [`run`].
pub struct ClientParams {
    pub cfg: crate::config::DaemonConfig,
    pub secret_key: iroh::SecretKey,
    pub name: String,
    pub capabilities: turnout_protocol::model::NodeCapabilities,
}

/// Dial the Hub forever (until `shutdown`), reconnecting with exponential backoff.
pub async fn run(
    params: ClientParams,
    link: HubLink,
    handler: Arc<dyn HubHandler>,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(params.secret_key.clone())
        .transport_config(crate::link::transport_config())
        .bind()
        .await?;
    tracing::info!(endpoint_id = %endpoint.id(), "daemon iroh endpoint bound");
    let mut backoff = Backoff::new(Duration::from_secs(params.cfg.reconnect_max_secs.max(1)));
    let heartbeat = Duration::from_secs(params.cfg.heartbeat_secs.max(1));

    // Join-token state machine (see module docs of `crate::enroll`):
    // * never joined (no node_id in the cache) or `rejoin` -> send a join token: the configured
    //   `TURNOUT_JOIN_TOKEN` first, else auto-mint one via the Hub HTTP API.
    // * joined -> send only `node_id`; the Hub matches it against our iroh EndpointId.
    let mut rejoin = false;
    let mut configured_token_failed = false;
    let mut warned_no_token = false;

    while !shutdown.is_cancelled() {
        let (hub, hints) = match resolve_hub(&params.cfg).await {
            Ok(Some(h)) => h,
            Ok(None) => {
                tracing::warn!(
                    "no Hub set: run `turnoutd join <hub-url>` (or set TURNOUT_HUB_URL); running offline"
                );
                sleep_or_shutdown(backoff.next_delay(), &shutdown).await;
                continue;
            }
            Err(e) => {
                tracing::warn!(error = %e, "resolving hub endpoint failed");
                sleep_or_shutdown(backoff.next_delay(), &shutdown).await;
                continue;
            }
        };
        let hub_id: iroh::EndpointId = match hub.parse() {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(hub = %hub, error = %e, "invalid hub endpoint id");
                sleep_or_shutdown(backoff.next_delay(), &shutdown).await;
                continue;
            }
        };
        let _ = link
            .cache()
            .meta_set(meta_keys::HUB_ENDPOINT_ID, &hub)
            .await;
        // Direct addresses first (same computer or LAN: no relay, no internet needed); n0's DNS
        // lookup and the relay still run alongside, and iroh moves to the best path it finds.
        let mut hub_addr = iroh::EndpointAddr::new(hub_id);
        for a in hints {
            hub_addr = hub_addr.with_ip_addr(a);
        }

        let mut used_token: Option<TokenSource> = None;
        let attempt = async {
            let conn = tokio::time::timeout(
                Duration::from_secs(30),
                endpoint.connect(hub_addr.clone(), ALPN),
            )
            .await
            .map_err(|_| anyhow::anyhow!("connect timed out"))??;
            let path = crate::link::selected(&conn);
            tracing::info!(?path, "connected to the hub");
            let _paths = crate::link::LogPaths::spawn(&conn);
            let node_id = link.cache().node_id().await?;
            let join_token = if node_id.is_none() || rejoin {
                match pick_join_token(&params, configured_token_failed).await? {
                    Some((tok, src)) => {
                        used_token = Some(src);
                        Some(tok)
                    }
                    None => None,
                }
            } else {
                None
            };
            if join_token.is_none() && node_id.is_none() && !warned_no_token {
                warned_no_token = true;
                tracing::error!(
                    "this node has never joined the hub and has no join token: run \
                     `turnoutd join <hub-url> --join-token <token>` (Nodes -> Add computer, or `turnout \
                     join-token create <name>`), or set TURNOUT_HUB_URL + TURNOUT_API_TOKEN to auto-enroll"
                );
            }
            let (git_name, git_email) =
                if params.cfg.isolation_tier == turnout_protocol::model::IsolationTier::Host {
                    local_git_identity().await
                } else {
                    (None, None)
                };
            let (send, recv) = conn.open_bi().await?;
            let hello = Hello {
                protocol_version: PROTOCOL_VERSION,
                daemon_version: env!("CARGO_PKG_VERSION").into(),
                node_id,
                join_token,
                name: params.name.clone(),
                isolation_tier: params.cfg.isolation_tier,
                capabilities: params.capabilities.clone(),
                git_name,
                git_email,
            };
            let end = run_session(
                &link,
                handler.clone(),
                hello,
                recv,
                send,
                Some(conn.clone()),
                heartbeat,
                shutdown.clone(),
            )
            .await;
            conn.close(0u32.into(), b"bye");
            end
        };
        let end = tokio::select! {
            _ = shutdown.cancelled() => break,
            e = attempt => e,
        };
        match end {
            Ok(SessionEnd::Shutdown) => break,
            Ok(SessionEnd::Rejected(reason)) => {
                match used_token {
                    Some(TokenSource::Configured) => configured_token_failed = true,
                    Some(TokenSource::Minted) => {}
                    // Known node refused (hub DB reset, re-keyed node, ...): re-join next time.
                    None => rejoin = true,
                }
                let can_mint = params.cfg.auto_enroll().is_some();
                let recoverable = match used_token {
                    None => params.cfg.configured_join_token().is_some() || can_mint,
                    Some(TokenSource::Configured) => can_mint,
                    Some(TokenSource::Minted) => false,
                };
                if recoverable {
                    tracing::warn!(%reason, "hub rejected this node; re-joining with a token");
                } else {
                    tracing::error!(%reason, "hub rejected this node");
                    // Rejections are not transient: back off hard.
                    for _ in 0..4 {
                        backoff.next_base();
                    }
                }
            }
            Ok(SessionEnd::Disconnected {
                welcomed_for,
                error,
            }) => {
                rejoin = false;
                tracing::warn!(?error, "hub connection lost");
                if welcomed_for > Duration::from_secs(10) {
                    backoff.reset();
                }
            }
            Err(e) => tracing::warn!(error = %e, hub = %hub_id.fmt_short(), "hub connect failed"),
        }
        sleep_or_shutdown(backoff.next_delay(), &shutdown).await;
    }
    endpoint.close().await;
    Ok(())
}

/// Where the join token sent in `Hello` came from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TokenSource {
    Configured,
    Minted,
}

/// Hub EndpointId and its direct addresses to dial.
///
/// The id: `--hub` / `--hub-endpoint-file`, else `GET {hub_url}/health`. Addresses: the
/// `hub.addrs` next to the endpoint file (a Hub on this computer: loopback), plus the
/// addresses `/health` reports whenever `TURNOUT_HUB_URL` is set (a Hub on the LAN). Without
/// any, iroh finds the Hub through n0's DNS and a relay, which needs the internet.
async fn resolve_hub(
    cfg: &crate::config::DaemonConfig,
) -> anyhow::Result<Option<(String, Vec<std::net::SocketAddr>)>> {
    let mut addrs = Vec::new();
    let mut id = cfg.resolve_hub_endpoint().await?;
    // `hub.addrs` belongs to the endpoint file, not to an id given by hand.
    if id.is_some()
        && cfg
            .hub_endpoint_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && let Some(path) = cfg.hub_addrs_file()
    {
        addrs = crate::enroll::read_addr_hints(&path).await;
    }
    if let Some(url) = cfg
        .hub_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match crate::enroll::discover(url).await {
            Ok(health) => {
                let theirs = health.endpoint_id.as_deref().map(str::trim);
                if id.is_none() {
                    id = theirs.filter(|s| !s.is_empty()).map(str::to_owned);
                }
                // Only addresses of the Hub we are about to dial.
                if theirs.is_some() && theirs == id.as_deref() {
                    for a in crate::enroll::health_addrs(&health) {
                        if !addrs.contains(&a) {
                            addrs.push(a);
                        }
                    }
                }
            }
            // The id is known: dial without the addresses (relay / DNS lookup).
            Err(e) if id.is_some() => {
                tracing::debug!(error = %e, "hub /health unreachable; dialing without addresses")
            }
            Err(e) => return Err(e),
        }
    }
    Ok(id.map(|id| (id, addrs)))
}

/// Join token for this `Hello`: configured one (unless the Hub already refused it), else a
/// freshly minted one when auto-enroll is configured.
async fn pick_join_token(
    params: &ClientParams,
    configured_failed: bool,
) -> anyhow::Result<Option<(String, TokenSource)>> {
    if !configured_failed && let Some(t) = params.cfg.configured_join_token() {
        return Ok(Some((t.to_owned(), TokenSource::Configured)));
    }
    if let Some((url, api_token)) = params.cfg.auto_enroll() {
        let grant = crate::enroll::mint_join_token(url, api_token, &params.name).await?;
        tracing::info!(node_id = %grant.node_id, "auto-enroll: minted a one-time join token");
        return Ok(Some((grant.token, TokenSource::Minted)));
    }
    Ok(None)
}

async fn sleep_or_shutdown(d: Duration, shutdown: &CancellationToken) {
    tokio::select! {
        _ = shutdown.cancelled() => {}
        _ = tokio::time::sleep(d) => {}
    }
}

/// Best-effort read of the host computer's global `git config user.name` and `user.email`.
/// Sent in `Hello` so the Hub can auto-populate the user's sandbox Git identity when unset.
pub(crate) async fn local_git_identity() -> (Option<String>, Option<String>) {
    let read = |key: &'static str| async move {
        let out = tokio::process::Command::new("git")
            .args(["config", "--global", key])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then_some(s)
    };
    tokio::join!(read("user.name"), read("user.email"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::NodeId;
    use turnout_protocol::model::{BlockStatus, IsolationTier, NodeCapabilities};

    struct TestHandler;
    #[async_trait::async_trait]
    impl HubHandler for TestHandler {
        async fn handle_request(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
            match req {
                HubRequest::Snapshot { .. } => Ok(DaemonResponse::Snapshotted { seq: 9 }),
                _ => Err(rpc_err(rpc_error_codes::UNSUPPORTED, "nope")),
            }
        }
        async fn handle_stream(
            &self,
            _h: StreamHeader,
            _s: iroh::endpoint::SendStream,
            _r: iroh::endpoint::RecvStream,
        ) {
        }
        async fn active_blocks(&self) -> Vec<BlockId> {
            Vec::new()
        }
    }

    fn hello() -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: "test".into(),
            node_id: None,
            join_token: Some("tok".into()),
            name: "n".into(),
            isolation_tier: IsolationTier::Host,
            capabilities: NodeCapabilities::default(),
            git_name: None,
            git_email: None,
        }
    }

    #[test]
    fn backoff_grows_and_caps() {
        let mut b = Backoff::new(Duration::from_secs(10));
        let v: Vec<u64> = (0..6).map(|_| b.next_base().as_secs()).collect();
        assert_eq!(v, vec![1, 2, 4, 8, 10, 10]);
        b.reset();
        assert_eq!(b.next_base().as_secs(), 1);
        let d = b.next_delay();
        assert!(d >= Duration::from_secs(2) && d <= Duration::from_millis(2500));
    }

    /// Fake Hub over in-memory pipes: handshake, outbox replay + ack, live emit,
    /// daemon->hub request, hub->daemon request, reconnect replays only unacked rows.
    #[tokio::test]
    async fn handshake_replay_requests() {
        let cache = LocalCache::in_memory().await.unwrap();
        let link = HubLink::new(cache.clone());
        let b = BlockId::new();
        // Queued while offline.
        link.emit(DaemonEvent::BlockStatus {
            block_id: b,
            status: BlockStatus::Running,
            detail: None,
            turn: None,
        })
        .await;
        link.emit(DaemonEvent::Heartbeat {
            active_blocks: vec![],
        })
        .await; // dropped offline
        assert_eq!(cache.outbox_pending_count().await.unwrap(), 1);
        assert!(
            link.request(DaemonRequest::MissingBlobs { hashes: vec![] })
                .await
                .unwrap_err()
                .is::<HubOffline>()
        );

        let (daemon_io, hub_io) = tokio::io::duplex(1 << 16);
        let (d_r, d_w) = tokio::io::split(daemon_io);
        let (mut h_r, mut h_w) = tokio::io::split(hub_io);
        let shutdown = CancellationToken::new();
        let node_id = NodeId::new();

        let session = {
            let link = link.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                run_session(
                    &link,
                    Arc::new(TestHandler),
                    hello(),
                    d_r,
                    d_w,
                    None,
                    Duration::from_secs(3600),
                    shutdown,
                )
                .await
            })
        };

        // Hub side: header + hello.
        assert_eq!(
            read_frame::<_, StreamHeader>(&mut h_r).await.unwrap(),
            StreamHeader::Control
        );
        match read_frame::<_, DaemonToHub>(&mut h_r).await.unwrap() {
            DaemonToHub::Hello(h) => assert_eq!(h.join_token.as_deref(), Some("tok")),
            other => panic!("{other:?}"),
        }
        write_frame(
            &mut h_w,
            &HubToDaemon::Welcome(Welcome {
                node_id,
                parent_node_id: None,
                hub_version: "t".into(),
                forward_targets: Vec::new(),
                sync_mode: Default::default(),
            }),
        )
        .await
        .unwrap();

        // The next frame; heartbeats are skipped, and so are the questions whether the Hub has
        // read the outbox rows so far (`MissingBlobs` of nothing), whose ids go to `asked`.
        async fn next_asked<R: AsyncRead + Unpin>(
            r: &mut R,
            asked: &mut Vec<ReqId>,
        ) -> DaemonToHub {
            loop {
                let f: DaemonToHub = tokio::time::timeout(Duration::from_secs(5), read_frame(r))
                    .await
                    .unwrap()
                    .unwrap();
                match f {
                    DaemonToHub::Notify(DaemonEvent::Heartbeat { .. }) => {}
                    DaemonToHub::Request {
                        req_id,
                        body: DaemonRequest::MissingBlobs { hashes },
                    } if hashes.is_empty() => asked.push(req_id),
                    f => return f,
                }
            }
        }
        let hash = turnout_protocol::cas::BlobHash::from_bytes([7; 32]);
        let mut asked = Vec::new();
        // Outbox replay.
        match next_asked(&mut h_r, &mut asked).await {
            DaemonToHub::Notify(DaemonEvent::BlockStatus { status, .. }) => {
                assert_eq!(status, BlockStatus::Running)
            }
            other => panic!("{other:?}"),
        }
        // Written, but only gone once the Hub says it has read it.
        while asked.is_empty() {
            let f: DaemonToHub = read_frame(&mut h_r).await.unwrap();
            match f {
                DaemonToHub::Notify(DaemonEvent::Heartbeat { .. }) => {}
                DaemonToHub::Request {
                    req_id,
                    body: DaemonRequest::MissingBlobs { hashes },
                } if hashes.is_empty() => asked.push(req_id),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(cache.outbox_pending_count().await.unwrap(), 1);
        write_frame(
            &mut h_w,
            &HubToDaemon::Response {
                req_id: asked.remove(0),
                result: Ok(HubResponse::MissingBlobs(vec![])),
            },
        )
        .await
        .unwrap();
        for _ in 0..100 {
            if cache.outbox_pending_count().await.unwrap() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(cache.outbox_pending_count().await.unwrap(), 0);
        // Live emit goes out too.
        link.emit(DaemonEvent::BlockStatus {
            block_id: b,
            status: BlockStatus::Completed,
            detail: None,
            turn: None,
        })
        .await;
        match next_asked(&mut h_r, &mut asked).await {
            DaemonToHub::Notify(DaemonEvent::BlockStatus { status, .. }) => {
                assert_eq!(status, BlockStatus::Completed)
            }
            other => panic!("{other:?}"),
        }
        assert!(link.is_online());
        assert_eq!(cache.node_id().await.unwrap(), Some(node_id));

        // Daemon -> Hub request.
        let req = {
            let (link, hash) = (link.clone(), hash.clone());
            tokio::spawn(async move {
                link.request(DaemonRequest::MissingBlobs { hashes: vec![hash] })
                    .await
            })
        };
        let req_id = match next_asked(&mut h_r, &mut asked).await {
            DaemonToHub::Request {
                req_id,
                body: DaemonRequest::MissingBlobs { .. },
            } => req_id,
            other => panic!("{other:?}"),
        };
        write_frame(
            &mut h_w,
            &HubToDaemon::Response {
                req_id,
                result: Ok(HubResponse::MissingBlobs(vec![])),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            req.await.unwrap().unwrap(),
            HubResponse::MissingBlobs(vec![])
        );

        // Stale epoch error surfaces as HubRpcError.
        let req = {
            let (link, hash) = (link.clone(), hash.clone());
            tokio::spawn(async move {
                link.request(DaemonRequest::MissingBlobs { hashes: vec![hash] })
                    .await
            })
        };
        let req_id = match next_asked(&mut h_r, &mut asked).await {
            DaemonToHub::Request { req_id, .. } => req_id,
            other => panic!("{other:?}"),
        };
        write_frame(
            &mut h_w,
            &HubToDaemon::Response {
                req_id,
                result: Err(rpc_err(rpc_error_codes::STALE_EPOCH, "old")),
            },
        )
        .await
        .unwrap();
        assert!(is_stale_epoch(&req.await.unwrap().unwrap_err()));

        // Hub -> daemon request.
        write_frame(
            &mut h_w,
            &HubToDaemon::Request {
                req_id: 77,
                body: HubRequest::Snapshot {
                    project_id: Default::default(),
                    branch: "main".into(),
                },
            },
        )
        .await
        .unwrap();
        match next_asked(&mut h_r, &mut asked).await {
            DaemonToHub::Response { req_id: 77, result } => {
                assert_eq!(result, Ok(DaemonResponse::Snapshotted { seq: 9 }))
            }
            other => panic!("{other:?}"),
        }

        // Disconnect before the Hub said it read `Completed`: it is sent again. Drop *both* split
        // halves: the duplex only closes (EOF on the daemon side) once the whole hub-side stream
        // is gone.
        drop(h_w);
        drop(h_r);
        let end = session.await.unwrap().unwrap();
        assert!(matches!(end, SessionEnd::Disconnected { .. }), "{end:?}");
        assert!(!link.is_online());
        assert_eq!(cache.outbox_pending_count().await.unwrap(), 1);

        // Event while offline is replayed on the next session (with known node id).
        link.emit(DaemonEvent::BlockStatus {
            block_id: b,
            status: BlockStatus::Failed,
            detail: None,
            turn: None,
        })
        .await;
        let (daemon_io, hub_io) = tokio::io::duplex(1 << 16);
        let (d_r, d_w) = tokio::io::split(daemon_io);
        let (mut h_r, mut h_w) = tokio::io::split(hub_io);
        let mut hello2 = hello();
        hello2.node_id = cache.node_id().await.unwrap();
        let session = {
            let link = link.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                run_session(
                    &link,
                    Arc::new(TestHandler),
                    hello2,
                    d_r,
                    d_w,
                    None,
                    Duration::from_secs(3600),
                    shutdown,
                )
                .await
            })
        };
        let _: StreamHeader = read_frame(&mut h_r).await.unwrap();
        match read_frame::<_, DaemonToHub>(&mut h_r).await.unwrap() {
            DaemonToHub::Hello(h) => assert_eq!(h.node_id, Some(node_id)),
            other => panic!("{other:?}"),
        }
        write_frame(
            &mut h_w,
            &HubToDaemon::Welcome(Welcome {
                node_id,
                parent_node_id: None,
                hub_version: "t".into(),
                forward_targets: Vec::new(),
                sync_mode: Default::default(),
            }),
        )
        .await
        .unwrap();
        let mut asked = Vec::new();
        for want in [BlockStatus::Completed, BlockStatus::Failed] {
            match next_asked(&mut h_r, &mut asked).await {
                DaemonToHub::Notify(DaemonEvent::BlockStatus { status, .. }) => {
                    assert_eq!(status, want)
                }
                other => panic!("{other:?}"),
            }
        }
        shutdown.cancel();
        assert!(matches!(
            session.await.unwrap().unwrap(),
            SessionEnd::Shutdown
        ));
    }

    #[tokio::test]
    async fn rejected_handshake() {
        let link = HubLink::new(LocalCache::in_memory().await.unwrap());
        let (daemon_io, hub_io) = tokio::io::duplex(1 << 16);
        let (d_r, d_w) = tokio::io::split(daemon_io);
        let (mut h_r, mut h_w) = tokio::io::split(hub_io);
        let t = tokio::spawn({
            let link = link.clone();
            async move {
                run_session(
                    &link,
                    Arc::new(TestHandler),
                    hello(),
                    d_r,
                    d_w,
                    None,
                    Duration::from_secs(60),
                    CancellationToken::new(),
                )
                .await
            }
        });
        let _: StreamHeader = read_frame(&mut h_r).await.unwrap();
        let _: DaemonToHub = read_frame(&mut h_r).await.unwrap();
        write_frame(
            &mut h_w,
            &HubToDaemon::Rejected {
                reason: "bad token".into(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(t.await.unwrap().unwrap(), SessionEnd::Rejected(r) if r == "bad token"));
    }
}
