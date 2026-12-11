//! Local control socket `~/.turnout/daemon.sock` (Desktop Smart Attach + local UI routing
//! in offline mode). OWNER: W4.

use std::path::Path;

/// True if a live daemon answers on `socket`.
pub async fn probe(socket: &Path) -> bool {
    tokio::net::UnixStream::connect(socket).await.is_ok()
}
