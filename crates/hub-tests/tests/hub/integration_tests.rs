//! W3 integration tests: in-process iroh Hub transport + mock `DaemonHandler` + fake
//! daemon client over real iroh QUIC (loopback, no relays).
//!
//! Covers: Hello/Welcome + Rejected handshakes, daemon->hub and hub->daemon RPC
//! roundtrips, ordered events, disconnect lifecycle, CAS BlobPut/BlobGet/MissingBlobs,
//! git stateless-rpc over iroh, and the HTTP preview reverse proxy over a `Tcp` stream.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_hub::{
    config::HubConfig,
    db,
    git::RepoStore,
    state::{AppState, DaemonHandler},
    transport::{self, NodeRegistry},
};
use turnout_protocol::{
    PROTOCOL_VERSION,
    cas::BlobHash,
    framing::{read_frame, write_frame},
    ids::{BlockId, NodeId, ProjectId, TerminalId},
    model::{IsolationTier, Node, NodeCapabilities, NodeStatus},
    rpc::{
        ALPN, BlobAck, DaemonEvent, DaemonRequest, DaemonResponse, DaemonToHub, GitService, Hello,
        HubRequest, HubResponse, HubToDaemon, RpcResult, StreamHeader, Welcome, rpc_error_codes,
    },
};

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct MockHandler {
    node_id: NodeId,
    connected: Mutex<Vec<(String, String)>>,
    disconnected: Mutex<Vec<NodeId>>,
    events: Mutex<Vec<DaemonEvent>>,
}

#[async_trait::async_trait]
impl DaemonHandler for MockHandler {
    async fn node_connected(&self, hello: Hello, endpoint_id: String) -> Result<Welcome, String> {
        if hello.join_token.as_deref() == Some("bad") {
            return Err("invalid join token".into());
        }
        self.connected
            .lock()
            .unwrap()
            .push((hello.name, endpoint_id));
        Ok(Welcome {
            node_id: self.node_id,
            parent_node_id: None,
            hub_version: "test".into(),
            forward_targets: Vec::new(),
            sync_mode: Default::default(),
        })
    }
    async fn node_disconnected(&self, node_id: NodeId) {
        self.disconnected.lock().unwrap().push(node_id);
    }
    async fn on_event(&self, _node_id: NodeId, event: DaemonEvent) {
        // Slow handler to prove ordering is preserved.
        tokio::time::sleep(Duration::from_millis(5)).await;
        self.events.lock().unwrap().push(event);
    }
    async fn on_request(&self, _node_id: NodeId, request: DaemonRequest) -> RpcResult<HubResponse> {
        match request {
            DaemonRequest::LatestCasSnapshot { .. } => Ok(HubResponse::CasSnapshot(None)),
            _ => Ok(HubResponse::Ack),
        }
    }
}

struct Hub {
    state: AppState,
    admin_id: turnout_protocol::ids::UserId,
    handler: Arc<MockHandler>,
    endpoint: iroh::Endpoint,
    _tmp: tempfile::TempDir,
}

async fn local_endpoint(alpns: Vec<Vec<u8>>) -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(alpns)
        .transport_config(transport::transport_config())
        .bind()
        .await
        .expect("bind endpoint")
}

async fn start_hub() -> Hub {
    let tmp = tempfile::tempdir().unwrap();
    let endpoint = local_endpoint(vec![ALPN.to_vec()]).await;
    let mut config = HubConfig::for_test(tmp.path().to_path_buf());
    config.api_token = Some("preview-test-token".into());
    config.secret_key = "00".repeat(32);
    let db = turnout_hub::db::test_pool().await;
    let admin_id = turnout_hub::auth::ensure_bootstrap_admin(&db, &config)
        .await
        .unwrap()
        .unwrap();
    let state = AppState::new(
        Arc::new(config),
        db,
        tokio::sync::broadcast::channel(64).0,
        NodeRegistry::new(endpoint.id().to_string()),
        RepoStore::new(tmp.path().join("repos")),
        turnout_cas::BlobStore::open(tmp.path().join("vault"))
            .await
            .unwrap(),
        turnout_hub::dashboards::Dashboards::new(tmp.path().join("dashboards")),
    );
    let handler = Arc::new(MockHandler {
        node_id: NodeId::new(),
        ..Default::default()
    });
    tokio::spawn(transport::serve(
        state.clone(),
        endpoint.clone(),
        handler.clone() as Arc<dyn DaemonHandler>,
    ));
    Hub {
        state,
        admin_id,
        handler,
        endpoint,
        _tmp: tmp,
    }
}

struct FakeDaemon {
    endpoint: iroh::Endpoint,
    conn: iroh::endpoint::Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
}

fn hello(join_token: Option<&str>) -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        daemon_version: "0.0.0-test".into(),
        node_id: None,
        join_token: join_token.map(str::to_owned),
        name: "fake-daemon".into(),
        isolation_tier: IsolationTier::Host,
        capabilities: NodeCapabilities::default(),
        git_name: None,
        git_email: None,
    }
}

/// Dial the hub, open the control stream and send `Hello`; returns the first reply.
async fn dial(hub: &Hub, join_token: Option<&str>) -> (FakeDaemon, HubToDaemon) {
    let endpoint = local_endpoint(vec![]).await;
    let conn = tokio::time::timeout(
        Duration::from_secs(10),
        endpoint.connect(hub.endpoint.addr(), ALPN),
    )
    .await
    .expect("connect timeout")
    .expect("connect");
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &StreamHeader::Control)
        .await
        .unwrap();
    write_frame(&mut send, &DaemonToHub::Hello(hello(join_token)))
        .await
        .unwrap();
    let reply: HubToDaemon = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut recv))
        .await
        .expect("welcome timeout")
        .unwrap();
    (
        FakeDaemon {
            endpoint,
            conn,
            send,
            recv,
        },
        reply,
    )
}

async fn eventually<F: Fn() -> bool>(f: F) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not reached");
}

fn blob_hash(b: &[u8]) -> BlobHash {
    turnout_cas::hash_bytes(b)
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn handshake_rpc_roundtrip_events_and_disconnect() {
    let hub = start_hub().await;
    let node_id = hub.handler.node_id;
    let (mut d, reply) = dial(&hub, Some("good")).await;
    let HubToDaemon::Welcome(w) = reply else {
        panic!("expected welcome, got {reply:?}")
    };
    assert_eq!(w.node_id, node_id);
    {
        let c = hub.handler.connected.lock().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].0, "fake-daemon");
        assert_eq!(
            c[0].1,
            d.endpoint.id().to_string(),
            "endpoint id passed to handler"
        );
    }
    let nodes = hub.state.nodes.clone();
    for _ in 0..100 {
        if nodes.is_online(node_id).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(nodes.is_online(node_id).await);
    assert_eq!(
        nodes.endpoint_id_of(node_id).await,
        Some(d.endpoint.id().to_string())
    );

    // Daemon -> Hub request (handler) + MissingBlobs (answered by transport from vault).
    let pid = ProjectId::new();
    write_frame(
        &mut d.send,
        &DaemonToHub::Request {
            req_id: 41,
            body: DaemonRequest::LatestCasSnapshot {
                project_id: pid,
                branch: "main".into(),
            },
        },
    )
    .await
    .unwrap();
    let present = b"already in vault";
    let present_hash = blob_hash(present);
    transport::vault::put_stream(
        &hub.state.vault,
        &present_hash,
        present.len() as u64,
        &present[..],
    )
    .await
    .unwrap();
    let absent_hash = blob_hash(b"nope");
    write_frame(
        &mut d.send,
        &DaemonToHub::Request {
            req_id: 42,
            body: DaemonRequest::MissingBlobs {
                hashes: vec![present_hash.clone(), absent_hash.clone()],
            },
        },
    )
    .await
    .unwrap();
    let mut got = std::collections::HashMap::new();
    for _ in 0..2 {
        match read_frame::<_, HubToDaemon>(&mut d.recv).await.unwrap() {
            HubToDaemon::Response { req_id, result } => {
                got.insert(req_id, result);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(got[&41], Ok(HubResponse::CasSnapshot(None)));
    assert_eq!(got[&42], Ok(HubResponse::MissingBlobs(vec![absent_hash])));

    // Ordered events.
    let blocks: Vec<BlockId> = (0..5).map(|_| BlockId::new()).collect();
    for b in &blocks {
        write_frame(
            &mut d.send,
            &DaemonToHub::Notify(DaemonEvent::Heartbeat {
                active_blocks: vec![*b],
            }),
        )
        .await
        .unwrap();
    }
    let h = hub.handler.clone();
    eventually(|| h.events.lock().unwrap().len() == 5).await;
    let seen: Vec<BlockId> = hub
        .handler
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|e| match e {
            DaemonEvent::Heartbeat { active_blocks } => active_blocks[0],
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(seen, blocks);

    // Hub -> Daemon request roundtrip (fake daemon answers in a task).
    let mut d_send = d.send;
    let mut d_recv = d.recv;
    let responder = tokio::spawn(async move {
        loop {
            match read_frame::<_, HubToDaemon>(&mut d_recv).await {
                Ok(HubToDaemon::Request { req_id, body }) => {
                    let result = match body {
                        HubRequest::Snapshot { .. } => Ok(DaemonResponse::Snapshotted { seq: 7 }),
                        HubRequest::CancelBlock { .. } => Err(turnout_protocol::rpc::RpcError {
                            code: rpc_error_codes::NOT_FOUND.into(),
                            message: "no such block".into(),
                        }),
                        // Never answered -> exercises timeout.
                        HubRequest::PtyResize { .. } => continue,
                        _ => Ok(DaemonResponse::Ack),
                    };
                    write_frame(&mut d_send, &DaemonToHub::Response { req_id, result })
                        .await
                        .unwrap();
                }
                Ok(other) => panic!("unexpected {other:?}"),
                Err(_) => break,
            }
        }
    });
    let r = nodes
        .request(
            node_id,
            HubRequest::Snapshot {
                project_id: pid,
                branch: "main".into(),
            },
        )
        .await;
    assert_eq!(r, Ok(DaemonResponse::Snapshotted { seq: 7 }));
    // Concurrent requests are correlated by req_id.
    let (a, b) = tokio::join!(
        nodes.request(
            node_id,
            HubRequest::CancelBlock {
                block_id: BlockId::new()
            }
        ),
        nodes.request(
            node_id,
            HubRequest::Snapshot {
                project_id: pid,
                branch: "x".into()
            }
        ),
    );
    assert_eq!(a.unwrap_err().code, rpc_error_codes::NOT_FOUND);
    assert_eq!(b, Ok(DaemonResponse::Snapshotted { seq: 7 }));
    let t = nodes
        .request_with_timeout(
            node_id,
            HubRequest::PtyResize {
                terminal_id: TerminalId::new(),
                cols: 1,
                rows: 1,
            },
            Duration::from_millis(200),
        )
        .await;
    assert_eq!(t.unwrap_err().code, rpc_error_codes::TIMEOUT);
    // Unknown node.
    let off = nodes
        .request(
            NodeId::new(),
            HubRequest::CancelBlock {
                block_id: BlockId::new(),
            },
        )
        .await;
    assert_eq!(off.unwrap_err().code, rpc_error_codes::NODE_OFFLINE);

    // Disconnect -> handler notified, registry cleared.
    d.conn.close(0u32.into(), b"bye");
    let h = hub.handler.clone();
    eventually(|| h.disconnected.lock().unwrap().as_slice() == [node_id]).await;
    assert!(!nodes.is_online(node_id).await);
    let _ = responder.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_handshake() {
    let hub = start_hub().await;
    let (d, reply) = dial(&hub, Some("bad")).await;
    assert_eq!(
        reply,
        HubToDaemon::Rejected {
            reason: "invalid join token".into()
        }
    );
    // Hub closes the connection.
    tokio::time::timeout(Duration::from_secs(5), d.conn.closed())
        .await
        .expect("connection closed by hub");
    assert!(hub.state.nodes.online_nodes().await.is_empty());
    assert!(hub.handler.disconnected.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn blob_put_get_end_to_end() {
    let hub = start_hub().await;
    let (d, reply) = dial(&hub, None).await;
    assert!(matches!(reply, HubToDaemon::Welcome(_)));

    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let hash = blob_hash(&data);

    // Put.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::BlobPut {
            hash: hash.clone(),
            size: data.len() as u64,
        },
    )
    .await
    .unwrap();
    s.write_all(&data).await.unwrap();
    s.finish().unwrap();
    let ack: BlobAck = read_frame(&mut r).await.unwrap();
    assert_eq!(
        ack,
        BlobAck {
            ok: true,
            size: data.len() as u64,
            error: None
        }
    );
    assert!(transport::vault::has(&hub.state.vault, &hash).await);

    // Get.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(&mut s, &StreamHeader::BlobGet { hash: hash.clone() })
        .await
        .unwrap();
    s.finish().unwrap();
    let ack: BlobAck = read_frame(&mut r).await.unwrap();
    assert!(ack.ok);
    assert_eq!(ack.size, data.len() as u64);
    let mut back = Vec::new();
    AsyncReadExt::read_to_end(&mut r, &mut back).await.unwrap();
    assert_eq!(back, data);

    // Corrupt upload (bytes don't match hash) is rejected and not stored.
    let wrong = blob_hash(b"something else");
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::BlobPut {
            hash: wrong.clone(),
            size: 4,
        },
    )
    .await
    .unwrap();
    s.write_all(b"abcd").await.unwrap();
    s.finish().unwrap();
    let ack: BlobAck = read_frame(&mut r).await.unwrap();
    assert!(!ack.ok);
    assert!(ack.error.unwrap().contains("hash mismatch"));
    assert!(!transport::vault::has(&hub.state.vault, &wrong).await);

    // Get of a missing blob.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(&mut s, &StreamHeader::BlobGet { hash: wrong })
        .await
        .unwrap();
    s.finish().unwrap();
    let ack: BlobAck = read_frame(&mut r).await.unwrap();
    assert!(!ack.ok);
}

async fn sh(dir: &std::path::Path, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn pkt(s: &str) -> Vec<u8> {
    format!("{:04x}{s}", s.len() + 4).into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn git_stateless_rpc_over_iroh() {
    let hub = start_hub().await;
    let tmp = tempfile::tempdir().unwrap();
    let pid = ProjectId::new();
    hub.state.repos.init_bare(pid, None).await.unwrap();
    // Seed the bare repo with one commit.
    let work = tmp.path().join("w");
    tokio::fs::create_dir_all(&work).await.unwrap();
    sh(&work, &["init", "-q", "-b", "main"]).await;
    tokio::fs::write(work.join("f.txt"), "hi").await.unwrap();
    sh(&work, &["add", "."]).await;
    sh(&work, &["commit", "-q", "-m", "init"]).await;
    let sha = sh(&work, &["rev-parse", "HEAD"]).await;
    let bare = hub.state.repos.bare_path(pid);
    sh(&work, &["push", "-q", bare.to_str().unwrap(), "main"]).await;
    sqlx::query("INSERT INTO projects (id, owner_user_id, name, bare_repo_path, default_branch, created_at) VALUES (?, ?, 'git-test', ?, 'main', 0)")
        .bind(pid.to_string())
        .bind(hub.admin_id.to_string())
        .bind(bare.display().to_string())
        .execute(&hub.state.db)
        .await
        .unwrap();

    let (d, reply) = dial(&hub, None).await;
    let HubToDaemon::Welcome(welcome) = reply else {
        panic!("unexpected {reply:?}")
    };
    let mut node = Node {
        id: welcome.node_id,
        parent_node_id: None,
        name: "laptop".into(),
        endpoint_id: None,
        isolation_tier: IsolationTier::Host,
        capabilities: NodeCapabilities::default(),
        sandbox_backend: None,
        provider_instance: None,
        project_id: None,
        status: NodeStatus::Online,
        last_seen_at: 0,
    };
    db::nodes::upsert(&hub.state.db, Some(hub.admin_id), &node)
        .await
        .unwrap();

    // Advertise refs.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::Git {
            project_id: pid,
            service: GitService::UploadPack,
            advertise_refs: true,
        },
    )
    .await
    .unwrap();
    s.finish().unwrap();
    let mut adv = Vec::new();
    AsyncReadExt::read_to_end(&mut r, &mut adv).await.unwrap();
    let adv = String::from_utf8_lossy(&adv);
    assert!(adv.contains(&format!("{sha} refs/heads/main")), "{adv}");

    // upload-pack: want <sha>, done -> NAK + packfile.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::Git {
            project_id: pid,
            service: GitService::UploadPack,
            advertise_refs: false,
        },
    )
    .await
    .unwrap();
    let mut body = pkt(&format!("want {sha}\n"));
    body.extend_from_slice(b"0000");
    body.extend_from_slice(&pkt("done\n"));
    s.write_all(&body).await.unwrap();
    s.finish().unwrap();
    let mut resp = Vec::new();
    AsyncReadExt::read_to_end(&mut r, &mut resp).await.unwrap();
    assert!(
        resp.starts_with(b"0008NAK\n"),
        "{:?}",
        String::from_utf8_lossy(&resp[..resp.len().min(64)])
    );
    assert!(
        resp.windows(4).any(|w| w == b"PACK"),
        "packfile in response"
    );

    // Unknown project -> stream reset.
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::Git {
            project_id: ProjectId::new(),
            service: GitService::UploadPack,
            advertise_refs: true,
        },
    )
    .await
    .unwrap();
    s.finish().unwrap();
    let mut buf = Vec::new();
    assert!(AsyncReadExt::read_to_end(&mut r, &mut buf).await.is_err() || buf.is_empty());

    // A sandbox without a chat in the project can't read it.
    node.isolation_tier = IsolationTier::Sandboxed;
    db::nodes::upsert(&hub.state.db, Some(hub.admin_id), &node)
        .await
        .unwrap();
    let (mut s, mut r) = d.conn.open_bi().await.unwrap();
    write_frame(
        &mut s,
        &StreamHeader::Git {
            project_id: pid,
            service: GitService::UploadPack,
            advertise_refs: true,
        },
    )
    .await
    .unwrap();
    s.finish().unwrap();
    let mut buf = Vec::new();
    assert!(AsyncReadExt::read_to_end(&mut r, &mut buf).await.is_err() || buf.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn preview_reverse_proxy_over_tcp_stream() {
    let hub = start_hub().await;
    let node_id = hub.handler.node_id;
    let (d, _) = dial(&hub, None).await;

    // DB rows: project "My Proj", node, workspace on branch feat/x chat.
    let pid = ProjectId::new();
    let db = &hub.state.db;
    sqlx::query("INSERT INTO projects (id, owner_user_id, name, bare_repo_path, default_branch, created_at) VALUES (?, ?, 'My Proj', '/x', 'main', 0)")
        .bind(pid.to_string()).bind(hub.admin_id.to_string()).execute(db).await.unwrap();
    sqlx::query("INSERT INTO nodes (id, owner_user_id, name, isolation_tier, capabilities_json, status, last_seen_at) VALUES (?, ?, 'n', 'host', '{}', 'online', 0)")
        .bind(node_id.to_string()).bind(hub.admin_id.to_string()).execute(db).await.unwrap();
    let chat = turnout_protocol::ids::BlockId::new();
    sqlx::query("INSERT INTO blocks (id, project_id, branch, title, status, harness, permission_mode, target_node_id, created_at, updated_at) VALUES (?, ?, 'feat/x', 't', 'running', 'claude_code', 'auto', ?, 0, 0)")
        .bind(chat.to_string()).bind(pid.to_string()).bind(node_id.to_string()).execute(db).await.unwrap();
    // The node reports the chat's block (20000..=20009), nothing open yet: the preview goes to its start.
    hub.state.ports.set(
        chat,
        node_id,
        Some(turnout_protocol::ports::ChatPorts {
            start: 20000,
            end: 20009,
            open: vec![],
        }),
    );

    // Fake daemon: accept the hub-opened Tcp stream and answer like a dev server.
    let conn = d.conn.clone();
    let server = tokio::spawn(async move {
        let (mut s, mut r) = conn.accept_bi().await.unwrap();
        let header: StreamHeader = read_frame(&mut r).await.unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = AsyncReadExt::read(&mut r, &mut buf).await.unwrap();
            req.extend_from_slice(&buf[..n]);
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nhello \r\n7\r\npreview\r\n0\r\n\r\n")
            .await
            .unwrap();
        s.finish().unwrap();
        let _ = s.stopped().await;
        (header, String::from_utf8(req).unwrap())
    });

    let app = axum::Router::new()
        .merge(turnout_hub::proxy::preview_routes())
        .with_state(hub.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Unauthenticated preview requests are blocked with 401 (HTML sign-in page for browsers).
    let unauth = turnout_hub::tls::http()
        .build()
        .unwrap()
        .get(format!("http://{addr}/index.html"))
        .header("Host", "feat-x.my-proj.turnout.local")
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    assert!(unauth.text().await.unwrap().contains("Sign in required"));

    // `?token=` on a GET bootstraps an HttpOnly cookie and strips the token from the URL.
    let no_redir = turnout_hub::tls::http()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let boot = no_redir
        .get(format!(
            "http://{addr}/index.html?q=1&token=preview-test-token"
        ))
        .header("Host", "feat-x.my-proj.turnout.local")
        .header("X-Forwarded-Proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(boot.status(), 302);
    assert_eq!(boot.headers()["location"], "/index.html?q=1");
    let set_cookie = boot.headers()["set-cookie"].to_str().unwrap();
    assert!(set_cookie.contains("turnout_session=preview-test-token"));
    assert!(set_cookie.contains("; Secure"));

    // Authenticated request proxies through, preserves X-Forwarded-Proto: https, and strips
    // Turnout's session cookie so the previewed app cannot read it.
    let resp = turnout_hub::tls::http()
        .build()
        .unwrap()
        .get(format!("http://{addr}/index.html?q=1"))
        .header("Host", "feat-x.my-proj.turnout.local")
        .header("X-Forwarded-Proto", "https")
        .header(
            "Cookie",
            "turnout_session=preview-test-token; app_pref=dark",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/plain");
    assert_eq!(resp.text().await.unwrap(), "hello preview");

    let (header, req) = server.await.unwrap();
    assert_eq!(
        header,
        StreamHeader::Tcp {
            project_id: pid,
            branch: "feat/x".into(),
            port: 20000,
        }
    );
    assert!(
        req.starts_with("GET /index.html?q=1 HTTP/1.1\r\nHost: 127.0.0.1:20000\r\n"),
        "{req}"
    );
    assert!(req.contains("X-Forwarded-Host: feat-x.my-proj.turnout.local"));
    assert!(req.contains("X-Forwarded-Proto: https"), "{req}");
    assert!(req.contains("cookie: app_pref=dark"), "{req}");
    assert!(
        !req.contains("turnout_session"),
        "must strip Hub session cookie: {req}"
    );

    // Live reload: a WebSocket upgrade is spliced through, under the zero-config domain too.
    let conn = d.conn.clone();
    let server = tokio::spawn(async move {
        let (mut s, mut r) = conn.accept_bi().await.unwrap();
        let _: StreamHeader = read_frame(&mut r).await.unwrap();
        let mut req = Vec::new();
        while !req.ends_with(b"\r\n\r\n") {
            req.push(AsyncReadExt::read_u8(&mut r).await.unwrap());
        }
        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: abc\r\n\r\nhi")
            .await
            .unwrap();
        let mut got = [0u8; 4];
        AsyncReadExt::read_exact(&mut r, &mut got).await.unwrap();
        s.write_all(&got).await.unwrap();
        s.finish().unwrap();
        let _ = s.stopped().await;
        String::from_utf8(req).unwrap()
    });
    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    AsyncWriteExt::write_all(
        &mut sock,
        b"GET /hmr HTTP/1.1\r\nHost: feat-x.my-proj.localhost:7878\r\nCookie: turnout_session=preview-test-token\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: k\r\nSec-WebSocket-Version: 13\r\n\r\n",
    )
    .await
    .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(sock.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 101"), "{head}");
    assert!(head.contains("sec-websocket-accept: abc"), "{head}");
    AsyncWriteExt::write_all(&mut sock, b"ping").await.unwrap();
    let mut echoed = [0u8; 6];
    sock.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"hiping");
    let req = server.await.unwrap();
    assert!(
        req.contains("Connection: Upgrade\r\nUpgrade: websocket\r\n"),
        "{req}"
    );
    assert!(req.contains("sec-websocket-key: k"), "{req}");

    // Nothing listening: the tunnel closes without a response. People get a page saying so.
    let conn = d.conn.clone();
    tokio::spawn(async move {
        let (mut s, mut r) = conn.accept_bi().await.unwrap();
        let _: StreamHeader = read_frame(&mut r).await.unwrap();
        s.finish().unwrap();
        let _ = s.stopped().await;
    });
    let resp = turnout_hub::tls::http()
        .build()
        .unwrap()
        .get(format!("http://{addr}/"))
        .header("Host", "feat-x.my-proj.localhost")
        .header("Cookie", "turnout_session=preview-test-token")
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    assert!(resp.text().await.unwrap().contains("port 20000 in feat/x"));

    // Unknown branch -> 404; non-preview host without web_dist -> 404.
    let resp = turnout_hub::tls::http()
        .build()
        .unwrap()
        .get(format!("http://{addr}/"))
        .header("Host", "nope.my-proj.turnout.local")
        .header("Cookie", "turnout_session=preview-test-token")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let resp = reqwest::get(format!("http://{addr}/")).await.unwrap();
    assert_eq!(resp.status(), 404);
}

/// Hub -> node streams beyond iroh's default limit of 100 open at once (PTYs, preview
/// connections, forwards), and the path the Hub reports for the node.
#[tokio::test(flavor = "multi_thread")]
async fn many_streams_and_the_path_of_a_node() {
    assert_eq!(turnout_daemon::link::MAX_STREAMS, transport::MAX_STREAMS);
    let hub = start_hub().await;
    let node_id = hub.handler.node_id;
    let (d, reply) = dial(&hub, Some("good")).await;
    assert!(matches!(reply, HubToDaemon::Welcome(_)));
    let nodes = hub.state.nodes.clone();
    for _ in 0..100 {
        if nodes.is_online(node_id).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let links = nodes.links().await;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].node_id, node_id);
    assert_eq!(links[0].path, turnout_protocol::link::LinkPath::Direct);

    // The node never accepts them: every one stays open.
    let mut held = Vec::new();
    for port in 0..300u16 {
        let s = tokio::time::timeout(
            Duration::from_secs(5),
            nodes.open_stream(
                node_id,
                StreamHeader::Tcp {
                    project_id: ProjectId::new(),
                    branch: "main".into(),
                    port,
                },
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("stream {port} waited for credit"))
        .unwrap();
        held.push(s);
    }
    drop(d);
}

/// Ports: only the node that owns a chat reports them, a disconnect clears them, tunnels reach
/// only reported or block ports, and `<port>-<branch>.<project>` hosts pick the port.
#[tokio::test(flavor = "multi_thread")]
async fn ports_gate_tunnels_and_previews() {
    use turnout_protocol::ports::{ChatPorts, OpenPort};
    let hub = start_hub().await;
    let node_id = hub.handler.node_id;
    let (d, _) = dial(&hub, None).await;
    let pid = ProjectId::new();
    let db = &hub.state.db;
    sqlx::query("INSERT INTO projects (id, owner_user_id, name, bare_repo_path, default_branch, created_at) VALUES (?, ?, 'My Proj', '/x', 'main', 0)")
        .bind(pid.to_string()).bind(hub.admin_id.to_string()).execute(db).await.unwrap();
    sqlx::query("INSERT INTO nodes (id, owner_user_id, name, isolation_tier, capabilities_json, status, last_seen_at) VALUES (?, ?, 'n', 'host', '{}', 'online', 0)")
        .bind(node_id.to_string()).bind(hub.admin_id.to_string()).execute(db).await.unwrap();
    let chat = turnout_protocol::ids::BlockId::new();
    sqlx::query("INSERT INTO blocks (id, project_id, branch, title, status, harness, permission_mode, target_node_id, created_at, updated_at) VALUES (?, ?, 'feat/x', 't', 'running', 'claude_code', 'auto', ?, 0, 0)")
        .bind(chat.to_string()).bind(pid.to_string()).bind(node_id.to_string()).execute(db).await.unwrap();
    let open = |port, web| OpenPort {
        port,
        addr: "127.0.0.1".into(),
        pid: 1,
        process: "node".into(),
        web,
        title: None,
        left_running: false,
        inner: None,
    };
    hub.state.ports.set(
        chat,
        node_id,
        Some(ChatPorts {
            start: 20000,
            end: 20009,
            open: vec![open(20012, true), open(5432, false)],
        }),
    );

    let authed_proxy = turnout_hub::proxy::api_routes().route_layer(
        axum::middleware::from_fn_with_state(hub.state.clone(), turnout_hub::auth::require_auth),
    );
    let app = axum::Router::new()
        .merge(authed_proxy)
        .merge(turnout_hub::proxy::preview_routes())
        .with_state(hub.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Previews: `<port>-feat-x` picks that port; the plain host the lowest open web port.
    let conn = d.conn.clone();
    let server = tokio::spawn(async move {
        let mut got = Vec::new();
        // The first stream is the allowed tunnel; hold it open.
        let (_held, mut r) = conn.accept_bi().await.unwrap();
        let _: StreamHeader = read_frame(&mut r).await.unwrap();
        for _ in 0..2 {
            let (mut s, mut r) = conn.accept_bi().await.unwrap();
            let h: StreamHeader = read_frame(&mut r).await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = AsyncReadExt::read(&mut r, &mut buf).await.unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
            s.finish().unwrap();
            let _ = s.stopped().await;
            got.push(h);
        }
        got
    });
    // BLOCK_TCP: a WebSocket upgrade to an unreported port is refused, a reported one switches.
    let upgrade = |port: u16| async move {
        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        AsyncWriteExt::write_all(
            &mut sock,
            format!("GET /blocks/{chat}/tcp/{port} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer preview-test-token\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut head = vec![0u8; 12];
        sock.read_exact(&mut head).await.unwrap();
        String::from_utf8(head).unwrap()
    };
    assert_eq!(upgrade(22).await, "HTTP/1.1 400");
    assert_eq!(upgrade(20500).await, "HTTP/1.1 400");
    assert_eq!(upgrade(5432).await, "HTTP/1.1 101");

    let get = |host: &'static str| async move {
        turnout_hub::tls::http()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .header("Host", host)
            .header("Cookie", "turnout_session=preview-test-token")
            .send()
            .await
            .unwrap()
    };
    let get = |h: &'static str| async move {
        let r = get(h).await;
        let st = r.status();
        let body = r.text().await.unwrap_or_default();
        eprintln!("{h}: {st} {body}");
        st
    };
    assert_eq!(get("20003-feat-x.my-proj.localhost:7878").await, 200);
    assert_eq!(get("feat-x.my-proj.localhost:7878").await, 200);
    // A port the chat does not report is not reachable.
    assert_ne!(get("22-feat-x.my-proj.localhost:7878").await, 200);
    let ports: Vec<u16> = server
        .await
        .unwrap()
        .into_iter()
        .map(|h| match h {
            StreamHeader::Tcp { port, .. } => port,
            h => panic!("{h:?}"),
        })
        .collect();
    assert_eq!(ports, [20003, 20012]);

    // Disconnect clears.
    assert_eq!(hub.state.ports.forget_node(node_id), vec![chat]);
    assert!(hub.state.ports.of(chat).is_none());
}
