//! Loopback Git smart-HTTP proxy `http://127.0.0.1:<port>/git/<project>` registered as the
//! `turnout` remote; each request becomes a `StreamHeader::Git` iroh stream. OWNER: W4.
//!
//! * `GET /git/{project}/info/refs?service=git-upload-pack|git-receive-pack` -> Git stream
//!   with `advertise_refs = true`; the proxy prepends the smart-HTTP
//!   `# service=...` pkt-line + flush (the Hub streams raw `--advertise-refs` output).
//! * `POST /git/{project}/git-upload-pack|git-receive-pack` -> request body piped into
//!   the stream (gzip request bodies are inflated with the system `gzip -dc`), response
//!   streamed back.
//!
//! The transport is abstracted by [`GitTransport`] (`HubLink` in production; a local
//! `git --stateless-rpc` spawner in tests).

use crate::hub_client::HubLink;
use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::{StreamExt, TryStreamExt};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::io::{ReaderStream, StreamReader};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    ids::ProjectId,
    rpc::{GitService, StreamHeader},
};

pub type BoxWrite = Box<dyn AsyncWrite + Send + Unpin>;
pub type BoxRead = Box<dyn AsyncRead + Send + Unpin>;

#[async_trait::async_trait]
pub trait GitTransport: Send + Sync + 'static {
    /// Open a git stateless-rpc exchange. Write the request body to the writer, shut it
    /// down, then read the service output from the reader.
    async fn open(
        &self,
        project: ProjectId,
        service: GitService,
        advertise_refs: bool,
    ) -> anyhow::Result<(BoxWrite, BoxRead)>;
}

#[async_trait::async_trait]
impl GitTransport for HubLink {
    async fn open(
        &self,
        project_id: ProjectId,
        service: GitService,
        advertise_refs: bool,
    ) -> anyhow::Result<(BoxWrite, BoxRead)> {
        let (send, recv) = self
            .open_stream(&StreamHeader::Git {
                project_id,
                service,
                advertise_refs,
            })
            .await?;
        Ok((Box::new(send), Box::new(recv)))
    }
}

fn parse_service(s: &str) -> Option<GitService> {
    match s {
        "git-upload-pack" => Some(GitService::UploadPack),
        "git-receive-pack" => Some(GitService::ReceivePack),
        _ => None,
    }
}

/// Encode one pkt-line.
pub fn pkt_line(payload: &str) -> String {
    format!("{:04x}{payload}", payload.len() + 4)
}

pub struct GitProxy {
    addr: SocketAddr,
    cancel: CancellationToken,
}

impl GitProxy {
    /// Bind `127.0.0.1:<port>` (0 = ephemeral) and serve until `shutdown`.
    pub async fn start(
        transport: Arc<dyn GitTransport>,
        port: u16,
        shutdown: CancellationToken,
    ) -> anyhow::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        let addr = listener.local_addr()?;
        let app = Router::new()
            .route("/git/{project}/info/refs", get(info_refs))
            .route("/git/{project}/{service}", post(rpc))
            .with_state(transport);
        let cancel = shutdown.child_token();
        let c = cancel.clone();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app)
                .with_graceful_shutdown(async move { c.cancelled().await })
                .await
            {
                tracing::error!(error = %e, "git proxy stopped");
            }
        });
        tracing::info!(%addr, "git proxy listening");
        Ok(Self { addr, cancel })
    }

    /// The port it listens on (127.0.0.1).
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// URL for the `turnout` remote of `project`.
    pub fn url(&self, project: ProjectId) -> String {
        format!("http://{}/git/{project}", self.addr)
    }
}

impl Drop for GitProxy {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(serde::Deserialize)]
struct InfoRefsQuery {
    service: String,
}

fn err(status: StatusCode, msg: impl std::fmt::Display) -> Response {
    tracing::warn!(%status, error = %msg, "git proxy error");
    (status, msg.to_string()).into_response()
}

fn no_cache(resp: &mut Response) {
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
}

async fn info_refs(
    State(t): State<Arc<dyn GitTransport>>,
    Path(project): Path<String>,
    Query(q): Query<InfoRefsQuery>,
) -> Response {
    let Ok(project) = project.parse::<ProjectId>() else {
        return err(StatusCode::NOT_FOUND, "unknown project");
    };
    let Some(service) = parse_service(&q.service) else {
        return err(StatusCode::FORBIDDEN, "unsupported service");
    };
    let (mut w, r) = match t.open(project, service, true).await {
        Ok(x) => x,
        Err(e) => return err(StatusCode::BAD_GATEWAY, e),
    };
    let _ = w.shutdown().await;
    let prefix = format!("{}0000", pkt_line(&format!("# service={}\n", q.service)));
    let stream =
        futures::stream::once(async move { Ok::<_, std::io::Error>(bytes::Bytes::from(prefix)) })
            .chain(ReaderStream::new(r));
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        format!("application/x-{}-advertisement", q.service)
            .parse()
            .unwrap(),
    );
    no_cache(&mut resp);
    resp
}

async fn rpc(
    State(t): State<Arc<dyn GitTransport>>,
    Path((project, service_s)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Ok(project) = project.parse::<ProjectId>() else {
        return err(StatusCode::NOT_FOUND, "unknown project");
    };
    let Some(service) = parse_service(&service_s) else {
        return err(StatusCode::NOT_FOUND, "unsupported service");
    };
    let gzip = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("gzip") || v.eq_ignore_ascii_case("x-gzip"));
    let (w, r) = match t.open(project, service, false).await {
        Ok(x) => x,
        Err(e) => return err(StatusCode::BAD_GATEWAY, e),
    };
    let reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
    tokio::spawn(async move {
        if let Err(e) = pipe_body(reader, w, gzip).await {
            tracing::warn!(error = %e, "git request body pipe failed");
        }
    });
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(r)));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        format!("application/x-{service_s}-result").parse().unwrap(),
    );
    no_cache(&mut resp);
    resp
}

/// Copy the request body into the git stream, inflating gzip bodies, then finish it.
pub async fn pipe_body<R>(mut body: R, mut w: BoxWrite, gzip: bool) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send,
{
    if gzip {
        let mut child = tokio::process::Command::new("gzip")
            .arg("-dc")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        let mut stdout = child.stdout.take().expect("piped");
        let feed = async {
            let r = tokio::io::copy(&mut body, &mut stdin).await;
            drop(stdin);
            r
        };
        let (a, b) = tokio::join!(feed, tokio::io::copy(&mut stdout, &mut w));
        a?;
        b?;
        anyhow::ensure!(child.wait().await?.success(), "gzip -dc failed");
    } else {
        tokio::io::copy(&mut body, &mut w).await?;
    }
    w.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::git::git;
    use crate::runner::workspace::tests::init_repo;
    use std::path::PathBuf;

    /// Stand-in for the Hub: runs `git <service> --stateless-rpc` on a local bare repo.
    struct LocalGit {
        bare: PathBuf,
    }

    #[async_trait::async_trait]
    impl GitTransport for LocalGit {
        async fn open(
            &self,
            _project: ProjectId,
            service: GitService,
            advertise_refs: bool,
        ) -> anyhow::Result<(BoxWrite, BoxRead)> {
            let mut cmd = tokio::process::Command::new("git");
            cmd.arg(service.as_str().trim_start_matches("git-"))
                .arg("--stateless-rpc");
            if advertise_refs {
                cmd.arg("--advertise-refs");
            }
            cmd.arg(&self.bare)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(false);
            let mut child = cmd.spawn()?;
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            Ok((Box::new(stdin), Box::new(stdout)))
        }
    }

    #[test]
    fn pkt_lines() {
        assert_eq!(
            pkt_line("# service=git-upload-pack\n"),
            "001e# service=git-upload-pack\n"
        );
    }

    #[tokio::test]
    async fn clone_and_push_through_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin).await;
        let bare = tmp.path().join("hub.git");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                origin.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        )
        .await
        .unwrap();

        let shutdown = CancellationToken::new();
        let proxy = GitProxy::start(
            Arc::new(LocalGit { bare: bare.clone() }),
            0,
            shutdown.clone(),
        )
        .await
        .unwrap();
        let pid = ProjectId::new();
        let url = proxy.url(pid);

        let work = tmp.path().join("work");
        git(tmp.path(), &["clone", "-q", &url, work.to_str().unwrap()])
            .await
            .unwrap();
        assert!(work.join("README.md").exists());

        git(&work, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        git(&work, &["config", "user.name", "t"]).await.unwrap();
        // Enough content that git gzips the negotiation on the next fetch is not
        // guaranteed; push exercises receive-pack.
        tokio::fs::write(work.join("new.txt"), "x".repeat(4096))
            .await
            .unwrap();
        git(&work, &["add", "."]).await.unwrap();
        git(
            &work,
            &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "c2"],
        )
        .await
        .unwrap();
        git(&work, &["push", "-q", "origin", "HEAD:refs/heads/feat"])
            .await
            .unwrap();
        let head = git(&work, &["rev-parse", "HEAD"]).await.unwrap();
        assert_eq!(
            git(&bare, &["rev-parse", "refs/heads/feat"]).await.unwrap(),
            head
        );

        git(&work, &["fetch", "-q", "origin"]).await.unwrap();
        shutdown.cancel();
    }

    #[tokio::test]
    async fn gzip_bodies_are_inflated() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("raw");
        std::fs::write(&raw, b"0032want 0123456789012345678901234567890123456789\n").unwrap();
        let gz = std::process::Command::new("gzip")
            .arg("-c")
            .arg(&raw)
            .output()
            .unwrap()
            .stdout;
        let (w, mut r) = tokio::io::duplex(1 << 16);
        pipe_body(std::io::Cursor::new(gz), Box::new(w), true)
            .await
            .unwrap();
        let mut out = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut r, &mut out)
            .await
            .unwrap();
        assert_eq!(out, std::fs::read(&raw).unwrap());
    }
}
