//! Tunnels exposed over HTTP (blueprint §8). OWNER: W3.
//! * `api_routes()`: `/blocks/{block_id}/pty` and `/blocks/{block_id}/vnc` WebSockets bridged
//!   to `StreamHeader::Pty` / `StreamHeader::Vnc` iroh streams.
//! * `preview_routes()`: host-based reverse proxy `<branch>.<project>.<preview_domain>` ->
//!   `StreamHeader::Tcp` to the workspace's `PORT`.

use crate::state::AppState;
use axum::Router;

pub fn api_routes() -> Router<AppState> {
    Router::new()
}

pub fn preview_routes() -> Router<AppState> {
    Router::new()
}
