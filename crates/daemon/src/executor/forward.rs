//! A computer as a route to a sandbox backend's API (`StreamHeader::Forward`): the Hub drives
//! Incus or Docker/Podman through it, and the node only pipes bytes to the targets the Hub configured
//! for it (`Welcome.forward_targets`, `HubRequest::ForwardTargets`). Anything else is refused,
//! and sandboxes refuse every target.

use std::sync::{Arc, RwLock};
use tokio::io::AsyncWriteExt;
use turnout_protocol::sandboxes::{ForwardTarget as Target, parse_target};

#[derive(Clone, Default)]
pub struct ForwardTargets {
    allowed: Arc<RwLock<Vec<String>>>,
    /// Sandboxes are never routes.
    refuse_all: bool,
}

impl ForwardTargets {
    pub fn new(sandboxed: bool) -> Self {
        Self {
            allowed: Arc::default(),
            refuse_all: sandboxed,
        }
    }

    pub fn set(&self, targets: Vec<String>) {
        if !targets.is_empty() {
            tracing::info!(?targets, "routing sandbox backend APIs for the Hub");
        }
        *self.allowed.write().unwrap_or_else(|e| e.into_inner()) = targets;
    }

    pub fn allows(&self, target: &str) -> bool {
        !self.refuse_all
            && self
                .allowed
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|t| t == target)
    }

    /// Pipe the stream to `target`, if it is allowed.
    pub async fn serve(
        &self,
        target: String,
        mut send: iroh::endpoint::SendStream,
        mut recv: iroh::endpoint::RecvStream,
    ) -> anyhow::Result<()> {
        let parsed = parse_target(&target).filter(|_| self.allows(&target));
        let Some(parsed) = parsed else {
            tracing::warn!(%target, "refused a forward to a target the Hub didn't configure");
            let _ = send.reset(1u32.into());
            anyhow::bail!("forward to {target} refused");
        };
        match parsed {
            Target::Tcp(addr) => {
                let s = tokio::net::TcpStream::connect(&addr).await?;
                let (mut r, mut w) = s.into_split();
                pipe(&mut r, &mut w, &mut send, &mut recv).await
            }
            #[cfg(unix)]
            Target::Unix(path) => {
                let s = tokio::net::UnixStream::connect(&path).await?;
                let (mut r, mut w) = s.into_split();
                pipe(&mut r, &mut w, &mut send, &mut recv).await
            }
            #[cfg(not(unix))]
            Target::Unix(_) => anyhow::bail!("no Unix sockets here"),
        }
    }
}

async fn pipe<R, W>(
    r: &mut R,
    w: &mut W,
    send: &mut iroh::endpoint::SendStream,
    recv: &mut iroh::endpoint::RecvStream,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let up = async {
        tokio::io::copy(recv, w).await?;
        w.shutdown().await
    };
    let down = async {
        tokio::io::copy(r, send).await?;
        send.finish().map_err(std::io::Error::other)
    };
    let (a, b) = tokio::join!(up, down);
    a?;
    b?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_configured_targets_and_never_on_sandboxes() {
        let f = ForwardTargets::new(false);
        assert!(!f.allows("/var/lib/incus/unix.socket"));
        f.set(vec!["/var/lib/incus/unix.socket".into()]);
        assert!(f.allows("/var/lib/incus/unix.socket"));
        assert!(!f.allows("/etc/passwd"));
        let s = ForwardTargets::new(true);
        s.set(vec!["/var/lib/incus/unix.socket".into()]);
        assert!(!s.allows("/var/lib/incus/unix.socket"));
    }
}
