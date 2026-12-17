//! The iroh connection to the Hub: QUIC settings and which path carries it (logged).
//!
//! Mirrors `turnout_hub::transport::{transport_config, selected_path, log_paths}`: both sides
//! must allow the same number of streams.

use std::time::Duration;

/// Concurrent bi-streams each side may open (iroh's default is 100: every PTY, preview TCP
/// connection, forward, Git and blob transfer is one).
pub const MAX_STREAMS: u32 = 1024;

pub fn transport_config() -> iroh::endpoint::QuicTransportConfig {
    iroh::endpoint::QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(MAX_STREAMS.into())
        .build()
}

/// `direct 192.168.1.10:4242` / `relay euc1-1.relay.n0.iroh-canary.iroh.link`, and the rtt.
pub fn selected(conn: &iroh::endpoint::Connection) -> Option<(String, Duration)> {
    let paths = conn.paths();
    let p = paths.iter().find(|p| p.is_selected())?;
    Some((describe(p.remote_addr()), p.rtt()))
}

pub fn describe(addr: &iroh::TransportAddr) -> String {
    match addr {
        iroh::TransportAddr::Ip(a) => format!("direct {a}"),
        iroh::TransportAddr::Relay(url) => format!("relay {}", url.host_str().unwrap_or("?")),
        other => format!("{other:?}"),
    }
}

/// Logs every change of the path to the Hub until dropped or the connection closes.
pub struct LogPaths(tokio::task::JoinHandle<()>);

impl LogPaths {
    pub fn spawn(conn: &iroh::endpoint::Connection) -> Self {
        use futures::StreamExt;
        let mut events = conn.path_events();
        Self(tokio::spawn(async move {
            while let Some(ev) = events.next().await {
                if let iroh::endpoint::PathEvent::Selected { remote_addr, .. } = ev {
                    tracing::info!(path = %describe(&remote_addr), "hub path selected");
                }
            }
        }))
    }
}

impl Drop for LogPaths {
    fn drop(&mut self) {
        self.0.abort();
    }
}
