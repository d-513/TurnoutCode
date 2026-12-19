//! `turnout forward <chat> <port>`: a local listener whose every connection is piped through the
//! Hub's `BLOCK_TCP` WebSocket to that port of the chat's node. `turnout ports <chat>` lists them.

use crate::client::{HubClient, fill};
use anyhow::Context;
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use turnout_protocol::{api::routes, ids::BlockId, ports::ChatPorts};

/// What `turnout ports` prints.
pub fn describe(chat: BlockId, ports: Option<&ChatPorts>) -> String {
    let Some(p) = ports else {
        return "No ports reported: the chat's node is offline or the chat has not started.\n"
            .into();
    };
    let mut s = format!("Block {}-{}\n", p.start, p.end);
    if p.open.is_empty() {
        s.push_str("Nothing is listening.\n");
    }
    for o in &p.open {
        let kind = if o.web { "web" } else { "tcp" };
        let left = if o.left_running { "  left running" } else { "" };
        let title = o
            .title
            .as_deref()
            .map(|t| format!("  \"{t}\""))
            .unwrap_or_default();
        let inner = o.inner.map(|i| format!(" -> {i}")).unwrap_or_default();
        s.push_str(&format!(
            ":{}{inner}  {kind}  {} (pid {}, {}){title}{left}\n",
            o.port, o.process, o.pid, o.addr
        ));
    }
    if !p.open.is_empty() {
        s.push_str(&format!("Forward one: turnout forward {chat} <port>\n"));
    }
    s
}

/// The local listener: the same port if it is free (or none was asked for), else any free one.
pub async fn listen(port: u16, local: Option<u16>) -> anyhow::Result<TcpListener> {
    match local {
        Some(l) => TcpListener::bind(("127.0.0.1", l))
            .await
            .with_context(|| format!("cannot listen on 127.0.0.1:{l}")),
        None => match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(l) => Ok(l),
            Err(_) => Ok(TcpListener::bind(("127.0.0.1", 0)).await?),
        },
    }
}

pub async fn run(
    c: &HubClient,
    chat: BlockId,
    port: u16,
    local: Option<u16>,
) -> anyhow::Result<()> {
    let url = c.ws_url(&fill(
        routes::BLOCK_TCP,
        &[("block_id", &chat.to_string()), ("port", &port.to_string())],
    ))?;
    let listener = listen(port, local).await?;
    // Fail now, not on the first connection, if the Hub refuses this port.
    let probe = connect_async(url.as_str()).await.map_err(refused)?;
    drop(probe);
    eprintln!(
        "Forwarding 127.0.0.1:{} to port {port} of chat {chat}. Ctrl+C stops.",
        listener.local_addr()?.port()
    );
    loop {
        let (sock, _) = listener.accept().await?;
        let url = url.clone();
        tokio::spawn(async move {
            if let Err(e) = pipe(sock, &url).await {
                eprintln!("connection: {e:#}");
            }
        });
    }
}

fn refused(e: tokio_tungstenite::tungstenite::Error) -> anyhow::Error {
    use tokio_tungstenite::tungstenite::Error;
    match e {
        Error::Http(r) => {
            let body = r
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            anyhow::anyhow!("the Hub refused (HTTP {}): {body}", r.status())
        }
        e => anyhow::anyhow!("cannot reach the Hub: {e}"),
    }
}

async fn pipe(mut sock: TcpStream, url: &str) -> anyhow::Result<()> {
    let (ws, _) = connect_async(url).await.map_err(refused)?;
    let (mut tx, mut rx) = ws.split();
    let (mut r, mut w) = sock.split();
    let up = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(Message::binary(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = tx.close().await;
    };
    let down = async {
        while let Some(Ok(m)) = rx.next().await {
            match m {
                Message::Binary(b) if w.write_all(&b).await.is_err() => break,
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = w.shutdown().await;
    };
    tokio::select! { _ = up => {}, _ = down => {} }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ports::OpenPort;

    #[test]
    fn lists_ports() {
        let p = ChatPorts {
            start: 20000,
            end: 20009,
            open: vec![OpenPort {
                port: 20002,
                addr: "127.0.0.1".into(),
                pid: 7,
                process: "vite".into(),
                web: true,
                title: Some("App".into()),
                left_running: true,
                inner: None,
            }],
        };
        let s = describe(BlockId::new(), Some(&p));
        assert!(s.contains("Block 20000-20009"));
        assert!(s.contains(":20002  web  vite (pid 7, 127.0.0.1)  \"App\"  left running"));
        assert!(describe(BlockId::new(), None).contains("No ports"));
    }

    #[tokio::test]
    async fn listens_on_the_same_port_or_a_free_one() {
        let first = listen(0, None).await.unwrap();
        let taken = first.local_addr().unwrap().port();
        let second = listen(taken, None).await.unwrap();
        assert_ne!(second.local_addr().unwrap().port(), taken);
        assert!(listen(0, Some(taken)).await.is_err());
    }

    #[test]
    fn ws_address_follows_the_hub() {
        let c = HubClient::new("http://127.0.0.1:7878", Some("a b".into())).unwrap();
        assert_eq!(
            c.ws_url("/blocks/x/tcp/1").unwrap(),
            "ws://127.0.0.1:7878/api/v1/blocks/x/tcp/1?token=a%20b"
        );
        assert_eq!(
            HubClient::new("https://h", None)
                .unwrap()
                .ws_url("/x")
                .unwrap(),
            "wss://h/api/v1/x"
        );
    }
}
