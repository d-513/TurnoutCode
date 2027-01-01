//! `/api/v1/ws`: subscribe to `AppState::events` and forward user-scoped `ServerEvent` JSON frames
//! (first frame `ServerEvent::Hello`).
//!
//! Auth happens in `auth::require_auth` (browsers pass `?token=` or the session cookie).
//! Each WebSocket receives ONLY events owned by the authenticated user (or hub-global events).
//! Consumers that lag behind the broadcast buffer are disconnected; they connect again and reload.

use crate::{
    auth::{self, AuthUser},
    error::ApiResult,
    state::{AppState, ScopedEvent},
};
use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::HeaderMap,
    response::Response,
};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use turnout_protocol::{events::ServerEvent, ids::UserId};

/// Periodic WebSocket ping interval so reverse proxies/mobile NATs keep idle connections alive
/// and dead half-open mobile sockets (e.g. after iOS backgrounding/sleep) are detected promptly.
const PING_INTERVAL: Duration = Duration::from_secs(30);

pub async fn ws_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    auth::check_ws_origin(&headers, &state)?;
    Ok(ws.on_upgrade(move |socket| serve_socket(socket, state, auth.user_id)))
}

async fn send(socket: &mut WebSocket, ev: &ServerEvent) -> bool {
    match serde_json::to_string(ev) {
        Ok(json) => socket.send(Message::Text(json.into())).await.is_ok(),
        Err(e) => {
            tracing::error!(error = %e, "serialize ServerEvent");
            true
        }
    }
}

async fn serve_socket(mut socket: WebSocket, state: AppState, user_id: UserId) {
    // Subscribe before Hello so nothing emitted in between is lost.
    let mut rx = state.events.subscribe();
    let hello = ServerEvent::Hello {
        hub_version: env!("CARGO_PKG_VERSION").into(),
    };
    if !send(&mut socket, &hello).await {
        return;
    }
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // First tick fires immediately; consume it so the first ping waits a full interval.
    ping.tick().await;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ScopedEvent::Event { owner_user_id, event }) => {
                    if owner_user_id.is_some_and(|owner| owner != user_id) {
                        continue;
                    }
                    if !send(&mut socket, event.as_ref()).await {
                        break;
                    }
                }
                Ok(ScopedEvent::DisconnectUser(uid)) => {
                    if uid == user_id {
                        break;
                    }
                }
                // It has missed events: have it connect again, which reloads everything.
                Err(RecvError::Lagged(n)) => {
                    tracing::info!(missed = n, "client too slow; closing its event stream");
                    break;
                }
                Err(RecvError::Closed) => break,
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            },
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                // Pings are answered by axum/tungstenite; client text is ignored.
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
