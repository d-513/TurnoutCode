//! `/api/v1/ws`: subscribe to `AppState::events` and forward `ServerEvent` JSON frames
//! (first frame `ServerEvent::Hello`). OWNER: W2.
//!
//! Auth happens in `auth::require_auth` (browsers pass `?token=` or the session cookie).
//! Slow consumers that lag behind the broadcast buffer get a `Notice { level: warn }` asking
//! them to refetch, then continue with live events.

use crate::state::AppState;
use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use tokio::sync::broadcast::error::RecvError;
use turnout_protocol::events::{NoticeLevel, ServerEvent};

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
                Err(RecvError::Lagged(n)) => {
                    let notice = ServerEvent::Notice {
                        level: NoticeLevel::Warn,
                        message: format!("missed {n} events; refetch state"),
                    };
                    if !send(&mut socket, &notice).await {
                        break;
                    }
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
