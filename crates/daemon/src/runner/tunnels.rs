//! Hub-opened `StreamHeader::Tcp` / `Vnc` streams -> `127.0.0.1:<port>`. OWNER: W4.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

/// Splice a stream pair to `127.0.0.1:port` until both directions are done.
pub async fn forward_tcp<R, W>(port: u16, mut from_hub: R, mut to_hub: W) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // Some dev servers (Vite) bind "localhost", which can mean IPv6 only.
    let sock = tokio::net::TcpStream::connect(
        &[
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ][..],
    )
    .await?;
    let (mut sr, mut sw) = sock.into_split();
    let up = async {
        let n = tokio::io::copy(&mut from_hub, &mut sw).await;
        let _ = sw.shutdown().await;
        n
    };
    let down = async {
        let n = tokio::io::copy(&mut sr, &mut to_hub).await;
        let _ = to_hub.shutdown().await;
        n
    };
    let (u, d) = tokio::join!(up, down);
    tracing::debug!(port, up = ?u.as_ref().ok(), down = ?d.as_ref().ok(), "tcp tunnel closed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn forwards_both_ways() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");
            s.write_all(b"pong").await.unwrap();
        });
        let (client, daemon) = tokio::io::duplex(1024);
        let (dr, dw) = tokio::io::split(daemon);
        let t = tokio::spawn(forward_tcp(port, dr, dw));
        let (mut cr, mut cw) = tokio::io::split(client);
        cw.write_all(b"ping").await.unwrap();
        cw.shutdown().await.unwrap();
        let mut out = Vec::new();
        cr.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"pong");
        t.await.unwrap().unwrap();
    }
}
