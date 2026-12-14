//! `/api/v1/ws`: subscribe to `AppState::events` and forward `ServerEvent` JSON frames
//! (first frame `ServerEvent::Hello`). OWNER: W2.
//!
//! Auth happens in `auth::require_auth` (browsers pass `?token=` or the session cookie).
//! Consumers that lag behind the broadcast buffer are disconnected; they connect again and
//! reload.

use crate::state::AppState;
use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use tokio::sync::broadcast::error::RecvError;
use turnout_protocol::events::ServerEvent;

pub async fn ws_handler(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| serve_socket(socket, state))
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

async fn serve_socket(mut socket: WebSocket, state: AppState) {
    // Subscribe before Hello so nothing emitted in between is lost.
    let mut rx = state.events.subscribe();
    let hello = ServerEvent::Hello {
        hub_version: env!("CARGO_PKG_VERSION").into(),
    };
    if !send(&mut socket, &hello).await {
        return;
    }
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if !send(&mut socket, &ev).await {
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
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                // Pings are answered by axum/tungstenite; client text is ignored.
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
