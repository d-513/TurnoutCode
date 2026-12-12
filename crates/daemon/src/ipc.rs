//! Local control socket `~/.turnout/daemon.sock` (Desktop Smart Attach + local UI routing
//! in offline mode). OWNER: W4.
//!
//! Wire format: newline-delimited JSON. Each request line is an [`IpcRequest`]
//! (`{"op":"ping"}`), each answer one [`IpcResponse`] line. Multiple requests per
//! connection are allowed. The socket is created with mode `0600` (owner only).
//!
//! | op         | result                                                   |
//! |------------|----------------------------------------------------------|
//! | `ping`     | `{ pid, version, home }`                                 |
//! | `status`   | [`IpcHandler::status`] JSON (node id, hub link, host)    |
//! | `shutdown` | `null`; the daemon then stops (same as SIGTERM)          |

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Status,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PingInfo {
    pub pid: u32,
    pub version: String,
    pub home: String,
}

/// Daemon-side callbacks for the IPC server.
#[async_trait::async_trait]
pub trait IpcHandler: Send + Sync + 'static {
    async fn status(&self) -> serde_json::Value;
}

/// Static handler (tests, early boot).
pub struct NullHandler;
#[async_trait::async_trait]
impl IpcHandler for NullHandler {
    async fn status(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

/// Send one request to `socket` and wait for the answer.
pub async fn request(socket: &Path, req: &IpcRequest) -> anyhow::Result<IpcResponse> {
    tokio::time::timeout(PROBE_TIMEOUT, async {
        let stream = UnixStream::connect(socket).await?;
        let (r, mut w) = stream.into_split();
        let mut line = serde_json::to_string(req)?;
        line.push('\n');
        w.write_all(line.as_bytes()).await?;
        let mut answer = String::new();
        BufReader::new(r).read_line(&mut answer).await?;
        anyhow::ensure!(!answer.is_empty(), "daemon closed the socket");
        Ok(serde_json::from_str(&answer)?)
    })
    .await
    .map_err(|_| anyhow::anyhow!("timed out talking to {}", socket.display()))?
}

/// Ping the daemon at `socket`; `Some` if a live `turnoutd` answered.
pub async fn ping(socket: &Path) -> Option<PingInfo> {
    let resp = request(socket, &IpcRequest::Ping).await.ok()?;
    resp.ok
        .then(|| serde_json::from_value(resp.result).ok())
        .flatten()
}

/// True if a live daemon answers on `socket` (a stale socket file is not enough).
pub async fn probe(socket: &Path) -> bool {
    ping(socket).await.is_some()
}

/// Bound control socket. Removes the socket file on drop.
pub struct IpcServer {
    listener: UnixListener,
    path: PathBuf,
}

impl IpcServer {
    /// Bind `socket`. Fails if another live daemon already answers there; a stale socket
    /// file (daemon crashed) is removed first.
    pub async fn bind(socket: &Path) -> anyhow::Result<Self> {
        if tokio::fs::try_exists(socket).await.unwrap_or(false) {
            anyhow::ensure!(
                !probe(socket).await,
                "another turnoutd is already running on {}",
                socket.display()
            );
            tokio::fs::remove_file(socket).await?;
        }
        if let Some(parent) = socket.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let listener = UnixListener::bind(socket)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)).await?;
        }
        Ok(Self {
            listener,
            path: socket.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serve until `shutdown` is cancelled. An IPC `shutdown` request cancels `shutdown`.
    pub async fn serve(
        self,
        handler: Arc<dyn IpcHandler>,
        home: PathBuf,
        shutdown: CancellationToken,
    ) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let handler = handler.clone();
                        let shutdown = shutdown.clone();
                        let home = home.clone();
                        tokio::spawn(async move {
                            if let Err(e) = serve_conn(stream, handler, home, shutdown).await {
                                tracing::debug!(error = %e, "ipc connection ended");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "ipc accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn serve_conn(
    stream: UnixStream,
    handler: Arc<dyn IpcHandler>,
    home: PathBuf,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let mut stop = false;
        let resp = match serde_json::from_str::<IpcRequest>(&line) {
            Ok(IpcRequest::Ping) => ok(serde_json::to_value(PingInfo {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                home: home.display().to_string(),
            })?),
            Ok(IpcRequest::Status) => ok(handler.status().await),
            Ok(IpcRequest::Shutdown) => {
                stop = true;
                ok(serde_json::Value::Null)
            }
            Err(e) => IpcResponse {
                ok: false,
                result: serde_json::Value::Null,
                error: Some(format!("bad request: {e}")),
            },
        };
        let mut out = serde_json::to_string(&resp)?;
        out.push('\n');
        w.write_all(out.as_bytes()).await?;
        w.flush().await?;
        if stop {
            shutdown.cancel();
            break;
        }
    }
    Ok(())
}

fn ok(result: serde_json::Value) -> IpcResponse {
    IpcResponse {
        ok: true,
        result,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StatusHandler;
    #[async_trait::async_trait]
    impl IpcHandler for StatusHandler {
        async fn status(&self) -> serde_json::Value {
            serde_json::json!({"hub": "offline"})
        }
    }

    #[tokio::test]
    async fn probe_ping_status_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        assert!(!probe(&sock).await);

        // Stale socket file (no listener) must not count as alive and gets replaced.
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        assert!(sock.exists());
        assert!(!probe(&sock).await);

        let server = IpcServer::bind(&sock).await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(
            Arc::new(StatusHandler),
            dir.path().to_path_buf(),
            shutdown.clone(),
        ));

        let info = ping(&sock).await.expect("live daemon");
        assert_eq!(info.pid, std::process::id());
        assert!(probe(&sock).await);
        // A second daemon must refuse to bind.
        assert!(IpcServer::bind(&sock).await.is_err());

        let st = request(&sock, &IpcRequest::Status).await.unwrap();
        assert_eq!(st.result["hub"], "offline");

        let resp = request(&sock, &IpcRequest::Shutdown).await.unwrap();
        assert!(resp.ok);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(shutdown.is_cancelled());
        // Socket removed when the server is dropped.
        assert!(!sock.exists());
        assert!(!probe(&sock).await);
    }
}
