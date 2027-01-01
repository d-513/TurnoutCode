//! Tunnels exposed over HTTP (blueprint §8). OWNER: W3.
//! * `api_routes()` (nested under `/api/v1`, **must sit behind W2's auth layer**, which
//!   has to accept `?token=` because browsers can't set WS headers):
//!   - `GET /terminals/{terminal_id}/pty?cols=80&rows=24` — xterm WebSocket bridged to
//!     `StreamHeader::Pty` on the node that has the terminal and its branch
//!     (`terminals::node_for`). Binary frames = raw bytes both ways. Text frames are raw input,
//!     except JSON `{"type":"resize","cols":N,"rows":M}` -> `HubRequest::PtyResize`.
//!   - `GET /blocks/{block_id}/vnc` — noVNC WebSocket (subprotocol `binary`) bridged to
//!     `StreamHeader::Vnc` on the node that reports the chat's screen (`desktop.rs`).
//!   - `GET /blocks/{block_id}/tcp/{port}` — raw TCP forward (`turnout forward`); only ports the
//!     chat reports open or that lie in its block.
//! * `preview_routes()`: installs the **root fallback**: requests whose `Host` is
//!   `[<port>-]<branch-slug>.<project-slug|project-id>.<preview_domain>` are reverse-proxied as
//!   HTTP/1.1 over a `StreamHeader::Tcp` stream to that port on the node of a chat on the
//!   branch that reports it (`ports::Ports`); without a port, the lowest open web port of the
//!   branch's chats, else the start of a chat's block; every other request is served from
//!   `config.web_dist` (SPA, `index.html` fallback). W2: don't add another fallback.
//!   WebSocket upgrades (live reload) are spliced through. `*.localhost` always works as a
//!   preview domain: browsers resolve it to this computer, so local use needs no DNS.
//!
//! A block is routed to its branch lease holder, else its `target_node_id`, else any node
//! with a workspace for its `(project, branch)` — whichever is online first.

use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    git::slugify,
    state::AppState,
};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{
        Path, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures::{FutureExt, SinkExt, StreamExt};
use serde::Deserialize;
use sqlx::Row;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use turnout_protocol::{
    api::routes,
    browser::{BrowserIn, BrowserOut, BrowserState, BrowserViewMsg},
    framing,
    ids::{BlockId, NodeId, ProjectId, RunId, TerminalId, UserId},
    lsp::{self, LspServer},
    rpc::{HubRequest, Json, StreamHeader},
};

/// Max proxied request body (previews are dev servers; uploads beyond this are refused).
pub const MAX_PREVIEW_BODY: usize = 64 * 1024 * 1024;
const MAX_RESPONSE_HEAD: usize = 64 * 1024;

pub fn api_routes() -> Router<AppState> {
    Router::new()
        .route(routes::TERMINAL_PTY, get(pty_ws))
        .route(routes::BLOCK_VNC, get(vnc_ws))
        .route(routes::APP_RUN_SCREEN, get(app_screen_ws))
        .route(routes::BLOCK_TCP, get(tcp_ws))
        .route(routes::BLOCK_BROWSER, get(browser_ws))
        .route(routes::PROJECT_LSP, get(lsp_ws))
}

pub fn preview_routes() -> Router<AppState> {
    Router::new().fallback(preview_or_static)
}

// ---------------------------------------------------------------------------------------
// Block -> node routing
// ---------------------------------------------------------------------------------------

struct BlockRoute {
    project_id: ProjectId,
    branch: String,
    node_id: NodeId,
}

async fn resolve_block(
    state: &AppState,
    owner: UserId,
    block_id: BlockId,
) -> ApiResult<BlockRoute> {
    let row = sqlx::query(
        "SELECT b.project_id, b.branch, b.target_node_id, l.holder_node_id
         FROM blocks b
         JOIN projects p ON p.id = b.project_id
         LEFT JOIN branch_leases l
           ON l.project_id = b.project_id AND l.branch = b.branch
         WHERE b.id = ? AND p.owner_user_id = ?",
    )
    .bind(block_id.to_string())
    .bind(owner.to_string())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::NotFound(format!("block {block_id}")))?;
    let project_id: String = row.try_get("project_id").map_err(anyhow::Error::from)?;
    let branch: String = row.try_get("branch").map_err(anyhow::Error::from)?;
    let first: Vec<String> = [
        row.try_get::<Option<String>, _>("holder_node_id")
            .ok()
            .flatten(),
        row.try_get::<Option<String>, _>("target_node_id")
            .ok()
            .flatten(),
    ]
    .into_iter()
    .flatten()
    .collect();
    route_branch(state, owner, &project_id, branch, first)
        .await
        .map_err(|e| match e {
            ApiErr::NodeOffline(_) => {
                ApiErr::NodeOffline(format!("no online node for block {block_id}"))
            }
            e => e,
        })
}

/// The online node owned by `owner` for a branch: the nodes in `first`, then the lease holder,
/// then any with a workspace for it.
async fn route_branch(
    state: &AppState,
    owner: UserId,
    project_id: &str,
    branch: String,
    mut candidates: Vec<String>,
) -> ApiResult<BlockRoute> {
    let holder: Option<(String,)> = sqlx::query_as(
        "SELECT holder_node_id FROM branch_leases WHERE project_id = ? AND branch = ?",
    )
    .bind(project_id)
    .bind(&branch)
    .fetch_optional(&state.db)
    .await?;
    candidates.extend(holder.map(|h| h.0));
    let ws_nodes =
        sqlx::query("SELECT node_id FROM workspaces WHERE project_id = ? AND branch = ?")
            .bind(project_id)
            .bind(&branch)
            .fetch_all(&state.db)
            .await?;
    candidates.extend(ws_nodes.iter().filter_map(|r| r.try_get("node_id").ok()));
    for c in candidates {
        let Ok(node_id) = c.parse::<NodeId>() else {
            continue;
        };
        if db::nodes::owner_of(&state.db, node_id).await? != Some(owner) {
            continue;
        }
        if state.nodes.is_online(node_id).await {
            return Ok(BlockRoute {
                project_id: project_id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                branch,
                node_id,
            });
        }
    }
    Err(ApiErr::NodeOffline(format!(
        "no online node holds {branch}"
    )))
}

// ---------------------------------------------------------------------------------------
// WebSocket bridges
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PtyQuery {
    cols: Option<u16>,
    rows: Option<u16>,
}

async fn pty_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(terminal_id): Path<TerminalId>,
    Query(q): Query<PtyQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    let term = state
        .terminals
        .get(terminal_id)
        .ok_or_else(|| ApiErr::NotFound(format!("terminal {terminal_id}")))?;
    if !db::projects::is_owned(&state.db, term.project_id, auth.user_id).await? {
        return Err(ApiErr::NotFound(format!("terminal {terminal_id}")));
    }
    let node_id = crate::terminals::node_for(&state, terminal_id).await?;
    let header = StreamHeader::Pty {
        terminal_id,
        cols: q.cols.unwrap_or(80),
        rows: q.rows.unwrap_or(24),
    };
    let (send, recv) = open(&state, node_id, header).await?;
    let resize = ResizeCtx {
        state,
        node_id,
        terminal_id,
    };
    Ok(ws.on_upgrade(move |socket| bridge(socket, send, recv, Some(resize))))
}

async fn vnc_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(block_id): Path<BlockId>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    if db::blocks::get_owned(&state.db, block_id, auth.user_id)
        .await?
        .is_none()
    {
        return Err(ApiErr::NotFound(format!("block {block_id}")));
    }
    // Only the node that reports the chat's screen (`docs/Computer_Use.md`).
    let node_id = state
        .desktops
        .node_of(block_id)
        .ok_or_else(|| ApiErr::NotFound("the chat has no screen".into()))?;
    let (send, recv) = open(&state, node_id, StreamHeader::Vnc { block_id }).await?;
    Ok(ws
        .protocols(["binary"])
        .write_buffer_size(256 * 1024)
        .max_write_buffer_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| vnc_bridge(socket, send, recv)))
}

/// Target coalescing chunk size for RFB framebuffer bursts from the node to noVNC.
const VNC_CHUNK_CAP: usize = 128 * 1024;

/// High-throughput, low-latency binary WebSocket <-> iroh bridge tuned for RFB/VNC streams:
/// uses a 128 KiB reusable `BytesMut` with zero-copy `freeze()` and coalesces back-to-back
/// ready QUIC packets into one WebSocket binary frame before flushing.
async fn vnc_bridge(
    socket: WebSocket,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            let bytes: Bytes = match msg {
                Message::Binary(b) => b,
                Message::Text(t) => Bytes::copy_from_slice(t.as_str().as_bytes()),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if AsyncWriteExt::write_all(&mut send, &bytes).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    };
    let down = async {
        let mut buf = bytes::BytesMut::with_capacity(VNC_CHUNK_CAP);
        loop {
            if buf.capacity() < VNC_CHUNK_CAP {
                buf.reserve(VNC_CHUNK_CAP - buf.len());
            }
            match AsyncReadExt::read_buf(&mut recv, &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            // Coalesce immediately available QUIC chunks of the same RFB framebuffer update into
            // a single WebSocket binary frame, avoiding per-packet TCP flush overhead.
            let mut eof = false;
            for _ in 0..16 {
                if buf.len() >= VNC_CHUNK_CAP {
                    break;
                }
                match AsyncReadExt::read_buf(&mut recv, &mut buf).now_or_never() {
                    Some(Ok(0)) | Some(Err(_)) => {
                        eof = true;
                        break;
                    }
                    Some(Ok(_)) => continue,
                    None => break,
                }
            }
            if ws_tx
                .send(Message::Binary(buf.split().freeze()))
                .await
                .is_err()
            {
                break;
            }
            if eof {
                break;
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

async fn app_screen_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    let run = state
        .apps
        .get(run_id)
        .ok_or_else(|| ApiErr::NotFound(format!("run {run_id}")))?;
    if !db::projects::is_owned(&state.db, run.project_id, auth.user_id).await? {
        return Err(ApiErr::NotFound(format!("run {run_id}")));
    }
    if run.desktop.is_none() {
        return Err(ApiErr::NotFound("this run has no screen".into()));
    }
    let (send, recv) = open(
        &state,
        run.node_id,
        StreamHeader::Vnc {
            block_id: run_id.owner(),
        },
    )
    .await?;
    Ok(ws
        .protocols(["binary"])
        .write_buffer_size(256 * 1024)
        .max_write_buffer_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| vnc_bridge(socket, send, recv)))
}

/// The user watches a chat's browser: JPEG frames down as binary messages, `BrowserViewMsg` as
/// text; `BrowserIn` text up. Only the node that holds the chat is dialed.
async fn browser_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(block_id): Path<BlockId>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    let route = resolve_block(&state, auth.user_id, block_id).await?;
    let (send, recv) = open(&state, route.node_id, StreamHeader::Browser { block_id }).await?;
    let first = state.browsers.of(block_id);
    Ok(ws.on_upgrade(move |socket| browser_bridge(socket, send, recv, first)))
}

async fn browser_bridge(
    socket: WebSocket,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    first: Option<BrowserState>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(t) => {
                    let Ok(input) = serde_json::from_str::<BrowserIn>(t.as_str()) else {
                        continue;
                    };
                    if framing::write_frame(&mut send, &Json(input)).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = send.finish();
    };
    let down = async {
        let text =
            |m: BrowserViewMsg| Message::Text(serde_json::to_string(&m).unwrap_or_default().into());
        if let Some(state) = first
            && ws_tx
                .send(text(BrowserViewMsg::State { state }))
                .await
                .is_err()
        {
            return;
        }
        let mut size = (0, 0);
        loop {
            let out: BrowserOut = match framing::read_frame(&mut recv).await {
                Ok(o) => o,
                Err(_) => break,
            };
            let sent = match out {
                BrowserOut::Frame {
                    jpeg,
                    width,
                    height,
                } => {
                    if (width, height) != size {
                        size = (width, height);
                        if ws_tx
                            .send(text(BrowserViewMsg::Size { width, height }))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    ws_tx.send(Message::Binary(jpeg.into())).await
                }
                BrowserOut::State(state) => ws_tx.send(text(BrowserViewMsg::State { state })).await,
                BrowserOut::Closed => {
                    let _ = ws_tx.send(text(BrowserViewMsg::Closed)).await;
                    break;
                }
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

async fn tcp_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path((block_id, port)): Path<(BlockId, u16)>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    let route = resolve_block(&state, auth.user_id, block_id).await?;
    // Only what the chat reports open or what lies in its block: not any port of the node.
    let node_id = state
        .ports
        .node_for(block_id, port)
        .filter(|n| *n == route.node_id)
        .ok_or_else(|| {
            ApiErr::BadRequest(format!(
                "port {port} is neither open in this chat nor in its block"
            ))
        })?;
    let header = StreamHeader::Tcp {
        project_id: route.project_id,
        branch: route.branch,
        port,
    };
    let (send, recv) = open(&state, node_id, header).await?;
    Ok(ws.on_upgrade(move |socket| bridge(socket, send, recv, None)))
}

#[derive(Deserialize)]
pub struct LspQuery {
    branch: String,
    server: String,
}

async fn lsp_ws(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(q): Query<LspQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    crate::auth::check_ws_origin(&headers, &state)?;
    let server: LspServer = q.server.parse().map_err(ApiErr::BadRequest)?;
    if !db::projects::is_owned(&state.db, project_id, auth.user_id).await? {
        return Err(ApiErr::NotFound(format!("project {project_id}")));
    }
    let route = route_branch(
        &state,
        auth.user_id,
        &project_id.to_string(),
        q.branch,
        Vec::new(),
    )
    .await?;
    let header = StreamHeader::Lsp {
        project_id,
        branch: route.branch,
        server,
    };
    let (send, recv) = open(&state, route.node_id, header).await?;
    Ok(ws
        .max_message_size(lsp::MAX_MESSAGE)
        .on_upgrade(move |socket| lsp_bridge(socket, send, recv)))
}

/// One WebSocket text message is one length-prefixed JSON message on the stream, both ways.
async fn lsp_bridge(
    socket: WebSocket,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            let bytes: Bytes = match msg {
                Message::Text(t) => Bytes::copy_from_slice(t.as_str().as_bytes()),
                Message::Binary(b) => b,
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if lsp::write_message(&mut send, &bytes).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    };
    let down = async {
        while let Ok(Some(bytes)) = lsp::read_message(&mut recv).await {
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            if ws_tx.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

async fn open(
    state: &AppState,
    node_id: NodeId,
    header: StreamHeader,
) -> ApiResult<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
    state
        .nodes
        .open_stream(node_id, header)
        .await
        .map_err(|e| ApiErr::NodeOffline(e.to_string()))
}

struct ResizeCtx {
    state: AppState,
    node_id: NodeId,
    terminal_id: TerminalId,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ControlMsg {
    Resize { cols: u16, rows: u16 },
}

/// Pump bytes between a WebSocket and an iroh bi-stream until either side closes.
async fn bridge(
    socket: WebSocket,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    resize: Option<ResizeCtx>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            let bytes: Bytes = match msg {
                Message::Binary(b) => b,
                Message::Text(t) => {
                    if let (Some(ctx), Ok(ControlMsg::Resize { cols, rows })) = (
                        resize.as_ref(),
                        serde_json::from_str::<ControlMsg>(t.as_str()),
                    ) {
                        let req = HubRequest::PtyResize {
                            terminal_id: ctx.terminal_id,
                            cols,
                            rows,
                        };
                        let (nodes, node_id) = (ctx.state.nodes.clone(), ctx.node_id);
                        tokio::spawn(async move {
                            if let Err(e) = nodes.request(node_id, req).await {
                                tracing::debug!(?e, "pty resize failed");
                            }
                        });
                        continue;
                    }
                    Bytes::copy_from_slice(t.as_str().as_bytes())
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if AsyncWriteExt::write_all(&mut send, &bytes).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    };
    let down = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match AsyncReadExt::read(&mut recv, &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_tx
                        .send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    // Either direction ending tears down the bridge.
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

// ---------------------------------------------------------------------------------------
// Web preview reverse proxy + static PWA
// ---------------------------------------------------------------------------------------

/// `<branch>.<project>.<domain>[:port]` -> `(branch_label, project_label)`.
pub fn parse_preview_host(host: &str, domain: &str) -> Option<(String, String)> {
    let host = host.trim().to_ascii_lowercase();
    let host = host.rsplit_once(':').map_or(host.as_str(), |(h, p)| {
        if p.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            host.as_str()
        }
    });
    let prefix = host.strip_suffix(&format!(".{}", domain.to_ascii_lowercase()))?;
    let (branch, project) = prefix.split_once('.')?;
    (!branch.is_empty() && !project.is_empty() && !project.contains('.'))
        .then(|| (branch.to_owned(), project.to_owned()))
}

/// `3000-feat-x` -> `(Some(3000), "feat-x")`; no port prefix -> `(None, label)`.
pub fn split_port(label: &str) -> (Option<u16>, &str) {
    if let Some((p, rest)) = label.split_once('-')
        && !rest.is_empty()
        && p.len() <= 5
        && p.bytes().all(|c| c.is_ascii_digit())
        && let Ok(port) = p.parse::<u16>()
        && port > 0
    {
        return (Some(port), rest);
    }
    (None, label)
}

async fn preview_or_static(State(state): State<AppState>, req: Request) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
        .or_else(|| req.uri().host().map(str::to_owned));
    let preview_domain = crate::settings::preview_domain(&state).await;
    if let Some((branch, project)) = host.as_deref().and_then(|h| {
        parse_preview_host(h, &preview_domain).or_else(|| parse_preview_host(h, "localhost"))
    }) {
        let page = req
            .headers()
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/html"));
        // Previews require a valid Hub session (cookie, Bearer, or ?token=).
        let used_bearer = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                let v = v.trim();
                v.starts_with("Bearer ") || v.starts_with("bearer ")
            });
        let tok = crate::auth::extract_token(req.headers(), req.uri().query());
        let authed = match tok.as_deref() {
            Some(t) => crate::auth::verify_token(&state, t).await.ok().flatten(),
            None => None,
        };
        let Some(auth_user) = authed else {
            return if page {
                preview_signin_page()
            } else {
                ApiErr::Unauthorized.into_response()
            };
        };
        // If authenticated via ?token= on a browser GET without a cookie yet, exchange it for
        // an HttpOnly cookie on this preview host and strip the token from the URL bar.
        if req.method() == Method::GET
            && crate::auth::cookie_token(req.headers()).is_none()
            && let Some(qtok) = crate::auth::query_token(req.uri().query())
            && matches!(crate::auth::verify_token(&state, &qtok).await, Ok(Some(_)))
        {
            let loc = safe_preview_redirect(req.uri());
            let cookie = crate::auth::session_cookie_header(&qtok, req.headers(), None);
            let mut resp = StatusCode::FOUND.into_response();
            if let Ok(v) = HeaderValue::from_str(&loc) {
                resp.headers_mut().insert(header::LOCATION, v);
            }
            if let Ok(v) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, v);
            }
            return resp;
        }
        return match proxy_preview(
            &state,
            auth_user.user_id,
            &branch,
            &project,
            host.as_deref().unwrap_or_default(),
            used_bearer,
            req,
        )
        .await
        {
            Ok(r) => r,
            Err(e) if page => no_preview_page(&e),
            Err(e) => e.into_response(),
        };
    }
    serve_static(&state, req.uri().path()).await
}

fn strip_query_token(uri: &axum::http::Uri) -> String {
    let path = uri.path();
    let Some(q) = uri.query() else {
        return path.to_owned();
    };
    let rest: Vec<&str> = q
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("token="))
        .collect();
    if rest.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", rest.join("&"))
    }
}

/// Safe relative redirect path for `?token=` cookie exchange (prevents `//evil.com` open redirect).
fn safe_preview_redirect(uri: &axum::http::Uri) -> String {
    let raw = strip_query_token(uri);
    if !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.starts_with("/\\")
        || raw.contains('\\')
        || raw.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        "/".to_owned()
    } else {
        raw
    }
}

fn preview_signin_page() -> Response {
    let html = "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <title>Sign in required</title>\
         <style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#fafbfa;\
         color:#444946;font:14px/22px system-ui,sans-serif}\
         main{max-width:360px;padding:24px}h1{margin:0 0 6px;color:#151816;font-size:16px;\
         font-weight:600}p{margin:0;text-wrap:pretty}@media(prefers-color-scheme:dark){\
         body{background:#121513;color:#b4b9b5}h1{color:#edf0ed}}</style>\
         <main><h1>Sign in required</h1><p>Sign in to your Turnout Hub to view this preview.</p></main>";
    (
        StatusCode::UNAUTHORIZED,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        html,
    )
        .into_response()
}

/// What a person sees in the preview while nothing is being served. Keeps looking.
fn no_preview_page(e: &ApiErr) -> Response {
    let (status, title, detail) = match e {
        ApiErr::PortClosed { branch, port } => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Nothing is running yet".to_owned(),
            format!(
                "This page shows whatever listens on port {port} in {branch}. Ask the agent to \
                 start the dev server in $TURNOUT_PORT_RANGE_START-$TURNOUT_PORT_RANGE_END, or do it in the terminal."
            ),
        ),
        ApiErr::NodeOffline(m) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The node is offline".to_owned(),
            m.clone(),
        ),
        ApiErr::NotFound(m) => (
            StatusCode::NOT_FOUND,
            "No preview here".to_owned(),
            format!("Found {m}."),
        ),
        e => (
            StatusCode::BAD_GATEWAY,
            "The preview failed".to_owned(),
            e.to_string(),
        ),
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <meta http-equiv=refresh content=3><title>{title}</title>\
         <style>body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#fafbfa;\
         color:#444946;font:14px/22px system-ui,sans-serif}}\
         main{{max-width:340px;padding:24px}}h1{{margin:0 0 4px;color:#151816;font-size:16px;\
         font-weight:600}}p{{margin:0;text-wrap:pretty}}@media(prefers-color-scheme:dark){{\
         body{{background:#121513;color:#b4b9b5}}h1{{color:#edf0ed}}}}</style>\
         <main><h1>{title}</h1><p>{}</p></main>",
        esc(&detail)
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        html,
    )
        .into_response()
}

struct PreviewTarget {
    node_id: NodeId,
    project_id: ProjectId,
    branch: String,
    port: u16,
}

async fn resolve_preview(
    state: &AppState,
    owner: UserId,
    branch_label: &str,
    project_label: &str,
) -> ApiResult<PreviewTarget> {
    let projects = sqlx::query("SELECT id, name FROM projects WHERE owner_user_id = ?")
        .bind(owner.to_string())
        .fetch_all(&state.db)
        .await?;
    let project_id = projects
        .iter()
        .find_map(|r| {
            let id: String = r.try_get("id").ok()?;
            let name: String = r.try_get("name").ok()?;
            (id.eq_ignore_ascii_case(project_label) || slugify(&name) == project_label)
                .then_some(id)
        })
        .ok_or_else(|| ApiErr::NotFound(format!("preview project {project_label}")))?;
    let rows = sqlx::query("SELECT id, branch FROM blocks WHERE project_id = ?")
        .bind(&project_id)
        .fetch_all(&state.db)
        .await?;
    let blocks: Vec<(BlockId, String)> = rows
        .iter()
        .filter_map(|r| {
            let id: String = r.try_get("id").ok()?;
            Some((id.parse().ok()?, r.try_get("branch").ok()?))
        })
        .collect();
    // `3000-feat-x` is port 3000 on feat-x, unless a branch really is called `3000-feat-x`.
    let (port, label) = split_port(branch_label);
    let mut tries = vec![(port, label)];
    if port.is_some() {
        tries.push((None, branch_label));
    }
    let mut found = false;
    for (port, label) in tries {
        let on: Vec<&(BlockId, String)> =
            blocks.iter().filter(|(_, b)| slugify(b) == label).collect();
        let pid: ProjectId = project_id.parse().map_err(|e| anyhow::anyhow!("{e}"))?;
        let runs = state.apps.of_project(pid);
        let runs: Vec<_> = runs
            .iter()
            .filter(|r| slugify(&r.branch) == label)
            .collect();
        let terms = state.terminals.of_project(pid);
        let term_branches: Vec<String> = {
            let mut v: Vec<String> = terms
                .iter()
                .filter(|t| slugify(&t.branch) == label)
                .map(|t| t.branch.clone())
                .collect();
            v.sort();
            v.dedup();
            v
        };
        if on.is_empty() && runs.is_empty() && term_branches.is_empty() {
            continue;
        }
        found = true;
        let ids: Vec<BlockId> = on.iter().map(|(id, _)| *id).collect();
        let hit = match port {
            Some(p) => state.ports.among(&ids, p).map(|(b, n)| (b, n, p)),
            None => state.ports.default_port(&ids),
        };
        // What a command of the branch runs (Applications) is as good as a chat's port.
        if hit.is_none()
            && let Some((branch, node_id, port)) =
                state.apps.preview(pid, &label_branches(&runs), port)
        {
            return Ok(PreviewTarget {
                node_id,
                project_id: pid,
                branch,
                port,
            });
        }
        // And what listens in a terminal of the branch.
        if hit.is_none()
            && let Some((branch, node_id, port)) =
                state.terminals.preview(pid, &term_branches, port)
        {
            return Ok(PreviewTarget {
                node_id,
                project_id: pid,
                branch,
                port,
            });
        }
        if let Some((block, node_id, port)) = hit {
            let branch = on
                .iter()
                .find(|(id, _)| *id == block)
                .map(|(_, b)| b.clone())
                .unwrap_or_default();
            return Ok(PreviewTarget {
                node_id,
                project_id: project_id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                branch,
                port,
            });
        }
    }
    Err(if found {
        ApiErr::NodeOffline(format!(
            "nothing on {branch_label} reports that port, or its node is offline"
        ))
    } else {
        ApiErr::NotFound(format!(
            "no chat, command or terminal on branch {branch_label}"
        ))
    })
}

fn label_branches(runs: &[&turnout_protocol::apps::AppRun]) -> Vec<String> {
    let mut v: Vec<String> = runs.iter().map(|r| r.branch.clone()).collect();
    v.sort();
    v.dedup();
    v
}

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

async fn proxy_preview(
    state: &AppState,
    owner: UserId,
    branch_label: &str,
    project_label: &str,
    orig_host: &str,
    strip_authorization: bool,
    req: Request,
) -> ApiResult<Response> {
    let target = resolve_preview(state, owner, branch_label, project_label).await?;
    let (mut parts, body) = req.into_parts();
    let websocket = parts
        .headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let on_upgrade = parts
        .extensions
        .remove::<hyper::upgrade::OnUpgrade>()
        .filter(|_| websocket);
    let closed = ApiErr::PortClosed {
        branch: target.branch.clone(),
        port: target.port,
    };
    let body = axum::body::to_bytes(body, MAX_PREVIEW_BODY)
        .await
        .map_err(|e| ApiErr::BadRequest(format!("request body: {e}")))?;
    let (mut send, recv) = open(
        state,
        target.node_id,
        StreamHeader::Tcp {
            project_id: target.project_id,
            branch: target.branch,
            port: target.port,
        },
    )
    .await?;

    let head = build_request_head(
        &parts.method,
        &parts.uri,
        &parts.headers,
        target.port,
        orig_host,
        body.len(),
        on_upgrade.is_some(),
        strip_authorization,
    );
    let io = async {
        AsyncWriteExt::write_all(&mut send, head.as_bytes()).await?;
        AsyncWriteExt::write_all(&mut send, &body).await?;
        AsyncWriteExt::flush(&mut send).await
    };
    io.await
        .map_err(|e| ApiErr::NodeOffline(format!("preview tunnel: {e}")))?;

    let mut reader: Box<dyn AsyncBufRead + Send + Unpin> = Box::new(BufReader::new(recv));
    let (status, headers) = loop {
        let (status, headers) = match read_response_head(&mut reader).await {
            Ok(head) => head,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                return Err(ApiErr::Internal(anyhow::anyhow!(
                    "bad upstream response: {e}"
                )));
            }
            // The node couldn't connect (or the server died): the tunnel just ends.
            Err(_) => return Err(closed),
        };
        if let (StatusCode::SWITCHING_PROTOCOLS, Some(on_upgrade)) = (status, on_upgrade.clone()) {
            return Ok(switch_protocols(headers, on_upgrade, reader, send));
        }
        // Skip interim 1xx (100 Continue etc.).
        if !(100..200).contains(&status.as_u16()) {
            break (status, headers);
        }
    };

    let no_body = parts.method == Method::HEAD
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED;
    let chunked = headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let mode = if no_body {
        BodyMode::Done
    } else if chunked {
        BodyMode::Chunked { remaining: 0 }
    } else if let Some(n) = length {
        BodyMode::Length(n)
    } else {
        BodyMode::Eof
    };

    let mut builder = Response::builder().status(status);
    for (k, v) in headers.iter() {
        if HOP_BY_HOP.contains(&k.as_str()) || (chunked && k == header::CONTENT_LENGTH) {
            continue;
        }
        if k == header::SET_COOKIE {
            if let Ok(raw) = v.to_str()
                && let Some(clean) = sanitize_preview_set_cookie(raw)
                && let Ok(hv) = HeaderValue::from_str(&clean)
            {
                builder = builder.header(k, hv);
            }
            continue;
        }
        builder = builder.header(k, v);
    }
    // Keep `send` alive until the response is fully read (the node may treat a half-close
    // as an aborted request).
    let stream = futures::stream::unfold(
        (reader, mode, Some(send)),
        |(mut reader, mut mode, send)| async move {
            match next_body_chunk(&mut reader, &mut mode).await {
                Ok(Some(b)) => Some((Ok::<_, std::io::Error>(b), (reader, mode, send))),
                Ok(None) => {
                    if let Some(mut s) = send {
                        let _ = s.finish();
                    }
                    None
                }
                Err(e) => Some((Err(e), (reader, BodyMode::Done, None))),
            }
        },
    );
    builder
        .body(Body::from_stream(stream))
        .map_err(|e| ApiErr::Internal(e.into()))
}

/// Answer 101 and splice the browser's connection onto the tunnel.
fn switch_protocols(
    headers: HeaderMap,
    on_upgrade: hyper::upgrade::OnUpgrade,
    mut from_node: Box<dyn AsyncBufRead + Send + Unpin>,
    mut to_node: iroh::endpoint::SendStream,
) -> Response {
    tokio::spawn(async move {
        let Ok(client) = on_upgrade.await else {
            return;
        };
        let (mut rx, mut tx) = tokio::io::split(hyper_util::rt::TokioIo::new(client));
        // Either side ending closes both.
        tokio::select! {
            _ = tokio::io::copy(&mut rx, &mut to_node) => {}
            _ = tokio::io::copy(&mut from_node, &mut tx) => {}
        }
        let _ = to_node.finish();
        let _ = tx.shutdown().await;
    });
    let mut res = StatusCode::SWITCHING_PROTOCOLS.into_response();
    *res.headers_mut() = headers;
    res
}

/// Prevent a previewed app from tossing `turnout_session` / `turnout_oidc_state` cookies or
/// scoping any cookie to the shared parent `preview_domain`.
fn sanitize_preview_set_cookie(raw: &str) -> Option<String> {
    let mut parts = raw.split(';');
    let first = parts.next()?.trim();
    let (name, _) = first.split_once('=')?;
    let name = name.trim();
    if name.eq_ignore_ascii_case(crate::auth::SESSION_COOKIE)
        || name.eq_ignore_ascii_case("turnout_oidc_state")
    {
        return None;
    }
    let mut out = vec![first.to_owned()];
    for attr in parts {
        let trimmed = attr.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Strip `Domain=...` so preview cookies remain strictly host-only.
        let key = trimmed.split_once('=').map_or(trimmed, |(k, _)| k).trim();
        if key.eq_ignore_ascii_case("domain") {
            continue;
        }
        out.push(trimmed.to_owned());
    }
    Some(out.join("; "))
}

#[allow(clippy::too_many_arguments)]
fn build_request_head(
    method: &Method,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    port: u16,
    orig_host: &str,
    body_len: usize,
    websocket: bool,
    strip_authorization: bool,
) -> String {
    let path = strip_query_token(uri);
    let proto = crate::auth::forwarded_proto(headers);
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    for (k, v) in headers.iter() {
        let name = k.as_str();
        if HOP_BY_HOP.contains(&name)
            || k == header::HOST
            || k == header::CONTENT_LENGTH
            || (strip_authorization && k == header::AUTHORIZATION)
            || name == "x-forwarded-host"
            || name == "x-forwarded-proto"
        {
            continue;
        }
        let Ok(v) = v.to_str() else { continue };
        if k == header::COOKIE {
            // Strip Turnout's own session cookie so previewed dev apps cannot read it.
            let filtered: Vec<&str> = v
                .split(';')
                .map(str::trim)
                .filter(|c| {
                    !c.is_empty() && !c.starts_with(&format!("{}=", crate::auth::SESSION_COOKIE))
                })
                .collect();
            if !filtered.is_empty() {
                head.push_str(&format!("cookie: {}\r\n", filtered.join("; ")));
            }
            continue;
        }
        head.push_str(&format!("{name}: {v}\r\n"));
    }
    head.push_str(&format!(
        "X-Forwarded-Host: {orig_host}\r\nX-Forwarded-Proto: {proto}\r\n"
    ));
    head.push_str(if websocket {
        "Connection: Upgrade\r\nUpgrade: websocket\r\n"
    } else {
        "Connection: close\r\n"
    });
    if body_len > 0 || matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
        head.push_str(&format!("Content-Length: {body_len}\r\n"));
    }
    head.push_str("\r\n");
    head
}

async fn read_line_limited<R: AsyncBufRead + Unpin>(
    r: &mut R,
    budget: &mut usize,
) -> std::io::Result<String> {
    let mut line = Vec::new();
    let n = (&mut *r)
        .take(*budget as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if n == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    if n > *budget {
        return Err(invalid("response head too large"));
    }
    *budget -= n;
    Ok(String::from_utf8_lossy(&line)
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

async fn read_response_head<R: AsyncBufRead + Unpin>(
    r: &mut R,
) -> std::io::Result<(StatusCode, HeaderMap)> {
    let mut budget = MAX_RESPONSE_HEAD;
    let status_line = read_line_limited(r, &mut budget).await?;
    let mut parts = status_line.splitn(3, ' ');
    let (Some(ver), Some(code)) = (parts.next(), parts.next()) else {
        return Err(invalid(format!("bad status line {status_line:?}")));
    };
    if !ver.starts_with("HTTP/1.") {
        return Err(invalid(format!("bad status line {status_line:?}")));
    }
    let status = code
        .parse::<u16>()
        .ok()
        .and_then(|c| StatusCode::from_u16(c).ok())
        .ok_or_else(|| invalid("bad status code"))?;
    let mut headers = HeaderMap::new();
    loop {
        let line = read_line_limited(r, &mut budget).await?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && let (Ok(k), Ok(v)) = (
                HeaderName::from_bytes(k.trim().as_bytes()),
                HeaderValue::from_str(v.trim()),
            )
        {
            headers.append(k, v);
        }
    }
    Ok((status, headers))
}

fn invalid(m: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, m.into())
}

enum BodyMode {
    Length(u64),
    Chunked { remaining: u64 },
    Eof,
    Done,
}

async fn next_body_chunk<R: AsyncBufRead + Unpin>(
    r: &mut R,
    mode: &mut BodyMode,
) -> std::io::Result<Option<Bytes>> {
    let mut buf = vec![0u8; 32 * 1024];
    match mode {
        BodyMode::Done => Ok(None),
        BodyMode::Length(0) => {
            *mode = BodyMode::Done;
            Ok(None)
        }
        BodyMode::Length(rem) => {
            let want = (*rem).min(buf.len() as u64) as usize;
            let n = r.read(&mut buf[..want]).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            *rem -= n as u64;
            buf.truncate(n);
            Ok(Some(buf.into()))
        }
        BodyMode::Eof => {
            let n = r.read(&mut buf).await?;
            if n == 0 {
                *mode = BodyMode::Done;
                return Ok(None);
            }
            buf.truncate(n);
            Ok(Some(buf.into()))
        }
        BodyMode::Chunked { remaining } => {
            if *remaining == 0 {
                let mut budget = 4096;
                let line = read_line_limited(r, &mut budget).await?;
                let size_hex = line.split(';').next().unwrap_or_default().trim();
                let size = u64::from_str_radix(size_hex, 16)
                    .map_err(|_| std::io::Error::other(format!("bad chunk size {line:?}")))?;
                if size == 0 {
                    // Trailers until the empty line (total trailer size bounded by MAX_RESPONSE_HEAD).
                    let mut budget = MAX_RESPONSE_HEAD;
                    loop {
                        if read_line_limited(r, &mut budget).await?.is_empty() {
                            break;
                        }
                    }
                    *mode = BodyMode::Done;
                    return Ok(None);
                }
                *remaining = size;
            }
            let want = (*remaining).min(buf.len() as u64) as usize;
            let n = r.read(&mut buf[..want]).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            *remaining -= n as u64;
            if *remaining == 0 {
                let mut budget = 2;
                let crlf = read_line_limited(r, &mut budget).await?;
                if !crlf.is_empty() {
                    return Err(std::io::Error::other("missing chunk CRLF"));
                }
            }
            buf.truncate(n);
            Ok(Some(buf.into()))
        }
    }
}

fn content_type(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Static PWA from `config.web_dist` with SPA fallback to `index.html`.
async fn serve_static(state: &AppState, path: &str) -> Response {
    let Some(dist) = state.config.web_dist.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if path.starts_with(turnout_protocol::api::API_PREFIX) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let rel = path.trim_start_matches('/');
    if rel.split('/').any(|seg| seg == ".." || seg.contains('\\')) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut file = dist.join(if rel.is_empty() { "index.html" } else { rel });
    let is_file = tokio::fs::metadata(&file).await.is_ok_and(|m| m.is_file());
    if !is_file {
        // Asset-looking paths 404; routes fall back to the SPA shell.
        if std::path::Path::new(rel).extension().is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
        file = dist.join("index.html");
    }
    match tokio::fs::read(&file).await {
        Ok(bytes) => {
            let cache = if file.ends_with("index.html") || file.ends_with("sw.js") {
                "no-cache"
            } else if rel.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "public, max-age=300"
            };
            (
                [
                    (header::CONTENT_TYPE, content_type(&file)),
                    (header::CACHE_CONTROL, cache),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::REFERRER_POLICY, "no-referrer"),
                    (header::X_FRAME_OPTIONS, "DENY"),
                    (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_host_parsing() {
        assert_eq!(
            parse_preview_host("feat-auth.myproj.turnout.local:7878", "turnout.local"),
            Some(("feat-auth".into(), "myproj".into()))
        );
        assert_eq!(
            parse_preview_host("Main.MyProj.Turnout.Local", "turnout.local"),
            Some(("main".into(), "myproj".into()))
        );
        assert_eq!(parse_preview_host("localhost:7878", "turnout.local"), None);
        assert_eq!(
            parse_preview_host("myproj.turnout.local", "turnout.local"),
            None
        );
        assert_eq!(
            parse_preview_host("a.b.c.turnout.local", "turnout.local"),
            None
        );
    }

    #[test]
    fn preview_host_with_a_port() {
        assert_eq!(split_port("3000-feat-x"), (Some(3000), "feat-x"));
        assert_eq!(split_port("feat-x"), (None, "feat-x"));
        assert_eq!(split_port("3000"), (None, "3000"));
        assert_eq!(split_port("99999-x"), (None, "99999-x"));
        assert_eq!(split_port("0-x"), (None, "0-x"));
        let (label, project) =
            parse_preview_host("20012-feat-x.my-proj.localhost:7878", "localhost").unwrap();
        assert_eq!(
            (label.as_str(), project.as_str()),
            ("20012-feat-x", "my-proj")
        );
        assert_eq!(split_port(&label), (Some(20012), "feat-x"));
    }

    #[tokio::test]
    async fn response_parsing_chunked_and_length() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-A: 1\r\n\r\n5;ext\r\nhello\r\n6\r\n world\r\n0\r\nTrailer: x\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        let (status, headers) = read_response_head(&mut r).await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["x-a"], "1");
        let mut mode = BodyMode::Chunked { remaining: 0 };
        let mut body = Vec::new();
        while let Some(b) = next_body_chunk(&mut r, &mut mode).await.unwrap() {
            body.extend_from_slice(&b);
        }
        assert_eq!(body, b"hello world");

        let raw = b"HTTP/1.0 404 Not Found\r\nContent-Length: 3\r\n\r\nabcEXTRA";
        let mut r = BufReader::new(&raw[..]);
        let (status, _) = read_response_head(&mut r).await.unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND);
        let mut mode = BodyMode::Length(3);
        let mut body = Vec::new();
        while let Some(b) = next_body_chunk(&mut r, &mut mode).await.unwrap() {
            body.extend_from_slice(&b);
        }
        assert_eq!(body, b"abc");
    }

    #[test]
    fn request_head() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "x.y.turnout.local".parse().unwrap());
        h.insert(header::CONNECTION, "keep-alive".parse().unwrap());
        h.insert(header::ACCEPT, "text/html".parse().unwrap());
        let head = build_request_head(
            &Method::GET,
            &"/a?b=1&token=secret".parse().unwrap(),
            &h,
            10100,
            "x.y.turnout.local",
            0,
            false,
            true,
        );
        assert!(head.starts_with("GET /a?b=1 HTTP/1.1\r\nHost: 127.0.0.1:10100\r\n"));
        assert!(head.contains("accept: text/html\r\n"));
        assert!(!head.contains("keep-alive"));
        assert!(!head.contains("secret"));
        assert!(head.contains("Connection: close\r\n"));
        assert!(head.ends_with("\r\n\r\n"));
    }

    #[test]
    fn preview_cookie_and_redirect_sanitization() {
        assert_eq!(
            sanitize_preview_set_cookie("turnout_session=evil; Domain=example.com; Path=/"),
            None
        );
        assert_eq!(
            sanitize_preview_set_cookie("turnout_oidc_state=evil; Domain=example.com"),
            None
        );
        assert_eq!(
            sanitize_preview_set_cookie("app_sid=123; Domain=example.com; Path=/; HttpOnly"),
            Some("app_sid=123; Path=/; HttpOnly".to_owned())
        );
        assert_eq!(
            safe_preview_redirect(&"//evil.example/phish?token=abc".parse().unwrap()),
            "/"
        );
        assert_eq!(
            safe_preview_redirect(&"/app/page?x=1&token=abc".parse().unwrap()),
            "/app/page?x=1"
        );
    }
}
