//! Background WebSocket task streaming `ServerEvent` frames from `GET /api/v1/ws`,
//! with automatic exponential-backoff reconnect and live credential/URL updates.

use crate::client::HubClient;
use futures::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use turnout_protocol::api::routes;
use turnout_protocol::events::ServerEvent;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsStatus {
    Connecting,
    Connected,
    Reconnecting { attempt: u32, reason: String },
    Unauthorized,
}

#[derive(Debug)]
pub enum WsMsg {
    Status(WsStatus),
    Event(Box<ServerEvent>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsTarget {
    pub hub_url: String,
    pub token: Option<String>,
    /// Increment to force an immediate reconnect even when URL/token didn't change.
    pub generation: u64,
}

pub fn spawn_ws(
    mut target_rx: watch::Receiver<WsTarget>,
    tx: mpsc::UnboundedSender<WsMsg>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;

        loop {
            let target = target_rx.borrow_and_update().clone();
            let _ = tx.send(WsMsg::Status(if attempt == 0 {
                WsStatus::Connecting
            } else {
                WsStatus::Reconnecting {
                    attempt,
                    reason: "connecting…".into(),
                }
            }));

            let ws_url = match HubClient::new(&target.hub_url, target.token.clone())
                .and_then(|c| c.ws_url(routes::WS))
            {
                Ok(u) => u,
                Err(e) => {
                    let _ = tx.send(WsMsg::Status(WsStatus::Reconnecting {
                        attempt: attempt + 1,
                        reason: e.to_string(),
                    }));
                    if target_rx.changed().await.is_err() {
                        return;
                    }
                    attempt = 0;
                    continue;
                }
            };

            let connect_res = tokio::select! {
                res = connect_async(ws_url.as_str()) => res,
                changed = target_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    attempt = 0;
                    continue;
                }
            };

            match connect_res {
                Ok((ws, _)) => {
                    attempt = 0;
                    let _ = tx.send(WsMsg::Status(WsStatus::Connected));
                    let (mut sink, mut stream) = ws.split();
                    let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
                    ping_interval.tick().await;

                    let disconnect_reason: Option<String> = loop {
                        tokio::select! {
                            changed = target_rx.changed() => {
                                let _ = sink.close().await;
                                if changed.is_err() {
                                    return;
                                }
                                break None;
                            }
                            _ = ping_interval.tick() => {
                                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                                    break Some("ping failed".into());
                                }
                            }
                            next = stream.next() => {
                                match next {
                                    Some(Ok(Message::Text(text))) => {
                                        if let Ok(ev) = serde_json::from_str::<ServerEvent>(&text)
                                            && tx.send(WsMsg::Event(Box::new(ev))).is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Some(Ok(Message::Ping(p))) => {
                                        let _ = sink.send(Message::Pong(p)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => {
                                        break Some("connection closed".into());
                                    }
                                    Some(Err(e)) => {
                                        break Some(e.to_string());
                                    }
                                    Some(Ok(_)) => {}
                                }
                            }
                        }
                    };

                    if let Some(reason) = disconnect_reason {
                        attempt = attempt.saturating_add(1);
                        let _ = tx.send(WsMsg::Status(WsStatus::Reconnecting { attempt, reason }));
                    } else {
                        attempt = 0;
                        continue;
                    }
                }
                Err(e) => {
                    let is_unauth = matches!(
                        &e,
                        tokio_tungstenite::tungstenite::Error::Http(resp)
                            if resp.status().as_u16() == 401 || resp.status().as_u16() == 403
                    );
                    if is_unauth {
                        let _ = tx.send(WsMsg::Status(WsStatus::Unauthorized));
                        // Wait until credentials change before reconnecting.
                        if target_rx.changed().await.is_err() {
                            return;
                        }
                        attempt = 0;
                        continue;
                    }
                    attempt = attempt.saturating_add(1);
                    let _ = tx.send(WsMsg::Status(WsStatus::Reconnecting {
                        attempt,
                        reason: short_ws_err(&e),
                    }));
                }
            }

            let delay_ms = (500u64 * (1u64 << attempt.min(4))).min(5000);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                changed = target_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    attempt = 0;
                }
            }
        }
    })
}

fn short_ws_err(e: &tokio_tungstenite::tungstenite::Error) -> String {
    match e {
        tokio_tungstenite::tungstenite::Error::Http(r) => format!("HTTP {}", r.status()),
        tokio_tungstenite::tungstenite::Error::Io(io) => io.to_string(),
        other => other.to_string(),
    }
}
