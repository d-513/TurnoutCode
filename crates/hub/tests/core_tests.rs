//! W2 hub-core tests: auth, crypto, HTTP API, WebSocket, `DaemonHandler`, scheduler.
//! Everything runs against an in-memory SQLite pool and a recording [`MockDispatch`]
//! in place of the iroh `NodeRegistry`.

use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_hub::{
    api,
    config::HubConfig,
    crypto, db,
    git::RepoStore,
    scheduler::{Dispatch, NewBlock, Scheduler},
    state::{AppState, DaemonHandler},
    transport::NodeRegistry,
};
use turnout_protocol::{
    PROTOCOL_VERSION,
    api::{DependsOn, MoveChat},
    cas::{BlobHash, CasManifest},
    events::{LiveChunk, LivePart, ServerEvent},
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        Block, BlockKind, BlockStatus, Effort, GithubPr, HarnessKind, HarnessProfileSecret,
        IsolationTier, NodeCapabilities, NodeStatus, PermissionMode, PrState, ProviderCapability,
        ProviderKind, RunnerCapabilities, SessionEvent, SessionEventType, SessionPayload,
        Workspace, WorkspaceKind,
    },
    now_ms,
    rpc::{
        DaemonEvent, DaemonRequest, DaemonResponse, Hello, HubRequest, HubResponse, Json,
        ReconcileOutcome, RpcError, RpcResult, rpc_error_codes,
    },
};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

const STATIC_TOKEN: &str = "tok_static_test";
const ADMIN_PW: &str = "hunter2";

#[derive(Default)]
struct MockDispatch {
    sent: Mutex<Vec<(NodeId, HubRequest)>>,
    fail: Mutex<HashSet<NodeId>>,
    /// Runs when the next `HubRequest::Snapshot` arrives, like the node's sync would.
    on_snapshot: Mutex<Option<futures::future::BoxFuture<'static, ()>>>,
}

impl MockDispatch {
    fn take(&self) -> Vec<(NodeId, HubRequest)> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
    fn starts(&self) -> Vec<(NodeId, turnout_protocol::rpc::StartBlockSpec)> {
        self.take()
            .into_iter()
            .filter_map(|(n, r)| match r {
                HubRequest::StartBlock(s) => Some((n, s)),
                _ => None,
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl Dispatch for MockDispatch {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        let resp = match &req {
            HubRequest::Provision { .. } => DaemonResponse::Provisioned {
                provider_instance: "inst-1".into(),
            },
            HubRequest::Snapshot { .. } => DaemonResponse::Snapshotted { seq: 1 },
            _ => DaemonResponse::Ack,
        };
        let sync = match &req {
            HubRequest::Snapshot { .. } => self.on_snapshot.lock().unwrap().take(),
            _ => None,
        };
        self.sent.lock().unwrap().push((node_id, req));
        if let Some(sync) = sync {
            sync.await;
        }
        if self.fail.lock().unwrap().contains(&node_id) {
            return Err(RpcError {
                code: rpc_error_codes::INTERNAL.into(),
                message: "mock failure".into(),
            });
        }
        Ok(resp)
    }
}

struct H {
    state: AppState,
    sched: Arc<Scheduler>,
    mock: Arc<MockDispatch>,
    _dir: tempfile::TempDir,
}

async fn harness() -> H {
    let dir = tempfile::tempdir().unwrap();
    let config = HubConfig {
        http_addr: "127.0.0.1:0".into(),
        data_dir: dir.path().to_path_buf(),
        database_url: "sqlite::memory:".into(),
        admin_user: "admin".into(),
        admin_password: ADMIN_PW.into(),
        api_token: Some(STATIC_TOKEN.into()),
        secret_key: "ab".repeat(32),
        github_token: None,
        github_poll_secs: 45,
        web_dist: None,
        preview_domain: "turnout.local".into(),
        cors_origins: vec!["http://localhost:5173".into()],
        iroh_port: 0,
    };
    let (events, _) = tokio::sync::broadcast::channel(1024);
    let state = AppState {
        config: Arc::new(config),
        db: db::test_pool().await,
        events,
        nodes: NodeRegistry::new("hub-test-endpoint".into()),
        repos: RepoStore::new(dir.path().join("repos")),
        vault: turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        branches: Default::default(),
        live: Default::default(),
    };
    let mock = Arc::new(MockDispatch::default());
    let sched = Arc::new(Scheduler::with_dispatch(state.clone(), mock.clone()));
    H {
        state,
        sched,
        mock,
        _dir: dir,
    }
}

impl H {
    async fn serve(&self) -> Srv {
        let app = api::router_with(self.state.clone(), self.sched.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Srv {
            addr,
            http: reqwest::Client::new(),
        }
    }

    async fn project(&self) -> ProjectId {
        let p = turnout_protocol::model::Project {
            id: ProjectId::new(),
            name: "demo".into(),
            bare_repo_path: "/tmp/x.git".into(),
            origin_url: None,
            github_owner: None,
            github_repo: None,
            default_branch: "main".into(),
            created_at: now_ms(),
        };
        db::projects::insert(&self.state.db, &p).await.unwrap();
        p.id
    }

    async fn join(&self, name: &str, parent: Option<NodeId>, caps: NodeCapabilities) -> NodeId {
        let jt = self.sched.mint_join_token(name, parent).await.unwrap();
        let w = self
            .sched
            .node_connected(
                hello(name, None, Some(jt.token), caps),
                format!("ep-{name}"),
            )
            .await
            .unwrap();
        assert_eq!(w.node_id, jt.node_id);
        w.node_id
    }

    async fn runner(&self, name: &str) -> NodeId {
        self.join(name, None, runner_caps()).await
    }

    async fn block(&self, id: BlockId) -> Block {
        db::blocks::get(&self.state.db, id).await.unwrap().unwrap()
    }

    async fn new_block(&self, project: ProjectId, branch: &str, target: Option<NodeId>) -> Block {
        self.sched
            .create_block(nb(project, branch, target, vec![]))
            .await
            .unwrap()
    }

    async fn status(&self, node: NodeId, block: BlockId, status: BlockStatus) {
        self.sched
            .on_event(
                node,
                DaemonEvent::BlockStatus {
                    block_id: block,
                    status,
                    detail: None,
                },
            )
            .await;
    }

    async fn lease(&self, p: ProjectId, branch: &str) -> turnout_protocol::model::BranchLease {
        db::leases::get(&self.state.db, p, branch)
            .await
            .unwrap()
            .unwrap()
    }

    async fn put_blob(&self, bytes: &[u8]) -> BlobHash {
        self.state.vault.put_bytes(bytes).await.unwrap()
    }
}

fn nb(project: ProjectId, branch: &str, target: Option<NodeId>, deps: Vec<DependsOn>) -> NewBlock {
    NewBlock {
        project_id: project,
        title: format!("work on {branch}"),
        kind: BlockKind::Task,
        branch: branch.into(),
        parent_branch: None,
        harness: HarnessKind::ClaudeCode,
        permission_mode: None,
        effort: None,
        target_node_id: target,
        plan_mode: false,
        prompt: Some("do it".into()),
        depends_on: deps,
        submit: true,
    }
}

fn runner_caps() -> NodeCapabilities {
    NodeCapabilities {
        runner: Some(RunnerCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            harnesses: vec![HarnessKind::ClaudeCode, HarnessKind::Codex],
            git_version: Some("2.47".into()),
            gui: false,
        }),
        providers: vec![],
    }
}

fn provider_caps() -> NodeCapabilities {
    NodeCapabilities {
        runner: None,
        providers: vec![ProviderCapability {
            kind: ProviderKind::Incus,
            detail: None,
        }],
    }
}

fn hello(
    name: &str,
    node_id: Option<NodeId>,
    token: Option<String>,
    caps: NodeCapabilities,
) -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        daemon_version: "0.1.0".into(),
        node_id,
        join_token: token,
        name: name.into(),
        isolation_tier: IsolationTier::Host,
        capabilities: caps,
    }
}

fn manifest(branch: &str, files: &[(&str, &BlobHash)]) -> CasManifest {
    CasManifest {
        seq: 0,
        branch: branch.into(),
        base_commit: "a1b2c3".into(),
        files: files
            .iter()
            .map(|(p, h)| (p.to_string(), (*h).clone()))
            .collect(),
        deleted: vec![],
        env_files: Default::default(),
    }
}

struct Srv {
    addr: SocketAddr,
    http: reqwest::Client,
}

impl Srv {
    fn url(&self, path: &str) -> String {
        format!("http://{}/api/v1{path}", self.addr)
    }
    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .get(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .post(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn delete(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .delete(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .patch(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
}

// ---------------------------------------------------------------------------
// Minimal WebSocket client (server frames are unmasked)
// ---------------------------------------------------------------------------

async fn ws_connect(addr: SocketAddr, path: &str) -> Result<tokio::net::TcpStream, String> {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).await.unwrap();
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head).to_string();
    if head.starts_with("HTTP/1.1 101") {
        Ok(s)
    } else {
        Err(head)
    }
}

async fn ws_next(s: &mut tokio::net::TcpStream) -> Value {
    loop {
        let mut h = [0u8; 2];
        s.read_exact(&mut h).await.unwrap();
        let op = h[0] & 0x0f;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            len = s.read_u16().await.unwrap() as u64;
        } else if len == 127 {
            len = s.read_u64().await.unwrap();
        }
        let mut payload = vec![0u8; len as usize];
        s.read_exact(&mut payload).await.unwrap();
        if op == 1 {
            return serde_json::from_slice(&payload).unwrap();
        }
    }
}

async fn ws_next_of(s: &mut tokio::net::TcpStream, ty: &str) -> Value {
    let fut = async {
        loop {
            let v = ws_next(s).await;
            if v["type"] == ty {
                return v;
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .expect("ws event timeout")
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn health_is_public_and_routes_require_auth() {
    let h = harness().await;
    let srv = h.serve().await;
    let r = srv.http.get(srv.url("/health")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["endpoint_id"], "hub-test-endpoint");

    let r = srv.http.get(srv.url("/projects")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], "unauthorized");

    let r = srv
        .http
        .get(srv.url("/projects"))
        .bearer_auth("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let (st, v) = srv.get("/projects").await;
    assert_eq!(st, 200);
    assert_eq!(v, json!([]));
}

#[tokio::test]
async fn login_sessions_cookie_and_query_token() {
    let h = harness().await;
    let srv = h.serve().await;
    let bad = srv
        .http
        .post(srv.url("/auth/login"))
        .json(&json!({"username": "admin", "password": "wrong"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);
    let bad_user = srv
        .http
        .post(srv.url("/auth/login"))
        .json(&json!({"username": "root", "password": ADMIN_PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_user.status(), 401);

    let ok = srv
        .http
        .post(srv.url("/auth/login"))
        .json(&json!({"username": "admin", "password": ADMIN_PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let cookie = ok.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.starts_with("turnout_session=ts_") && cookie.contains("HttpOnly"));
    let v: Value = ok.json().await.unwrap();
    let token = v["token"].as_str().unwrap().to_owned();
    assert!(v["expires_at"].as_i64().unwrap() > now_ms());

    // bearer
    let r = srv
        .http
        .get(srv.url("/nodes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // cookie
    let r = srv
        .http
        .get(srv.url("/nodes"))
        .header("cookie", format!("turnout_session={token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // query
    let r = srv
        .http
        .get(format!("{}?token={token}", srv.url("/nodes")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // only the hash is stored
    let stored: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM api_sessions")
        .fetch_all(&h.state.db)
        .await
        .unwrap();
    assert_eq!(stored, vec![crypto::hash_token(&token)]);
}

#[tokio::test]
async fn expired_sessions_are_rejected() {
    let h = harness().await;
    let srv = h.serve().await;
    let token = "ts_expired";
    db::sessions::insert(&h.state.db, &crypto::hash_token(token), 0, now_ms() - 1)
        .await
        .unwrap();
    let r = srv
        .http
        .get(srv.url("/nodes"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(
        db::sessions::delete_expired(&h.state.db, now_ms())
            .await
            .unwrap(),
        1
    );
}

// ---------------------------------------------------------------------------
// Crypto / harness profiles
// ---------------------------------------------------------------------------

#[tokio::test]
async fn harness_profiles_encrypted_at_rest_and_fetchable_by_daemon() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let (st, meta) = srv
        .post(
            "/harness-profiles",
            json!({
                "name": "claude-default",
                "secret": {
                    "env": {"ANTHROPIC_API_KEY": "sk-ant-SECRET"},
                    "files": {},
                    "mcp_servers": {"mcpServers": {}},
                    "global_instructions": null
                },
                "bind_harnesses": ["claude_code"]
            }),
        )
        .await;
    assert_eq!(st, 200, "{meta}");
    let (_, list) = srv.get("/harness-profiles").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["name"], "claude-default");
    assert!(list[0].get("encrypted_blob").is_none());

    let blob: Vec<u8> = sqlx::query_scalar("SELECT encrypted_blob FROM harness_profiles")
        .fetch_one(&h.state.db)
        .await
        .unwrap();
    assert!(!blob.windows(13).any(|w| w == b"sk-ant-SECRET"));

    let id = meta["id"].as_str().unwrap().parse().unwrap();
    let resp = h
        .sched
        .on_request(node, DaemonRequest::FetchHarnessProfile { profile_id: id })
        .await
        .unwrap();
    let HubResponse::HarnessProfile(Json(secret)) = resp else {
        panic!("unexpected {resp:?}")
    };
    assert_eq!(secret.env["ANTHROPIC_API_KEY"], "sk-ant-SECRET");

    // Binding flows into StartBlockSpec.
    let p = h.project().await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].1.block.id, b.id);
    assert_eq!(starts[0].1.harness_profile_id, Some(id));

    // Upsert by name keeps the id.
    let (_, meta2) = srv
        .post(
            "/harness-profiles",
            json!({"name": "claude-default", "secret": HarnessProfileSecret::default()}),
        )
        .await;
    assert_eq!(meta2["id"], meta["id"]);
}

#[tokio::test]
async fn harness_profile_delete_cascades_bindings() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, meta) = srv
        .post(
            "/harness-profiles",
            json!({
                "name": "to-delete",
                "secret": {"env": {"K": "v"}, "files": {".claude/x.json": "{}"},
                           "mcp_servers": {}, "global_instructions": "be nice"},
                "bind_harnesses": ["claude_code", "codex"]
            }),
        )
        .await;
    assert_eq!(st, 200, "{meta}");
    let (_, keep) = srv
        .post(
            "/harness-profiles",
            json!({"name": "keep", "secret": HarnessProfileSecret::default(),
                   "bind_harnesses": ["gemini"]}),
        )
        .await;
    let id = meta["id"].as_str().unwrap();
    let bindings = |db: sqlx::SqlitePool| async move {
        sqlx::query_scalar::<_, String>(
            "SELECT harness FROM harness_profile_bindings ORDER BY harness",
        )
        .fetch_all(&db)
        .await
        .unwrap()
    };
    assert_eq!(
        bindings(h.state.db.clone()).await,
        ["claude_code", "codex", "gemini"]
    );

    let (st, deleted) = srv.delete(&format!("/harness-profiles/{id}")).await;
    assert_eq!(st, 200, "{deleted}");
    assert_eq!(deleted["id"], meta["id"]);
    assert_eq!(deleted["name"], "to-delete");
    let (_, list) = srv.get("/harness-profiles").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], keep["id"]);
    assert_eq!(bindings(h.state.db.clone()).await, ["gemini"]);

    let (st, e) = srv.delete(&format!("/harness-profiles/{id}")).await;
    assert_eq!((st, e["code"].as_str()), (404, Some("not_found")));
    let (st, e) = srv.delete("/harness-profiles/nope").await;
    assert_eq!((st, e["code"].as_str()), (400, Some("bad_request")));
}

#[tokio::test]
async fn settings_get_and_patch() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, s) = srv.get("/settings").await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(
        s,
        json!({
            "hub_data_dir": h.state.config.data_dir.display().to_string(),
            "preview_domain": "turnout.local",
            "github_poll_secs": 45,
            "github_configured": false,
            "default_branch": "main",
            "endpoint_id": "hub-test-endpoint",
        })
    );
    let (st, _) = h
        .serve()
        .await
        .http
        .get(srv.url("/settings"))
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(st, 401, "settings require auth");

    let (st, s) = srv
        .patch(
            "/settings",
            json!({"preview_domain": " Preview.Example.COM. ", "github_poll_secs": 120,
                   "default_branch": "trunk"}),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["preview_domain"], "preview.example.com");
    assert_eq!(s["github_poll_secs"], 120);
    assert_eq!(s["default_branch"], "trunk");
    // Partial update keeps the other overrides; persisted across reads.
    let (_, s) = srv
        .patch("/settings", json!({"github_poll_secs": 30}))
        .await;
    assert_eq!(
        (s["github_poll_secs"].as_u64(), s["default_branch"].as_str()),
        (Some(30), Some("trunk"))
    );
    let (_, s2) = srv.get("/settings").await;
    assert_eq!(s, s2);
    assert_eq!(
        turnout_hub::settings::preview_domain(&h.state).await,
        "preview.example.com"
    );
    assert_eq!(turnout_hub::settings::github_poll_secs(&h.state).await, 30);

    for bad in [
        json!({"github_poll_secs": 1}),
        json!({"github_poll_secs": 10_000_000}),
        json!({"preview_domain": "bad domain"}),
        json!({"preview_domain": ""}),
        json!({"default_branch": "a..b"}),
        json!({"github_poll_secs": "x"}),
    ] {
        let (st, e) = srv.patch("/settings", bad.clone()).await;
        assert_eq!(
            (st, e["code"].as_str()),
            (400, Some("bad_request")),
            "{bad}"
        );
    }
    let (_, s3) = srv.get("/settings").await;
    assert_eq!(s3, s2, "rejected patches change nothing");

    // New projects without origin / explicit branch use the settings default branch.
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "fresh", "origin_url": null, "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_branch"], "trunk");
    let pid: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    assert!(
        h.state
            .repos
            .list_branches(pid)
            .await
            .unwrap()
            .contains_key("trunk")
    );
}

async fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
async fn projects_import_existing_local_repo() {
    let h = harness().await;
    let srv = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("my app");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]).await;
    std::fs::write(repo.join("README.md"), "hi").unwrap();
    git(&repo, &["add", "."]).await;
    git(&repo, &["commit", "-q", "-m", "first"]).await;
    let trunk_sha = git(&repo, &["rev-parse", "HEAD"]).await;
    git(&repo, &["branch", "feature"]).await;
    let repo_str = repo.to_str().unwrap().to_owned();

    // Plain absolute path, no branch: the repo's HEAD branch (`trunk`) is detected.
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "app", "origin_url": repo_str, "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_branch"], "trunk");
    assert_eq!(p["origin_url"], repo_str.as_str());
    assert!(p["github_owner"].is_null());
    let pid: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let branches = h.state.repos.list_branches(pid).await.unwrap();
    assert_eq!(branches.get("trunk"), Some(&trunk_sha));
    // Only the default branch gets a copy up front; the graph still has both.
    assert!(!branches.contains_key("feature"));
    let g = turnout_hub::branches::graph(
        &h.state,
        &db::projects::get(&h.state.db, pid).await.unwrap().unwrap(),
    )
    .await
    .unwrap();
    let f = g.lanes.iter().find(|l| l.branch == "feature").unwrap();
    assert!(f.on_origin && !f.on_hub && f.tip.is_some());
    assert_eq!(
        h.state.repos.rev_parse(pid, "HEAD").await.unwrap(),
        Some(trunk_sha.clone())
    );

    // `file://` URL (percent-encoded space) with an existing requested branch.
    let file_url = format!("file://{}", repo_str.replace(' ', "%20"));
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "app2", "origin_url": file_url, "default_branch": "feature"}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_branch"], "feature");
    let pid: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    assert!(
        h.state
            .repos
            .list_branches(pid)
            .await
            .unwrap()
            .contains_key("trunk")
    );

    // Requested branch missing in the repo -> fall back to the repo's HEAD branch.
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "app3", "origin_url": repo_str, "default_branch": "main"}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_branch"], "trunk");

    // Empty (unborn) local repo: HEAD branch is used and the mirror gets a seed commit.
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    git(&empty, &["init", "-q", "-b", "dev"]).await;
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "empty", "origin_url": empty.to_str().unwrap(), "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_branch"], "dev");
    let pid: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    assert!(
        h.state
            .repos
            .list_branches(pid)
            .await
            .unwrap()
            .contains_key("dev")
    );

    // Invalid local paths are rejected up front (and no project row is created).
    let before = srv.get("/projects").await.1.as_array().unwrap().len();
    let plain_dir = tmp.path().join("not-a-repo");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let nested = repo.join("sub");
    std::fs::create_dir_all(&nested).unwrap();
    for bad in [
        tmp.path().join("missing").to_str().unwrap().to_owned(),
        format!("file://{}", plain_dir.to_str().unwrap()),
        plain_dir.to_str().unwrap().to_owned(),
        nested.to_str().unwrap().to_owned(),
    ] {
        let (st, e) = srv
            .post(
                "/projects",
                json!({"name": "bad", "origin_url": bad, "default_branch": null}),
            )
            .await;
        assert_eq!(
            (st, e["code"].as_str()),
            (400, Some("bad_request")),
            "{bad}: {e}"
        );
    }
    assert_eq!(
        srv.get("/projects").await.1.as_array().unwrap().len(),
        before
    );
}

#[test]
fn crypto_public_api() {
    let k = crypto::SecretKey::from_hex(&"11".repeat(32)).unwrap();
    let blob = k.seal(b"ctx", b"payload").unwrap();
    assert_eq!(k.open(b"ctx", &blob).unwrap(), b"payload");
    assert!(k.open(b"other", &blob).is_err());
    assert!(crypto::SecretKey::from_hex("short").is_err());
}

// ---------------------------------------------------------------------------
// HTTP API
// ---------------------------------------------------------------------------

#[tokio::test]
async fn projects_crud_and_validation() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "turnout", "origin_url": "git@github.com:acme/turnout.git", "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["github_owner"], "acme");
    assert_eq!(p["github_repo"], "turnout");
    assert_eq!(p["default_branch"], "main");
    let id = p["id"].as_str().unwrap();
    assert!(
        p["bare_repo_path"]
            .as_str()
            .unwrap()
            .ends_with(&format!("{id}.git"))
    );

    let (st, got) = srv.get(&format!("/projects/{id}")).await;
    assert_eq!(st, 200);
    assert_eq!(got, p);
    let (_, list) = srv.get("/projects").await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (st, e) = srv.get("/projects/not-a-uuid").await;
    assert_eq!((st, e["code"].as_str()), (400, Some("bad_request")));
    let (st, e) = srv.get(&format!("/projects/{}", ProjectId::new())).await;
    assert_eq!((st, e["code"].as_str()), (404, Some("not_found")));
    let (st, _) = srv
        .post(
            "/projects",
            json!({"name": "  ", "origin_url": null, "default_branch": null}),
        )
        .await;
    assert_eq!(st, 400);
    let (st, _) = srv.post("/projects", json!({"nope": 1})).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn blocks_api_lifecycle() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let create = |title: &str, branch: &str| {
        json!({
            "title": title, "kind": "task", "branch": branch, "parent_branch": null,
            "harness": "claude_code", "permission_mode": null, "target_node_id": null,
            "plan_mode": false, "prompt": "hello agent", "depends_on": []
        })
    };
    // No nodes online: queued_for_lease.
    let (st, b) = srv
        .post(&format!("/projects/{p}/blocks"), create("first", "feat/a"))
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["status"], "queued_for_lease");
    assert_eq!(b["parent_branch"], "main");
    assert_eq!(b["permission_mode"], "auto");
    let bid = b["id"].as_str().unwrap().to_owned();

    for i in 0..4 {
        let (st, _) = srv
            .post(
                &format!("/projects/{p}/blocks"),
                create(&format!("b{i}"), "feat/b"),
            )
            .await;
        assert_eq!(st, 200);
    }
    // Validation.
    let (st, _) = srv
        .post(&format!("/projects/{p}/blocks"), create("", "feat/a"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = srv
        .post(&format!("/projects/{p}/blocks"), create("x", "bad..branch"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = srv
        .post(&format!("/projects/{p}/blocks"), create("x", "has space"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = srv
        .post(
            &format!("/projects/{}/blocks", ProjectId::new()),
            create("x", "feat/a"),
        )
        .await;
    assert_eq!(st, 404);

    // Pagination: 5 blocks, pages of 2.
    let (_, page1) = srv.get(&format!("/projects/{p}/blocks?limit=2")).await;
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    let cur = page1["next_cursor"].as_str().unwrap();
    let (_, page2) = srv
        .get(&format!("/projects/{p}/blocks?limit=2&cursor={cur}"))
        .await;
    let cur2 = page2["next_cursor"].as_str().unwrap();
    let (_, page3) = srv
        .get(&format!("/projects/{p}/blocks?limit=2&cursor={cur2}"))
        .await;
    assert_eq!(page3["items"].as_array().unwrap().len(), 1);
    assert!(page3["next_cursor"].is_null());
    assert_eq!(page3["items"][0]["id"], bid.as_str()); // oldest last

    // Detail, events, prompt, patch.
    let (st, d) = srv.get(&format!("/blocks/{bid}")).await;
    assert_eq!(st, 200);
    assert_eq!(d["block"]["id"], bid.as_str());
    assert_eq!(d["lease"]["branch"], "feat/a");
    let (_, evs) = srv.get(&format!("/blocks/{bid}/events")).await;
    assert_eq!(evs[0]["seq"], 1);
    assert_eq!(evs[0]["payload"]["text"], "hello agent");
    let (st, ev) = srv
        .post(&format!("/blocks/{bid}/prompt"), json!({"text": "more"}))
        .await;
    assert_eq!(st, 200);
    assert_eq!(ev["seq"], 2);
    let (_, evs) = srv.get(&format!("/blocks/{bid}/events?after_seq=1")).await;
    assert_eq!(evs.as_array().unwrap().len(), 1);
    let (st, _) = srv
        .post(&format!("/blocks/{bid}/prompt"), json!({"text": "  "}))
        .await;
    assert_eq!(st, 400);
    let (st, pb) = srv
        .patch(
            &format!("/blocks/{bid}"),
            json!({"title": "renamed", "permission_mode": "ask"}),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(pb["title"], "renamed");
    assert_eq!(pb["permission_mode"], "ask");

    // Cancel via action; second cancel conflicts.
    let (st, c) = srv
        .post(
            &format!("/blocks/{bid}/actions"),
            json!({"action": "cancel"}),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(c["status"], "failed");
    let (st, e) = srv
        .post(
            &format!("/blocks/{bid}/actions"),
            json!({"action": "cancel"}),
        )
        .await;
    assert_eq!((st, e["code"].as_str()), (409, Some("conflict")));
    // Run retries a failed block.
    let (st, r) = srv
        .post(&format!("/blocks/{bid}/actions"), json!({"action": "run"}))
        .await;
    assert_eq!(st, 200);
    assert_eq!(r["status"], "queued_for_lease");

    // Graph: main lane first, then feature lanes.
    let (st, g) = srv.get(&format!("/projects/{p}/graph")).await;
    assert_eq!(st, 200);
    let lanes = g["lanes"].as_array().unwrap();
    assert_eq!(lanes[0]["branch"], "main");
    assert_eq!(lanes[1]["branch"], "feat/a");
    assert_eq!(lanes[2]["blocks"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn dependency_must_be_same_project() {
    let h = harness().await;
    let p1 = h.project().await;
    let p2 = h.project().await;
    let parent = h.new_block(p1, "a", None).await;
    let err = h
        .sched
        .create_block(nb(
            p2,
            "b",
            None,
            vec![DependsOn {
                block_id: parent.id,
                require_approval: false,
            }],
        ))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("another project"), "{err}");
}

#[tokio::test]
async fn nodes_join_tokens_provision_destroy_api() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, jt) = srv
        .post(
            "/nodes/join-tokens",
            json!({"name": "laptop", "parent_node_id": null}),
        )
        .await;
    assert_eq!(st, 200);
    assert!(jt["token"].as_str().unwrap().starts_with("tj_"));
    assert_eq!(jt["hub_endpoint_id"], "hub-test-endpoint");

    let host = h.join("pve", None, provider_caps()).await;
    let (st, child) = srv
        .post(
            &format!("/nodes/{host}/provision"),
            json!({"provider": "incus", "name": "vm-1", "template": "debian/12"}),
        )
        .await;
    assert_eq!(st, 200, "{child}");
    assert_eq!(child["status"], "provisioning");
    assert_eq!(child["isolation_tier"], "sandboxed");
    assert_eq!(child["provider_instance"], "inst-1");
    assert_eq!(child["parent_node_id"], host.to_string());
    let sent = h.mock.take();
    let HubRequest::Provision {
        join_token,
        child_node_id,
        ..
    } = &sent[0].1
    else {
        panic!("{sent:?}")
    };
    let child_id: NodeId = child["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(*child_node_id, child_id);

    // The guest joins with the minted token and nests under its parent.
    let w = h
        .sched
        .node_connected(
            hello("vm-1", None, Some(join_token.clone()), runner_caps()),
            "ep-vm".into(),
        )
        .await
        .unwrap();
    assert_eq!((w.node_id, w.parent_node_id), (child_id, Some(host)));
    let (_, nodes) = srv.get("/nodes").await;
    assert_eq!(nodes.as_array().unwrap().len(), 2);
    let n = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == child_id.to_string())
        .unwrap();
    assert_eq!(n["status"], "online");
    assert_eq!(n["provider_instance"], "inst-1");

    // Provider without that backend -> 400; offline parent -> 503.
    let (st, _) = srv
        .post(
            &format!("/nodes/{host}/provision"),
            json!({"provider": "proxmox", "name": "x", "template": null}),
        )
        .await;
    assert_eq!(st, 400);

    // Destroy: ProviderOp::Destroy to the parent, node removed.
    let (st, d) = srv
        .post(&format!("/nodes/{child_id}/destroy"), json!(null))
        .await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["status"], "destroying");
    assert!(h.mock.take().iter().any(|(n, r)| *n == host
        && matches!(
            r,
            HubRequest::ProviderOp {
                op: turnout_protocol::rpc::ProviderOp::Destroy,
                ..
            }
        )));
    assert!(
        db::nodes::get(&h.state.db, child_id)
            .await
            .unwrap()
            .is_none()
    );

    h.sched.node_disconnected(host).await;
    let (st, e) = srv
        .post(
            &format!("/nodes/{host}/provision"),
            json!({"provider": "incus", "name": "x", "template": null}),
        )
        .await;
    assert_eq!((st, e["code"].as_str()), (503, Some("node_offline")));
}

#[tokio::test]
async fn prs_and_pr_actions() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    db::prs::upsert(
        &h.state.db,
        &GithubPr {
            project_id: p,
            pr_number: 7,
            branch: "feat/pr".into(),
            title: "Add thing".into(),
            state: PrState::Open,
            ci_status: Some(turnout_protocol::model::CiStatus::Failure),
            unresolved_cnt: 3,
            updated_at: now_ms(),
        },
    )
    .await
    .unwrap();
    let (_, prs) = srv.get(&format!("/projects/{p}/prs")).await;
    assert_eq!(prs[0]["pr_number"], 7);

    let (st, b) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"address_reviews": {"pr_number": 7}}}),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["branch"], "feat/pr");
    assert!(b["title"].as_str().unwrap().contains("#7"));
    let (st, b) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"fix_ci": {"pr_number": 7}}}),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(b["kind"], "task");
    let (st, _) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"fix_ci": {"pr_number": 99}}}),
        )
        .await;
    assert_eq!(st, 404);

    // Graph lane carries the PR.
    let (_, g) = srv.get(&format!("/projects/{p}/graph")).await;
    let lane = g["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["branch"] == "feat/pr")
        .unwrap();
    assert_eq!(lane["pr"]["pr_number"], 7);
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

#[tokio::test]
async fn websocket_hello_and_live_events() {
    let h = harness().await;
    let srv = h.serve().await;
    let err = ws_connect(srv.addr, "/api/v1/ws").await.unwrap_err();
    assert!(err.starts_with("HTTP/1.1 401"), "{err}");

    let mut ws = ws_connect(srv.addr, &format!("/api/v1/ws?token={STATIC_TOKEN}"))
        .await
        .unwrap();
    let first = ws_next(&mut ws).await;
    assert_eq!(first["type"], "hello");
    assert!(first["hub_version"].is_string());

    let p = h.project().await;
    let b = h.new_block(p, "feat/ws", None).await;
    let ev = ws_next_of(&mut ws, "block_upserted").await;
    assert_eq!(ev["block"]["id"], b.id.to_string());
    let ev = ws_next_of(&mut ws, "session_event_appended").await;
    assert_eq!(ev["event"]["payload"]["type"], "user_prompt");

    let _node = h.runner("ws-node").await;
    let ev = ws_next_of(&mut ws, "node_upserted").await;
    assert_eq!(ev["node"]["name"], "ws-node");
}

// ---------------------------------------------------------------------------
// DaemonHandler
// ---------------------------------------------------------------------------

#[tokio::test]
async fn handshake_tokens_and_reconnect() {
    let h = harness().await;
    let mut rx = h.state.events.subscribe();
    let jt = h.sched.mint_join_token("laptop", None).await.unwrap();
    let w = h
        .sched
        .node_connected(
            hello("laptop", None, Some(jt.token.clone()), runner_caps()),
            "ep-1".into(),
        )
        .await
        .unwrap();
    assert_eq!(w.node_id, jt.node_id);
    assert!(
        matches!(rx.recv().await.unwrap(), ServerEvent::NodeUpserted { node } if node.status == NodeStatus::Online)
    );

    // One-time token.
    let e = h
        .sched
        .node_connected(
            hello("laptop", None, Some(jt.token.clone()), runner_caps()),
            "ep-2".into(),
        )
        .await
        .unwrap_err();
    assert!(e.contains("join token"), "{e}");
    assert!(
        h.sched
            .node_connected(
                hello("x", None, Some("tj_bogus".into()), runner_caps()),
                "ep-3".into()
            )
            .await
            .is_err()
    );
    assert!(
        h.sched
            .node_connected(hello("x", None, None, runner_caps()), "ep-4".into())
            .await
            .is_err()
    );

    // Reconnect by node id: endpoint must match.
    h.sched.node_disconnected(w.node_id).await;
    let n = db::nodes::get(&h.state.db, w.node_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.status, NodeStatus::Offline);
    assert!(
        h.sched
            .node_connected(
                hello("laptop", Some(w.node_id), None, runner_caps()),
                "ep-other".into()
            )
            .await
            .is_err()
    );
    let w2 = h
        .sched
        .node_connected(
            hello("laptop", Some(w.node_id), None, runner_caps()),
            "ep-1".into(),
        )
        .await
        .unwrap();
    assert_eq!(w2.node_id, w.node_id);
    let n = db::nodes::get(&h.state.db, w.node_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.status, NodeStatus::Online);
    assert_eq!(n.isolation_tier, IsolationTier::Host);

    // Protocol version mismatch.
    let jt = h.sched.mint_join_token("old", None).await.unwrap();
    let mut old = hello("old", None, Some(jt.token), runner_caps());
    old.protocol_version = PROTOCOL_VERSION + 1;
    assert!(
        h.sched
            .node_connected(old, "ep-old".into())
            .await
            .unwrap_err()
            .contains("protocol")
    );

    // Expired token.
    let jt = h.sched.mint_join_token("late", None).await.unwrap();
    sqlx::query("UPDATE join_tokens SET expires_at = 0")
        .execute(&h.state.db)
        .await
        .unwrap();
    assert!(
        h.sched
            .node_connected(
                hello("late", None, Some(jt.token), runner_caps()),
                "ep-late".into()
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn endpoint_reuse_moves_to_new_node() {
    let h = harness().await;
    let a = h.runner("same").await; // endpoint "ep-same"
    let b = h.runner("same").await; // re-joined machine, same endpoint
    assert_ne!(a, b);
    let na = db::nodes::get(&h.state.db, a).await.unwrap().unwrap();
    let nb_ = db::nodes::get(&h.state.db, b).await.unwrap().unwrap();
    assert_eq!(na.endpoint_id, None);
    assert_eq!(na.status, NodeStatus::Offline);
    assert_eq!(nb_.endpoint_id.as_deref(), Some("ep-same"));
}

#[tokio::test]
async fn daemon_events_session_dedupe_diff_workspace_heartbeat() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/ev", Some(node)).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);

    let ev = SessionEvent {
        id: SessionEventId::new(),
        block_id: b.id,
        seq: 99, // daemon-local seq is ignored; the Hub re-sequences
        event_type: SessionEventType::AgentMsg,
        payload: SessionPayload::AgentMsg {
            text: "on it".into(),
            harness: HarnessKind::ClaudeCode,
        },
        created_at: now_ms(),
    };
    h.sched
        .on_event(node, DaemonEvent::SessionEvent(Json(ev.clone())))
        .await;
    h.sched
        .on_event(node, DaemonEvent::SessionEvent(Json(ev.clone())))
        .await; // dup
    let evs = db::events::list(&h.state.db, b.id, 0, 100).await.unwrap();
    assert_eq!(evs.len(), 2); // initial prompt + agent msg
    assert_eq!(evs[1].seq, 2);
    assert_eq!(evs[1].id, ev.id);

    let diff = SessionEvent {
        id: SessionEventId::new(),
        payload: SessionPayload::Diff {
            files_changed: 6,
            lines_added: 120,
            lines_deleted: 4,
            stat: " src/a.rs | 10 +".into(),
            patch: None,
        },
        event_type: SessionEventType::Diff,
        ..ev.clone()
    };
    h.sched
        .on_event(node, DaemonEvent::SessionEvent(Json(diff)))
        .await;
    let blk = h.block(b.id).await;
    assert_eq!(
        (blk.files_changed, blk.lines_added, blk.lines_deleted),
        (6, 120, 4)
    );
    h.sched
        .on_event(
            node,
            DaemonEvent::DiffStats {
                block_id: b.id,
                files_changed: 1,
                lines_added: 2,
                lines_deleted: 3,
            },
        )
        .await;
    assert_eq!(h.block(b.id).await.files_changed, 1);

    // Other nodes can't write into this block.
    let intruder = h.runner("intruder").await;
    let foreign = SessionEvent {
        id: SessionEventId::new(),
        ..ev.clone()
    };
    h.sched
        .on_event(intruder, DaemonEvent::SessionEvent(Json(foreign)))
        .await;
    assert_eq!(
        db::events::list(&h.state.db, b.id, 0, 100)
            .await
            .unwrap()
            .len(),
        3
    );

    h.sched
        .on_event(
            node,
            DaemonEvent::WorkspaceReady(Workspace {
                node_id: intruder, // overridden with the sender
                project_id: p,
                branch: "feat/ev".into(),
                path: "/home/me/code/demo-turnout/feat-ev".into(),
                slot_id: 1,
                kind: WorkspaceKind::Worktree,
                updated_at: 0,
            }),
        )
        .await;
    let w = db::workspaces::get(&h.state.db, node, p, "feat/ev")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(w.path, "/home/me/code/demo-turnout/feat-ev");

    // Heartbeat revives a stale-offline node.
    db::nodes::set_status(&h.state.db, node, NodeStatus::Offline, 1)
        .await
        .unwrap();
    h.sched
        .on_event(
            node,
            DaemonEvent::Heartbeat {
                active_blocks: vec![b.id],
            },
        )
        .await;
    let n = db::nodes::get(&h.state.db, node).await.unwrap().unwrap();
    assert_eq!(n.status, NodeStatus::Online);
    assert!(n.last_seen_at > 1);
}

#[tokio::test]
async fn child_node_status_from_parent() {
    let h = harness().await;
    let host = h.join("pve", None, provider_caps()).await;
    let child = h
        .sched
        .provision(
            host,
            turnout_protocol::api::ProvisionRequest {
                provider: ProviderKind::Incus,
                name: "vm".into(),
                template: None,
            },
        )
        .await
        .unwrap();
    h.sched
        .on_event(
            host,
            DaemonEvent::ChildNodeStatus {
                child_node_id: child.id,
                status: NodeStatus::Offline,
                provider_instance: Some("inst-9".into()),
            },
        )
        .await;
    let c = db::nodes::get(&h.state.db, child.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (c.status, c.provider_instance.as_deref()),
        (NodeStatus::Offline, Some("inst-9"))
    );
    // Non-parent is ignored.
    let other = h.runner("other").await;
    h.sched
        .on_event(
            other,
            DaemonEvent::ChildNodeStatus {
                child_node_id: child.id,
                status: NodeStatus::Online,
                provider_instance: None,
            },
        )
        .await;
    let c = db::nodes::get(&h.state.db, child.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.status, NodeStatus::Offline);
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dispatch_builds_start_spec() {
    let h = harness().await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/s", None).await;
    assert_eq!(b.status, BlockStatus::QueuedForLease); // no node yet
    let node = h.runner("laptop").await;
    h.sched.schedule().await.unwrap();
    let b = h.block(b.id).await;
    assert_eq!(b.status, BlockStatus::Running);
    assert_eq!(b.target_node_id, Some(node));
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    let (n, spec) = &starts[0];
    assert_eq!(*n, node);
    assert_eq!(spec.lease_epoch, 1);
    assert_eq!(spec.slot_id, 1);
    assert_eq!(spec.prompt.as_deref(), Some("do it"));
    assert_eq!(spec.project.id, p);
    assert!(spec.restore_snapshot.is_none());
    let l = h.lease(p, "feat/s").await;
    assert_eq!((l.holder_node_id, l.active_count), (Some(node), 1));

    // Second branch on the same node gets the next port slot.
    h.new_block(p, "feat/t", None).await;
    assert_eq!(h.mock.starts()[0].1.slot_id, 2);
}

#[tokio::test]
async fn harness_capability_filtering() {
    let h = harness().await;
    let p = h.project().await;
    let _node = h.runner("laptop").await; // claude_code + codex only
    let mut req = nb(p, "feat/g", None, vec![]);
    req.harness = HarnessKind::Gemini;
    let b = h.sched.create_block(req).await.unwrap();
    assert_eq!(b.status, BlockStatus::QueuedForLease);
    assert!(h.mock.starts().is_empty());
}

#[tokio::test]
async fn dag_child_waits_for_parent() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/a", Some(node)).await;
    let dep = |id| {
        vec![DependsOn {
            block_id: id,
            require_approval: false,
        }]
    };
    let c = h
        .sched
        .create_block(nb(p, "feat/c", Some(node), dep(a.id)))
        .await
        .unwrap();
    assert_eq!(c.status, BlockStatus::Blocked);
    h.status(node, a.id, BlockStatus::Completed).await;
    assert_eq!(h.block(a.id).await.status, BlockStatus::Completed);
    assert_eq!(h.block(c.id).await.status, BlockStatus::Running);

    // A failed parent keeps its children blocked.
    let d = h.new_block(p, "feat/d", Some(node)).await;
    let e = h
        .sched
        .create_block(nb(p, "feat/e", Some(node), dep(d.id)))
        .await
        .unwrap();
    h.status(node, d.id, BlockStatus::Failed).await;
    h.sched.schedule().await.unwrap();
    assert_eq!(h.block(e.id).await.status, BlockStatus::Blocked);

    // Child created after its parent completed starts immediately.
    let f = h
        .sched
        .create_block(nb(p, "feat/f", Some(node), dep(a.id)))
        .await
        .unwrap();
    assert_eq!(f.status, BlockStatus::Running);
}

#[tokio::test]
async fn approval_gate_parks_parent_until_approved() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let parent = h.new_block(p, "feat/p", Some(node)).await;
    let child = h
        .sched
        .create_block(nb(
            p,
            "feat/c",
            Some(node),
            vec![DependsOn {
                block_id: parent.id,
                require_approval: true,
            }],
        ))
        .await
        .unwrap();
    let grandchild = h
        .sched
        .create_block(nb(
            p,
            "feat/g",
            Some(node),
            vec![DependsOn {
                block_id: child.id,
                require_approval: false,
            }],
        ))
        .await
        .unwrap();
    assert_eq!(child.status, BlockStatus::Blocked);
    h.mock.take();

    h.status(node, parent.id, BlockStatus::Completed).await;
    assert_eq!(h.block(parent.id).await.status, BlockStatus::NeedsApproval);
    assert_eq!(h.block(child.id).await.status, BlockStatus::Blocked);
    assert_eq!(h.lease(p, "feat/p").await.active_count, 0);
    // Duplicate completion report doesn't change anything.
    h.status(node, parent.id, BlockStatus::Completed).await;
    assert_eq!(h.block(parent.id).await.status, BlockStatus::NeedsApproval);

    let (st, b) = srv
        .post(
            &format!("/blocks/{}/actions", parent.id),
            json!({"action": "approve", "request_id": null, "choice": null}),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["status"], "completed");
    assert_eq!(h.block(child.id).await.status, BlockStatus::Running);
    assert_eq!(h.mock.starts()[0].1.block.id, child.id);

    // Plain dependency: grandchild runs as soon as child completes.
    h.status(node, child.id, BlockStatus::Completed).await;
    assert_eq!(h.block(child.id).await.status, BlockStatus::Completed);
    assert_eq!(h.block(grandchild.id).await.status, BlockStatus::Running);
}

#[tokio::test]
async fn approval_gate_reject_keeps_children_blocked() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let parent = h.new_block(p, "feat/p", Some(node)).await;
    let child = h
        .sched
        .create_block(nb(
            p,
            "feat/c",
            Some(node),
            vec![DependsOn {
                block_id: parent.id,
                require_approval: true,
            }],
        ))
        .await
        .unwrap();
    h.status(node, parent.id, BlockStatus::Completed).await;
    let r = h.sched.reject(parent.id, None).await.unwrap();
    assert_eq!(r.status, BlockStatus::Failed);
    h.sched.schedule().await.unwrap();
    assert_eq!(h.block(child.id).await.status, BlockStatus::Blocked);
    // Approving a non-waiting block conflicts.
    assert!(h.sched.approve(child.id, None, None).await.is_err());
}

#[tokio::test]
async fn acp_permission_requests_round_trip() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/perm", Some(node)).await;
    h.mock.take();
    let req = SessionEvent {
        id: SessionEventId::new(),
        block_id: b.id,
        seq: 0,
        event_type: SessionEventType::ApprovalReq,
        payload: SessionPayload::ApprovalReq {
            request_id: "perm-1".into(),
            title: "Run `rm -rf target`?".into(),
            options: vec!["allow_once".into(), "reject_once".into()],
        },
        created_at: now_ms(),
    };
    h.sched
        .on_event(node, DaemonEvent::SessionEvent(Json(req)))
        .await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);

    let out = h.sched.approve(b.id, None, None).await.unwrap();
    assert_eq!(out.status, BlockStatus::Running);
    let sent = h.mock.take();
    assert!(
        matches!(
            &sent[..],
            [(n, HubRequest::ResolvePermission { request_id, choice, .. })]
                if *n == node && request_id == "perm-1" && choice == "allow_once"
        ),
        "{sent:?}"
    );
    let res = db::events::latest_of_type(&h.state.db, b.id, SessionEventType::ApprovalRes)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(res.payload, SessionPayload::ApprovalRes { ref choice, .. } if choice == "allow_once")
    );
    // Nothing left to approve.
    assert!(h.sched.approve(b.id, None, None).await.is_err());
}

#[tokio::test]
async fn same_node_same_branch_runs_in_parallel() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/x", Some(node)).await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    assert_eq!(
        (a.status, b.status),
        (BlockStatus::Running, BlockStatus::Running)
    );
    let l = h.lease(p, "feat/x").await;
    assert_eq!((l.holder_node_id, l.active_count), (Some(node), 2));
    // Same workspace slot for both.
    let starts = h.mock.starts();
    assert_eq!(starts[0].1.slot_id, starts[1].1.slot_id);
    h.status(node, a.id, BlockStatus::Completed).await;
    assert_eq!(h.lease(p, "feat/x").await.active_count, 1);
    h.status(node, b.id, BlockStatus::Failed).await;
    let l = h.lease(p, "feat/x").await;
    assert_eq!((l.holder_node_id, l.active_count), (Some(node), 0));
}

#[tokio::test]
async fn different_branches_run_in_parallel_on_different_nodes() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/a", Some(n1)).await;
    let b = h.new_block(p, "feat/b", Some(n2)).await;
    assert_eq!(
        (a.status, b.status),
        (BlockStatus::Running, BlockStatus::Running)
    );
}

#[tokio::test]
async fn cross_node_fifo_lease_queue_with_flush_and_restore() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/q", Some(n1)).await;
    assert_eq!(a.status, BlockStatus::Running);
    // n1 snapshots its dirty tree.
    let blob = h.put_blob(b"dirty").await;
    let seq = h
        .sched
        .commit_cas(n1, p, 1, manifest("feat/q", &[("src/x.rs", &blob)]))
        .await
        .unwrap();
    assert_eq!(seq, 1);

    let b = h.new_block(p, "feat/q", Some(n2)).await;
    assert_eq!(b.status, BlockStatus::QueuedForLease);
    // A later same-node block on n1 must not jump the FIFO queue.
    let c = h.new_block(p, "feat/q", Some(n1)).await;
    assert_eq!(c.status, BlockStatus::QueuedForLease);
    let q = db::leases::queue_for_branch(&h.state.db, p, "feat/q")
        .await
        .unwrap();
    assert_eq!(
        q.iter().map(|e| e.block_id).collect::<Vec<_>>(),
        vec![b.id, c.id]
    );
    h.mock.take();

    // a finishes: n1 is asked to flush, then the lease moves to n2 with the snapshot.
    h.status(n1, a.id, BlockStatus::Completed).await;
    let sent = h.mock.take();
    let flush_idx = sent
        .iter()
        .position(|(n, r)| {
            *n == n1 && matches!(r, HubRequest::FlushAndRelease { lease_epoch: 1, .. })
        })
        .expect("flush sent");
    let start_idx = sent
        .iter()
        .position(|(n, r)| *n == n2 && matches!(r, HubRequest::StartBlock(s) if s.block.id == b.id))
        .expect("start on n2");
    assert!(flush_idx < start_idx);
    let HubRequest::StartBlock(spec) = &sent[start_idx].1 else {
        unreachable!()
    };
    let restore = spec.restore_snapshot.as_ref().expect("restore snapshot");
    assert_eq!(restore.seq, 1);
    assert_eq!(restore.files["src/x.rs"], blob);
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    assert_eq!(h.block(c.id).await.status, BlockStatus::QueuedForLease);
    assert_eq!(h.lease(p, "feat/q").await.holder_node_id, Some(n2));

    // b finishes -> c (n1) gets it back.
    h.status(n2, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(c.id).await.status, BlockStatus::Running);
    assert_eq!(h.lease(p, "feat/q").await.holder_node_id, Some(n1));
    assert!(
        db::leases::queue_for_branch(&h.state.db, p, "feat/q")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn cas_commit_fencing() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    h.new_block(p, "feat/c", Some(n1)).await;
    let blob = h.put_blob(b"content").await;
    let m = manifest("feat/c", &[("a.txt", &blob)]);

    assert_eq!(h.sched.commit_cas(n1, p, 1, m.clone()).await.unwrap(), 1);
    assert_eq!(h.sched.commit_cas(n1, p, 1, m.clone()).await.unwrap(), 2);
    let e = h.sched.commit_cas(n2, p, 1, m.clone()).await.unwrap_err();
    assert_eq!(e.code, rpc_error_codes::NOT_LEASE_HOLDER);
    let e = h.sched.commit_cas(n1, p, 0, m.clone()).await.unwrap_err();
    assert_eq!(e.code, rpc_error_codes::STALE_EPOCH);
    let missing = BlobHash::from_bytes([7; 32]);
    let e = h
        .sched
        .commit_cas(n1, p, 1, manifest("feat/c", &[("b.txt", &missing)]))
        .await
        .unwrap_err();
    assert_eq!(e.code, rpc_error_codes::NOT_FOUND);

    // Via the RPC surface + LatestCasSnapshot + MissingBlobs.
    let r = h
        .sched
        .on_request(
            n1,
            DaemonRequest::LatestCasSnapshot {
                project_id: p,
                branch: "feat/c".into(),
            },
        )
        .await
        .unwrap();
    let HubResponse::CasSnapshot(Some(latest)) = r else {
        panic!("{r:?}")
    };
    assert_eq!(latest.seq, 2);
    let r = h
        .sched
        .on_request(
            n1,
            DaemonRequest::MissingBlobs {
                hashes: vec![blob.clone(), missing.clone()],
            },
        )
        .await
        .unwrap();
    assert_eq!(r, HubResponse::MissingBlobs(vec![missing]));
    let l = h.lease(p, "feat/c").await;
    assert_eq!(
        (l.latest_seq, l.base_commit.as_deref()),
        (2, Some("a1b2c3"))
    );
}

#[tokio::test]
async fn force_unlock_bumps_epoch_revokes_and_regrants() {
    let h = harness().await;
    let srv = h.serve().await;
    let n1 = h.runner("n1").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/f", Some(n1)).await;
    h.sched.node_disconnected(n1).await; // n1 goes offline holding the lease
    h.mock.take();

    let (st, l) = srv
        .post(
            &format!("/projects/{p}/leases/force-unlock"),
            json!({"branch": "feat/f", "grant_to": n2.to_string()}),
        )
        .await;
    assert_eq!(st, 200, "{l}");
    assert_eq!(l["lease_epoch"], 2);
    assert_eq!(l["holder_node_id"], n2.to_string());
    assert_eq!(l["active_count"], 1);
    let sent = h.mock.take();
    assert!(
        sent.iter()
            .any(|(n, r)| *n == n1 && matches!(r, HubRequest::RevokeLease { new_epoch: 2, .. }))
    );
    let start = sent
        .iter()
        .find_map(|(n, r)| match r {
            HubRequest::StartBlock(s) if *n == n2 => Some(s.clone()),
            _ => None,
        })
        .expect("re-granted to n2");
    assert_eq!((start.block.id, start.lease_epoch), (a.id, 2));
    let blk = h.block(a.id).await;
    assert_eq!(
        (blk.status, blk.target_node_id),
        (BlockStatus::Running, Some(n2))
    );

    // The fenced node can neither commit nor complete the block.
    let e = h
        .sched
        .commit_cas(n1, p, 1, manifest("feat/f", &[]))
        .await
        .unwrap_err();
    assert_eq!(e.code, rpc_error_codes::STALE_EPOCH);
    h.status(n1, a.id, BlockStatus::Failed).await;
    assert_eq!(h.block(a.id).await.status, BlockStatus::Running);
    let e = h
        .sched
        .on_request(
            n1,
            DaemonRequest::ReleaseLease {
                project_id: p,
                branch: "feat/f".into(),
                block_id: a.id,
                lease_epoch: 1,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, rpc_error_codes::STALE_EPOCH);

    // Unknown branch -> 404.
    let (st, _) = srv
        .post(
            &format!("/projects/{p}/leases/force-unlock"),
            json!({"branch": "nope", "grant_to": null}),
        )
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn force_unlock_without_target_requeues() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let p = h.project().await;
    let a = h.new_block(p, "feat/f", Some(n1)).await;
    h.sched.node_disconnected(n1).await;
    let l = h.sched.force_unlock(p, "feat/f", None).await.unwrap();
    assert_eq!(
        (l.lease_epoch, l.holder_node_id, l.active_count),
        (2, None, 0)
    );
    let blk = h.block(a.id).await;
    assert_eq!(
        (blk.status, blk.target_node_id),
        (BlockStatus::QueuedForLease, None)
    );
    // A new node picks it up.
    let n2 = h.runner("n2").await;
    h.sched.schedule().await.unwrap();
    let blk = h.block(a.id).await;
    assert_eq!(
        (blk.status, blk.target_node_id),
        (BlockStatus::Running, Some(n2))
    );
}

#[tokio::test]
async fn offline_reconciliation_outcomes() {
    let h = harness().await;
    let n1 = h.runner("Dev Laptop").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    let blob = h.put_blob(b"offline edits").await;

    // 1. Brand-new offline branch -> Merged, lease + snapshot created.
    let r = h
        .sched
        .on_request(
            n1,
            DaemonRequest::ReconcileOffline {
                project_id: p,
                branch: "feat/new".into(),
                base_epoch: 1,
                base_seq: 0,
                head_commit: "c0ffee".into(),
                manifest: Some(manifest("feat/new", &[("f", &blob)])),
            },
        )
        .await
        .unwrap();
    assert_eq!(r, HubResponse::Reconciled(ReconcileOutcome::Merged));
    let l = h.lease(p, "feat/new").await;
    assert_eq!(
        (l.latest_seq, l.base_commit.as_deref(), l.holder_node_id),
        (1, Some("c0ffee"), Some(n1))
    );

    // 2. Unchanged epoch & seq -> FastForwarded.
    let r = h
        .sched
        .reconcile_offline(n1, p, "feat/new", 1, 1, "c0ffee2".into(), None)
        .await
        .unwrap();
    assert_eq!(r, ReconcileOutcome::FastForwarded);
    assert_eq!(
        h.lease(p, "feat/new").await.base_commit.as_deref(),
        Some("c0ffee2")
    );

    // 3. Force Unlock happened while offline -> Quarantined + merge block.
    h.sched.node_disconnected(n1).await;
    h.sched.force_unlock(p, "feat/new", Some(n2)).await.unwrap();
    let r = h
        .sched
        .reconcile_offline(
            n1,
            p,
            "feat/new",
            1,
            1,
            "deadbeef".into(),
            Some(manifest("feat/new", &[("f", &blob)])),
        )
        .await
        .unwrap();
    let ReconcileOutcome::Quarantined {
        branch,
        merge_block_id,
    } = r
    else {
        panic!("{r:?}")
    };
    assert_eq!(branch, "feat/new-offline-dev-laptop");
    let q = h.lease(p, &branch).await;
    assert_eq!(
        (q.latest_seq, q.base_commit.as_deref(), q.holder_node_id),
        (1, Some("deadbeef"), Some(n1))
    );
    let (_, snap) = db::leases::latest_snapshot(&h.state.db, p, &branch)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snap.branch, branch);
    let m = h.block(merge_block_id).await;
    assert_eq!(m.kind, BlockKind::Merge);
    assert_eq!(m.status, BlockStatus::Planned);
    assert_eq!(m.branch, "feat/new");
    assert_eq!(m.parent_branch.as_deref(), Some(branch.as_str()));
    // Hub never overwrote the original branch.
    assert_eq!(
        h.lease(p, "feat/new").await.base_commit.as_deref(),
        Some("c0ffee2")
    );

    // Quarantining again picks a unique name.
    let r = h
        .sched
        .reconcile_offline(n1, p, "feat/new", 1, 1, "x".into(), None)
        .await
        .unwrap();
    assert!(
        matches!(r, ReconcileOutcome::Quarantined { ref branch, .. } if branch == "feat/new-offline-dev-laptop-2")
    );

    // Merge blocks park in needs_approval when they finish.
    h.sched.run(merge_block_id).await.unwrap();
    let holder = h.block(merge_block_id).await.target_node_id.unwrap();
    h.status(holder, merge_block_id, BlockStatus::Completed)
        .await;
    assert_eq!(
        h.block(merge_block_id).await.status,
        BlockStatus::NeedsApproval
    );
}

#[tokio::test]
async fn acquire_and_release_lease_rpcs() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let n2 = h.runner("n2").await;
    let p = h.project().await;
    let mut req = nb(p, "feat/l", None, vec![]);
    req.submit = false;
    let local = h.sched.create_block(req.clone()).await.unwrap();
    let other = h.sched.create_block(req).await.unwrap();

    let r = h
        .sched
        .on_request(
            n1,
            DaemonRequest::AcquireLease {
                project_id: p,
                branch: "feat/l".into(),
                block_id: local.id,
            },
        )
        .await
        .unwrap();
    let HubResponse::Lease(l) = r else { panic!() };
    assert_eq!((l.holder_node_id, l.active_count), (Some(n1), 1));
    assert_eq!(h.block(local.id).await.status, BlockStatus::Running);

    let e = h
        .sched
        .on_request(
            n2,
            DaemonRequest::AcquireLease {
                project_id: p,
                branch: "feat/l".into(),
                block_id: other.id,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, rpc_error_codes::NOT_LEASE_HOLDER);

    let r = h
        .sched
        .on_request(
            n1,
            DaemonRequest::ReleaseLease {
                project_id: p,
                branch: "feat/l".into(),
                block_id: local.id,
                lease_epoch: 1,
            },
        )
        .await
        .unwrap();
    let HubResponse::Lease(l) = r else { panic!() };
    assert_eq!(l.active_count, 0);
    // Now n2 may take it.
    assert!(
        h.sched
            .on_request(
                n2,
                DaemonRequest::AcquireLease {
                    project_id: p,
                    branch: "feat/l".into(),
                    block_id: other.id
                }
            )
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn dispatch_failure_rolls_back_and_backs_off() {
    let h = harness().await;
    let node = h.runner("flaky").await;
    h.mock.fail.lock().unwrap().insert(node);
    let p = h.project().await;
    let b = h.new_block(p, "feat/r", Some(node)).await;
    assert_eq!(b.status, BlockStatus::QueuedForLease);
    assert_eq!(h.lease(p, "feat/r").await.active_count, 0);
    assert_eq!(h.mock.starts().len(), 1);
    // Backoff: an immediate pass does not retry.
    h.sched.schedule().await.unwrap();
    assert!(h.mock.starts().is_empty());
    // Explicit Run clears the backoff and retries.
    h.mock.fail.lock().unwrap().clear();
    let b = h.sched.run(b.id).await.unwrap();
    assert_eq!(b.status, BlockStatus::Running);
    assert_eq!(h.lease(p, "feat/r").await.active_count, 1);
}

#[tokio::test]
async fn cancel_releases_lease_and_notifies_node() {
    let h = harness().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/z", Some(node)).await;
    h.mock.take();
    let c = h.sched.cancel(b.id).await.unwrap();
    assert_eq!(c.status, BlockStatus::Failed);
    assert_eq!(h.lease(p, "feat/z").await.active_count, 0);
    assert!(h.mock.take().iter().any(|(n, r)| *n == node
        && matches!(r, HubRequest::CancelBlock { block_id } if *block_id == b.id)));
}

#[tokio::test]
async fn handoff_prompt_snapshot_rebase() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/h", Some(node)).await;
    h.mock.take();

    let (st, out) = srv
        .post(
            &format!("/blocks/{}/actions", b.id),
            json!({"action": "handoff", "to": "codex"}),
        )
        .await;
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["harness"], "codex");
    let sent = h.mock.take();
    let HubRequest::SwitchHarness { to, context, .. } = &sent[0].1 else {
        panic!("{sent:?}")
    };
    assert_eq!(*to, HarnessKind::Codex);
    assert!(
        context.contains("Goal: work on feat/h") && context.contains("do it"),
        "{context}"
    );
    let ev = db::events::latest_of_type(&h.state.db, b.id, SessionEventType::Handoff)
        .await
        .unwrap();
    assert!(ev.is_some());
    let (st, _) = srv
        .post(
            &format!("/blocks/{}/actions", b.id),
            json!({"action": "handoff", "to": "codex"}),
        )
        .await;
    assert_eq!(st, 400);

    // Prompt on a running block is forwarded.
    h.sched.prompt(b.id, "next step".into()).await.unwrap();
    assert!(
        h.mock
            .take()
            .iter()
            .any(|(_, r)| matches!(r, HubRequest::Prompt { text, .. } if text == "next step"))
    );

    let (st, _) = srv
        .post(
            &format!("/blocks/{}/actions", b.id),
            json!({"action": "snapshot"}),
        )
        .await;
    assert_eq!(st, 200);
    assert!(
        h.mock
            .take()
            .iter()
            .any(|(_, r)| matches!(r, HubRequest::Snapshot { .. }))
    );

    // Prompt on a completed block resumes it.
    h.status(node, b.id, BlockStatus::Completed).await;
    h.mock.take();
    h.sched.prompt(b.id, "one more thing".into()).await.unwrap();
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    let starts = h.mock.starts();
    // Only the undelivered prompt is replayed ("next step" was forwarded live).
    assert_eq!(starts[0].1.prompt.as_deref(), Some("one more thing"));

    // Snapshot of a non-running block conflicts.
    h.status(node, b.id, BlockStatus::Completed).await;
    let (st, _) = srv
        .post(
            &format!("/blocks/{}/actions", b.id),
            json!({"action": "snapshot"}),
        )
        .await;
    assert_eq!(st, 409);

    let (st, r) = srv
        .post(
            &format!("/blocks/{}/actions", b.id),
            json!({"action": "rebase"}),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(r["kind"], "merge");
    assert_eq!(r["branch"], "feat/h");
    assert!(r["title"].as_str().unwrap().contains("origin/main"));
}

#[tokio::test]
async fn plan_mode_explode_and_run_here() {
    let h = harness().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let mut req = nb(p, "feat/plan", Some(node), vec![]);
    req.kind = BlockKind::Plan;
    let plan = h.sched.create_block(req).await.unwrap();
    assert!(plan.plan_mode);
    let out = SessionEvent {
        id: SessionEventId::new(),
        block_id: plan.id,
        seq: 0,
        event_type: SessionEventType::AgentMsg,
        payload: SessionPayload::AgentMsg {
            text: "Plan:\n- [ ] Add schema\n- [ ] Write API\n- [x] Tests\nDone.".into(),
            harness: HarnessKind::ClaudeCode,
        },
        created_at: now_ms(),
    };
    h.sched
        .on_event(node, DaemonEvent::SessionEvent(Json(out)))
        .await;
    h.status(node, plan.id, BlockStatus::Completed).await;

    h.sched.explode(plan.id).await.unwrap();
    let blocks = db::blocks::list_for_branch(&h.state.db, p, "feat/plan")
        .await
        .unwrap();
    let items: Vec<&Block> = blocks.iter().filter(|b| b.id != plan.id).collect();
    assert_eq!(
        items.iter().map(|b| b.title.as_str()).collect::<Vec<_>>(),
        ["Add schema", "Write API", "Tests"]
    );
    assert_eq!(items[0].status, BlockStatus::Planned);
    assert_eq!(items[1].status, BlockStatus::Blocked);
    assert_eq!(items[2].status, BlockStatus::Blocked);
    let deps = db::blocks::parents_of(&h.state.db, items[2].id)
        .await
        .unwrap();
    assert_eq!(deps[0].parent_block_id, items[1].id);

    // Run the first; the chain proceeds automatically.
    h.sched.run(items[0].id).await.unwrap();
    h.status(node, items[0].id, BlockStatus::Completed).await;
    assert_eq!(h.block(items[1].id).await.status, BlockStatus::Running);

    // RunHere turns the plan block into an executing block.
    let r = h.sched.run_here(plan.id).await.unwrap();
    assert!(!r.plan_mode);
    assert_eq!(r.status, BlockStatus::Running);

    // Non-plan blocks can't explode.
    assert!(h.sched.explode(items[0].id).await.is_err());
}

#[test]
fn checklist_parsing_fallbacks() {
    use turnout_hub::scheduler::ops::parse_checklist;
    assert_eq!(parse_checklist("1. one\n2) two\nfoo"), ["one", "two"]);
    assert_eq!(parse_checklist("* a\n- b"), ["a", "b"]);
    assert!(parse_checklist("nothing here").is_empty());
}

#[tokio::test]
async fn destroying_a_node_requeues_its_blocks() {
    let h = harness().await;
    let n1 = h.runner("n1").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/d", None).await;
    assert_eq!(b.status, BlockStatus::Running);
    h.sched.destroy(n1).await.unwrap();
    let blk = h.block(b.id).await;
    assert_eq!(
        (blk.status, blk.target_node_id),
        (BlockStatus::QueuedForLease, None)
    );
    let l = h.lease(p, "feat/d").await;
    assert_eq!((l.holder_node_id, l.active_count), (None, 0));
}

#[tokio::test]
async fn failed_destroy_leaves_the_sandbox_as_it_was() {
    let h = harness().await;
    let parent = h.runner("host").await;
    let child = h.runner("box").await;
    let mut n = db::nodes::get(&h.state.db, child).await.unwrap().unwrap();
    n.parent_node_id = Some(parent);
    n.provider_instance = Some("inst-1".into());
    db::nodes::upsert(&h.state.db, &n).await.unwrap();
    h.mock.fail.lock().unwrap().insert(parent);
    assert!(h.sched.destroy(child).await.is_err());
    let n = db::nodes::get(&h.state.db, child).await.unwrap().unwrap();
    assert_eq!(n.status, NodeStatus::Online);
}

#[tokio::test]
async fn chats_move_off_a_node_that_stopped_running_chats() {
    let h = harness().await;
    let old = h.runner("old").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/d", Some(old)).await;
    h.status(old, b.id, BlockStatus::Completed).await;
    // The computer comes back as a provider only.
    let mut n = db::nodes::get(&h.state.db, old).await.unwrap().unwrap();
    n.capabilities = provider_caps();
    db::nodes::upsert(&h.state.db, &n).await.unwrap();
    let c = h.new_block(p, "feat/d", Some(old)).await;
    assert_eq!(c.status, BlockStatus::QueuedForLease);

    let new = h.runner("new").await;
    h.sched.schedule().await.unwrap();
    let c = h.block(c.id).await;
    assert_eq!(
        (c.status, c.target_node_id),
        (BlockStatus::Running, Some(new))
    );
}

#[tokio::test]
async fn tick_expires_stale_nodes() {
    let h = harness().await;
    let n = h.runner("n").await;
    sqlx::query("UPDATE nodes SET last_seen_at = 1")
        .execute(&h.state.db)
        .await
        .unwrap();
    h.sched.tick().await.unwrap();
    assert_eq!(
        db::nodes::get(&h.state.db, n)
            .await
            .unwrap()
            .unwrap()
            .status,
        NodeStatus::Offline
    );
}

#[tokio::test]
async fn sandbox_chats_never_move_onto_a_computer_by_themselves() {
    let h = harness().await;
    let host = h.runner("laptop").await;
    let pve = h.join("pve", None, provider_caps()).await;
    let vm = h.join("vm", Some(pve), runner_caps()).await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/vm", Some(vm)).await;
    h.sched.remove_node(vm).await.unwrap();
    h.sched.schedule().await.unwrap();
    assert_eq!(h.block(b.id).await.status, BlockStatus::QueuedForLease);
    // Follow-up work on the branch without a fixed node stays out too.
    let c = h.new_block(p, "feat/vm", None).await;
    assert_eq!(h.block(c.id).await.status, BlockStatus::QueuedForLease);

    let vm2 = h.join("vm2", Some(pve), runner_caps()).await;
    h.sched.schedule().await.unwrap();
    for id in [b.id, c.id] {
        let b = h.block(id).await;
        assert_eq!(
            (b.status, b.target_node_id),
            (BlockStatus::Running, Some(vm2))
        );
    }
    // Choosing the computer is still possible.
    let d = h.new_block(p, "feat/other", Some(host)).await;
    assert_eq!(d.status, BlockStatus::Running);
}

#[tokio::test]
async fn sandboxes_only_get_the_logins_their_chats_use() {
    let h = harness().await;
    let srv = h.serve().await;
    let pve = h.join("pve", None, provider_caps()).await;
    let vm = h.join("vm", Some(pve), runner_caps()).await;
    let mut ids = vec![];
    for agent in ["claude_code", "codex"] {
        let (_, m) = srv
            .post(
                "/harness-profiles",
                json!({"name": agent, "secret": HarnessProfileSecret::default(),
                       "bind_harnesses": [agent]}),
            )
            .await;
        ids.push(m["id"].as_str().unwrap().parse().unwrap());
    }
    let p = h.project().await;
    h.new_block(p, "feat/vm", Some(vm)).await; // Claude Code
    let fetch = |profile_id| {
        h.sched
            .on_request(vm, DaemonRequest::FetchHarnessProfile { profile_id })
    };
    assert!(fetch(ids[0]).await.is_ok());
    assert!(fetch(ids[1]).await.is_err());
}

#[tokio::test]
async fn sandboxed_target_defaults_to_bypass() {
    let h = harness().await;
    let host = h.join("pve", None, provider_caps()).await;
    let child = h.join("vm", Some(host), runner_caps()).await;
    let n = db::nodes::get(&h.state.db, child).await.unwrap().unwrap();
    assert_eq!(
        (n.isolation_tier, n.parent_node_id),
        (IsolationTier::Sandboxed, Some(host))
    );
    let p = h.project().await;
    let b = h.new_block(p, "feat/vm", Some(child)).await;
    assert_eq!(b.permission_mode, PermissionMode::Bypass);
    let ws = db::workspaces::get(&h.state.db, child, p, "feat/vm")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::Clone);
}

// ---------------------------------------------------------------------------
// Phase 2 integration: project delete/sync, node drain, root fallback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn project_delete_and_sync_api() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "gone", "origin_url": null, "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    let id = p["id"].as_str().unwrap().to_owned();
    let pid: ProjectId = id.parse().unwrap();

    // No origin / GitHub: sync is a successful no-op.
    let (st, s) = srv.post(&format!("/projects/{id}/sync"), json!({})).await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["github_synced"], false);
    assert_eq!(s["updated_branches"], json!([]));

    // A running block blocks deletion.
    let node = h.runner("laptop").await;
    let b = h.new_block(pid, "feat", Some(node)).await;
    h.status(node, b.id, BlockStatus::Running).await;
    let r = srv
        .http
        .delete(srv.url(&format!("/projects/{id}")))
        .bearer_auth(STATIC_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);

    // Finished: the node keeps the (idle) lease, which must not block deletion.
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.lease(pid, "feat").await.holder_node_id, Some(node));
    let (st, r) = srv
        .patch(&format!("/projects/{id}"), json!({"name": " renamed "}))
        .await;
    assert_eq!((st, &r["name"]), (200, &json!("renamed")));
    let r = srv
        .http
        .delete(srv.url(&format!("/projects/{id}")))
        .bearer_auth(STATIC_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (st, _) = srv.get(&format!("/projects/{id}")).await;
    assert_eq!(st, 404);
    assert!(db::blocks::get(&h.state.db, b.id).await.unwrap().is_none());
    assert!(!h.state.repos.bare_path(pid).exists());
}

#[tokio::test]
async fn node_drain_stops_new_placements() {
    let h = harness().await;
    let srv = h.serve().await;
    let n = h.runner("laptop").await;
    let (st, node) = srv.post(&format!("/nodes/{n}/drain"), json!({})).await;
    assert_eq!(st, 200, "{node}");
    assert_eq!(node["status"], "draining");
    // Idempotent.
    let (st, node) = srv.post(&format!("/nodes/{n}/drain"), json!({})).await;
    assert_eq!((st, node["status"].as_str()), (200, Some("draining")));
    let (st, _) = srv
        .post(&format!("/nodes/{}/drain", NodeId::new()), json!({}))
        .await;
    assert_eq!(st, 404);

    // No other node: a new block waits instead of landing on the draining node.
    h.mock.take();
    let p = h.project().await;
    let b = h.new_block(p, "main", None).await;
    h.sched.schedule().await.unwrap();
    assert!(h.mock.starts().is_empty());
    assert_eq!(h.block(b.id).await.status, BlockStatus::QueuedForLease);

    // A fresh runner picks it up.
    let m = h.runner("server").await;
    h.sched.schedule().await.unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(starts[0].0, m);
}

#[tokio::test]
async fn root_fallback_serves_spa_but_not_api() {
    let h = harness().await;
    let dist = h._dir.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<html>turnout</html>").unwrap();
    let mut cfg = (*h.state.config).clone();
    cfg.web_dist = Some(dist);
    let mut state = h.state.clone();
    state.config = Arc::new(cfg);
    let app = api::router_with(state, h.sched.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();

    for path in ["/", "/projects/abc"] {
        let r = http
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "{path}");
        assert!(r.text().await.unwrap().contains("turnout"));
    }
    let r = http
        .get(format!("http://{addr}/assets/missing.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    // Unknown API paths never fall back to the SPA shell.
    let r = http
        .get(format!("http://{addr}/api/v1/does-not-exist"))
        .bearer_auth(STATIC_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    let r = http
        .get(format!("http://{addr}/api/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
}

// ---------------------------------------------------------------------------
// Merging branches
// ---------------------------------------------------------------------------

/// Commit `files` on `branch` of the project's mirror (forked from `from` if new).
async fn push_commit(h: &H, p: ProjectId, branch: &str, from: &str, files: &[(&str, &str)]) {
    let dir = tempfile::tempdir().unwrap();
    let bare = h.state.repos.bare_path(p).display().to_string();
    let wt = dir.path().join("wt");
    git(dir.path(), &["clone", "-q", &bare, "wt"]).await;
    let exists = h.state.repos.list_branches(p).await.unwrap();
    if exists.contains_key(branch) {
        git(&wt, &["checkout", "-q", branch]).await;
    } else {
        let start = format!("origin/{from}");
        git(&wt, &["checkout", "-q", "-b", branch, &start]).await;
    }
    for (path, text) in files {
        std::fs::write(wt.join(path), text).unwrap();
    }
    git(&wt, &["add", "-A"]).await;
    let msg = format!("work on {branch}");
    git(&wt, &["commit", "-qm", &msg]).await;
    git(&wt, &["push", "-q", "origin", branch]).await;
}

async fn api_project(s: &Srv) -> ProjectId {
    let (st, p) = s.post("/projects", json!({"name": "app"})).await;
    assert_eq!(st, 200, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

fn lane<'a>(graph: &'a Value, branch: &str) -> &'a Value {
    graph["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["branch"] == branch)
        .unwrap()
}

#[tokio::test]
async fn merge_commits_leftovers_then_merges_and_marks_chats() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    push_commit(&h, p, "feat", "main", &[("b.txt", "new\nfile\n")]).await;
    let chat = h.new_block(p, "feat", Some(node)).await;
    h.mock.take();

    let (st, c) = s
        .get(&format!(
            "/projects/{p}/branches/compare?head=feat&base=main"
        ))
        .await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["status"], "fast_forward");
    assert_eq!(c["commits"], json!(["work on feat"]));
    assert_eq!(
        c["files"],
        json!([{"path": "b.txt", "added": 2, "deleted": 0}])
    );
    assert!(
        c["blocked"]
            .as_str()
            .unwrap()
            .contains("still working on feat")
    );

    // A working chat blocks the merge.
    let req = json!({"head": "feat", "base": "main"});
    let (st, e) = s
        .post(&format!("/projects/{p}/branches/merge"), req.clone())
        .await;
    assert_eq!(st, 409, "{e}");
    h.status(node, chat.id, BlockStatus::Completed).await;

    // Uncommitted work (latest snapshot) shows up in the preview.
    let lease = h.lease(p, "feat").await;
    let blob = h.put_blob(b"wip").await;
    let manifest = CasManifest {
        branch: "feat".into(),
        files: [("wip.txt".to_string(), blob)].into(),
        ..Default::default()
    };
    h.sched
        .commit_cas(node, p, lease.lease_epoch, manifest)
        .await
        .unwrap();
    let (_, c) = s
        .get(&format!(
            "/projects/{p}/branches/compare?head=feat&base=main"
        ))
        .await;
    assert_eq!(c["blocked"], Value::Null);
    assert_eq!(c["uncommitted"][0]["files"], json!(["wip.txt"]));
    assert_eq!(c["uncommitted"][0]["node_name"], "laptop");

    let (st, r) = s
        .post(&format!("/projects/{p}/branches/merge"), req.clone())
        .await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");
    assert!(
        h.mock.take().iter().any(|(n, r)| *n == node
            && matches!(r, HubRequest::CommitBranch { branch, .. } if branch == "feat")),
        "asked the node to commit leftovers"
    );
    let heads = h.state.repos.list_branches(p).await.unwrap();
    assert_eq!(heads["main"], heads["feat"]);
    assert_eq!(h.block(chat.id).await.status, BlockStatus::Merged);

    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    assert_eq!(lane(&g, "feat")["merged_into"]["base"], "main");
    assert_eq!(lane(&g, "main")["merged_into"], Value::Null);
    assert_eq!(g["branches"], json!(["feat", "main"]));

    let (_, r) = s.post(&format!("/projects/{p}/branches/merge"), req).await;
    assert_eq!(r["outcome"], "up_to_date");

    // New work on the branch: not merged any more. Diverged but clean: merge commit.
    push_commit(&h, p, "feat", "main", &[("c.txt", "more\n")]).await;
    push_commit(&h, p, "main", "main", &[("a.txt", "two\n")]).await;
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    assert_eq!(lane(&g, "feat")["merged_into"], Value::Null);
    let (_, r) = s
        .post(
            &format!("/projects/{p}/branches/merge"),
            json!({"head": "feat", "base": "main", "message": "Ship it"}),
        )
        .await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let bare = h.state.repos.bare_path(p);
    assert_eq!(
        git(&bare, &["log", "-1", "--format=%s %P", "main"])
            .await
            .split(' ')
            .count(),
        4
    );
    assert_eq!(git(&bare, &["show", "main:c.txt"]).await.trim(), "more");
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await.trim(), "two");
}

#[tokio::test]
async fn merge_conflicts_are_resolved_by_a_chat_and_approval_merges() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "base\n")]).await;
    push_commit(&h, p, "feat", "main", &[("a.txt", "feat\n")]).await;
    push_commit(&h, p, "main", "main", &[("a.txt", "main\n")]).await;
    let before = h.state.repos.list_branches(p).await.unwrap();

    let url = format!("/projects/{p}/branches/merge");
    let (_, r) = s.post(&url, json!({"head": "feat", "base": "main"})).await;
    assert_eq!(r["outcome"], "conflicts");
    assert_eq!(r["conflicts"], json!(["a.txt"]));
    assert_eq!(r["chat"], Value::Null);
    assert_eq!(h.state.repos.list_branches(p).await.unwrap(), before);

    let (_, r) = s
        .post(
            &url,
            json!({"head": "feat", "base": "main", "resolve_with_agent": true}),
        )
        .await;
    let chat: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r["chat"]["branch"], "feat");
    let starts = h.mock.starts();
    assert!(
        starts[0]
            .1
            .prompt
            .as_deref()
            .unwrap()
            .contains("git merge turnout/main")
    );
    h.status(node, chat, BlockStatus::Completed).await;
    assert_eq!(h.block(chat).await.status, BlockStatus::NeedsApproval);

    // Agent didn't actually resolve it: approving explains that and changes nothing.
    let approve = json!({"action": "approve", "request_id": null, "choice": null});
    let (st, e) = s
        .post(&format!("/blocks/{chat}/actions"), approve.clone())
        .await;
    assert_eq!(st, 409, "{e}");
    assert!(e["message"].as_str().unwrap().contains("a.txt"));
    assert_eq!(h.block(chat).await.status, BlockStatus::NeedsApproval);

    // Replying instead of approving continues the chat.
    let (st, _) = s
        .post(&format!("/blocks/{chat}/prompt"), json!({"text": "do it"}))
        .await;
    assert_eq!(st, 200);
    assert_eq!(h.mock.starts()[0].1.prompt.as_deref(), Some("do it"));

    // Now the branch contains main, with the conflict resolved.
    let dir = tempfile::tempdir().unwrap();
    let bare = h.state.repos.bare_path(p).display().to_string();
    git(dir.path(), &["clone", "-q", "-b", "feat", &bare, "wt"]).await;
    let wt = dir.path().join("wt");
    git(
        &wt,
        &["merge", "-q", "-s", "ours", "--no-edit", "origin/main"],
    )
    .await;
    git(&wt, &["push", "-q", "origin", "feat"]).await;
    h.status(node, chat, BlockStatus::Completed).await;
    let (st, b) = s.post(&format!("/blocks/{chat}/actions"), approve).await;
    assert_eq!((st, &b["status"]), (200, &json!("merged")), "{b}");
    let heads = h.state.repos.list_branches(p).await.unwrap();
    assert_eq!(heads["main"], heads["feat"]);
}

#[tokio::test]
async fn push_updates_a_local_folder_origin() {
    let h = harness().await;
    let s = h.serve().await;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q", "-b", "main"]).await;
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(repo, &["add", "-A"]).await;
    git(repo, &["commit", "-qm", "first"]).await;
    let (_, p) = s
        .post(
            "/projects",
            json!({"name": "local", "origin_url": repo.display().to_string()}),
        )
        .await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    push_commit(&h, p, "main", "main", &[("a.txt", "two\n")]).await;

    let url = format!("/projects/{p}/branches/push");
    let (st, r) = s.post(&url, json!({"branch": "main"})).await;
    assert_eq!(st, 200, "{r}");
    // `main` is checked out there: its files follow.
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "two\n"
    );
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    assert_eq!(lane(&g, "main")["on_origin"], true);

    let plain = api_project(&s).await;
    let (st, e) = s
        .post(
            &format!("/projects/{plain}/branches/push"),
            json!({"branch": "main"}),
        )
        .await;
    assert_eq!(st, 409);
    assert!(e["message"].as_str().unwrap().contains("no origin"));
}

#[tokio::test]
async fn agent_access_edits_single_entries_and_never_returns_values() {
    let h = harness().await;
    let s = h.serve().await;
    let (st, all) = s.get("/agent-access").await;
    assert_eq!(st, 200);
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .all(|a| a["profile_name"].is_null())
    );

    let (st, a) = s
        .patch(
            "/agent-access/claude_code",
            json!({
                "env": {"ANTHROPIC_API_KEY": "sk-secret", "OTHER": "x"},
                "files": {".claude/settings.json": "{\"hidden\":1}"},
                "mcp_servers": {"fs": {"command": "mcp-fs", "env": {"T": "mcp-secret"}}},
                "instructions": "Be brief"
            }),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["env"], json!(["ANTHROPIC_API_KEY", "OTHER"]));
    assert_eq!(a["files"], json!([".claude/settings.json"]));
    assert_eq!(a["mcp_servers"], json!(["fs"]));
    assert_eq!(a["instructions"], "Be brief");
    for hidden in ["sk-secret", "hidden", "mcp-secret"] {
        assert!(!a.to_string().contains(hidden), "{a}");
    }

    // Removing one entry keeps the rest.
    let (_, a) = s
        .patch("/agent-access/claude_code", json!({"env": {"OTHER": null}}))
        .await;
    assert_eq!(a["env"], json!(["ANTHROPIC_API_KEY"]));
    assert_eq!(a["files"], json!([".claude/settings.json"]));
    let id = db::harness::binding_for(&h.state.db, HarnessKind::ClaudeCode)
        .await
        .unwrap()
        .unwrap();
    let blob = db::harness::get_blob(&h.state.db, id)
        .await
        .unwrap()
        .unwrap();
    let key = crypto::SecretKey::from_hex(&"ab".repeat(32)).unwrap();
    let secret = crypto::decrypt_profile(&key, id, &blob).unwrap();
    assert_eq!(secret.env["ANTHROPIC_API_KEY"], "sk-secret");

    for bad in [
        json!({"env": {"1BAD-NAME": "x"}}),
        json!({"files": {"../../etc/passwd": "x"}}),
        json!({"files": {"/etc/passwd": "x"}}),
        json!({"mcp_servers": {"x": "not an object"}}),
    ] {
        assert_eq!(s.patch("/agent-access/claude_code", bad).await.0, 400);
    }
    assert_eq!(s.patch("/agent-access/nope", json!({})).await.0, 400);

    // Single entries can be looked at, without their secrets.
    let entry = |q: &str| format!("/agent-access/claude_code/entry?{q}");
    let (st, e) = s.get(&entry("kind=mcp_server&name=fs")).await;
    assert_eq!((st, &e["masked"]), (200, &json!(true)), "{e}");
    let text = e["content"].as_str().unwrap();
    assert!(text.contains("mcp-fs") && !text.contains("mcp-secret"));
    let (_, e) = s.get(&entry("kind=variable&name=ANTHROPIC_API_KEY")).await;
    assert_eq!(e["content"], Value::Null);
    assert_eq!(s.get(&entry("kind=file&name=nope")).await.0, 404);

    // A node that doesn't answer properly is reported as such, not as in sync.
    let n = h.join("laptop", None, runner_caps()).await;
    let (st, r) = s.get("/agent-access/claude_code/sync").await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["nodes"][0]["node_id"], json!(n));
    assert_eq!(r["nodes"][0]["reachable"], false);
    assert_eq!(r["nodes"][0]["entries"], json!([]));
}

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

/// A repository with `a.txt` committed on `main`.
async fn repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]).await;
    commit(dir, "a.txt", "one\n").await;
}

async fn commit(dir: &std::path::Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]).await;
    git(dir, &["commit", "-qm", &format!("edit {file}")]).await;
}

async fn import(s: &Srv, origin: &std::path::Path) -> ProjectId {
    let body = json!({"name": "imported", "origin_url": origin.display().to_string()});
    let (st, p) = s.post("/projects", body).await;
    assert_eq!(st, 200, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

impl H {
    async fn graph(&self, s: &Srv, p: ProjectId) -> Value {
        let (st, g) = s.get(&format!("/projects/{p}/graph")).await;
        assert_eq!(st, 200, "{g}");
        g
    }

    /// Wait until `ok`, for what the Hub does in the background.
    async fn until(&self, what: &str, ok: impl AsyncFn() -> bool) {
        for _ in 0..200 {
            if ok().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("timed out: {what}");
    }

    async fn until_status(&self, id: BlockId, status: BlockStatus) {
        self.until(&format!("{status}"), async || {
            self.block(id).await.status == status
        })
        .await;
    }
}

fn names(graph: &Value) -> Vec<&str> {
    let mut v: Vec<&str> = graph["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["branch"].as_str().unwrap())
        .collect();
    v.sort();
    v
}

async fn events_until_changed(rx: &mut tokio::sync::broadcast::Receiver<ServerEvent>) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !matches!(
            rx.recv().await.unwrap(),
            ServerEvent::BranchesChanged { .. }
        ) {}
    })
    .await
    .expect("BranchesChanged");
}

#[tokio::test]
async fn graph_has_every_branch_of_a_folder_and_of_its_remote() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let (github, folder) = (tmp.path().join("github"), tmp.path().join("folder"));
    repo(&github).await;
    git(&github, &["branch", "remote-only"]).await;
    git(tmp.path(), &["clone", "-q", "github", "folder"]).await;
    git(&folder, &["branch", "mine"]).await;
    // Newer than what the folder knows.
    git(&github, &["checkout", "-q", "-b", "brand/new"]).await;
    commit(&github, "n.txt", "n\n").await;
    let refs = async || git(&folder, &["for-each-ref"]).await;
    let before = refs().await;

    let p = import(&s, &folder).await;
    let mut rx = h.state.events.subscribe();
    let g = h.graph(&s, p).await;
    assert_eq!(names(&g), ["main", "mine", "remote-only"]);
    let l = lane(&g, "remote-only");
    assert_eq!(
        (&l["on_hub"], &l["on_origin"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(l["tip"]["subject"], "edit a.txt");
    assert_eq!(l["tip"]["on_origin"], true);
    assert_eq!(
        (&l["created_at"], &l["dirty"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(l["last_activity_at"], l["tip"]["committed_at"]);
    assert_eq!(lane(&g, "main")["on_hub"], true);
    assert_eq!(g["branches"], json!(["main"]));

    // Opening the project asked the folder's remote in the background.
    events_until_changed(&mut rx).await;
    assert_eq!(
        names(&h.graph(&s, p).await),
        ["brand/new", "main", "mine", "remote-only"]
    );

    // Browsing needs no copy; a chat makes one, and one of what it forks from.
    let (st, t) = s
        .get(&format!("/projects/{p}/code/files?branch=brand/new"))
        .await;
    assert_eq!(
        (st, t["entries"].as_array().unwrap().len()),
        (200, 2),
        "{t}"
    );
    let node = h.runner("laptop").await;
    let chat = h
        .sched
        .create_block(NewBlock {
            parent_branch: Some("remote-only".into()),
            ..nb(p, "fork", Some(node), vec![])
        })
        .await
        .unwrap();
    let heads = h.state.repos.list_branches(p).await.unwrap();
    assert_eq!(heads.keys().collect::<Vec<_>>(), ["main", "remote-only"]);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "fork")["parent_branch"], "remote-only");
    assert_eq!(lane(&g, "fork")["created_at"], chat.created_at);

    // Merging one that only origin has.
    let (st, r) = s
        .post(
            &format!("/projects/{p}/branches/merge"),
            json!({"head": "brand/new", "base": "main"}),
        )
        .await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");

    // Deleted there: gone here, unless something was done with it.
    git(&github, &["checkout", "-q", "main"]).await;
    git(&github, &["branch", "-D", "brand/new"]).await;
    git(&folder, &["branch", "-D", "mine"]).await;
    let (st, r) = s.post(&format!("/projects/{p}/sync"), json!({})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(
        names(&h.graph(&s, p).await),
        ["fork", "main", "remote-only"]
    );
    // The folder was only read (apart from deleting `mine` above).
    let after = refs().await;
    let kept: Vec<&str> = before.lines().filter(|l| !l.ends_with("/mine")).collect();
    assert_eq!(after.lines().collect::<Vec<_>>(), kept);

    // Its remote can't be reached: the last known branches stay.
    std::fs::rename(&github, tmp.path().join("moved")).unwrap();
    let (st, _) = s.post(&format!("/projects/{p}/sync"), json!({})).await;
    assert_eq!(st, 200);
    assert!(names(&h.graph(&s, p).await).contains(&"remote-only"));
}

#[tokio::test]
async fn graph_shows_uncommitted_work_like_the_code_page() {
    let c = Code::new(&[("a.txt", "one\n"), ("b.txt", "b\n")]).await;
    let dirty = async || lane(&c.h.graph(&c.s, c.p).await, "main")["dirty"].clone();
    assert_eq!(dirty().await, Value::Null);
    let base = c.tip("main").await;
    let m = c
        .manifest(
            &base,
            &[("a.txt", b"two\n")],
            &["b.txt"],
            &[(".env", b"X=1")],
        )
        .await;
    let mut rx = c.h.state.events.subscribe();
    c.h.sched.commit_cas(c.node, c.p, c.epoch, m).await.unwrap();
    events_until_changed(&mut rx).await;
    let d = dirty().await;
    assert_eq!(
        (&d["files"], &d["node_name"]),
        (&json!(2), &json!("laptop"))
    );
    assert_eq!(d["node_online"], true);
    // Committed since: the tip moved, the snapshot didn't.
    push_commit(&c.h, c.p, "main", "main", &[("a.txt", "two\n")]).await;
    assert_eq!(dirty().await["files"], 1);
    // Only an env file is left.
    let m = c
        .manifest(&c.tip("main").await, &[], &[], &[(".env", b"X=2")])
        .await;
    c.h.sched.commit_cas(c.node, c.p, c.epoch, m).await.unwrap();
    assert_eq!(dirty().await, Value::Null);
}

#[tokio::test]
async fn branches_are_created_without_a_chat() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path()).await;
    git(tmp.path(), &["checkout", "-q", "-b", "dev"]).await;
    commit(tmp.path(), "d.txt", "d\n").await;
    git(tmp.path(), &["checkout", "-q", "main"]).await;
    let p = import(&s, tmp.path()).await;
    let url = format!("/projects/{p}/branches");

    let (st, l) = s
        .post(&url, json!({"name": " feat/x ", "from": "dev"}))
        .await;
    assert_eq!(st, 200, "{l}");
    assert_eq!(
        (&l["branch"], &l["parent_branch"]),
        (&json!("feat/x"), &json!("dev"))
    );
    assert_eq!(
        (&l["on_hub"], &l["on_origin"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(l["tip"]["subject"], "edit d.txt");
    assert!(l["created_at"].as_i64().unwrap() > 0);
    assert_eq!(l["last_activity_at"], l["created_at"]);

    for (name, from, want) in [
        ("feat/x", "main", 409),
        ("dev", "main", 409),  // only on origin
        ("feat", "main", 409), // `feat/x` is in the way
        ("dev/y", "main", 409),
        ("ok", "nope", 404),
        ("bad name", "main", 400),
        ("-x", "main", 400),
        ("HEAD", "main", 400),
        ("", "main", 400),
    ] {
        let (st, e) = s.post(&url, json!({"name": name, "from": from})).await;
        assert_eq!(st, want, "{name}: {e}");
    }
    // A later chat keeps the parent.
    let b = h.new_block(p, "feat/x", None).await;
    assert_eq!(b.parent_branch.as_deref(), Some("dev"));
}

#[tokio::test]
async fn branches_from_nodes_never_overwrite() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let (a, b) = (h.runner("laptop").await, h.runner("server").await);
    push_commit(&h, p, "main", "main", &[("a.txt", "1\n")]).await;
    push_commit(&h, p, "feat", "main", &[("f.txt", "1\n")]).await;
    let bare = h.state.repos.bare_path(p);
    let heads = async || h.state.repos.list_branches(p).await.unwrap();
    // What a node's push does, then what the transport does with it.
    let offer = async |node: NodeId, branch: &str, sha: &str| {
        let before = heads().await;
        let r = format!("refs/turnout/incoming/{node}/{branch}");
        git(&bare, &["update-ref", &r, sha]).await;
        turnout_hub::branches::received(&h.state, p, node, &before)
            .await
            .unwrap();
        assert!(
            git(&bare, &["for-each-ref", "refs/turnout/incoming"])
                .await
                .is_empty()
        );
        heads().await.get(branch).map(String::as_str) == Some(sha)
    };
    let child = async |of: &str| {
        let tree = format!("{of}^{{tree}}");
        let args = ["commit-tree", "-m", "c", "-p", of, &tree];
        git(&bare, &args).await.trim().to_owned()
    };
    let (main, feat) = (heads().await["main"].clone(), heads().await["feat"].clone());

    let one = child(&feat).await;
    assert!(offer(a, "from-agent", &one).await);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "from-agent")["parent_branch"], "feat");
    assert!(lane(&g, "from-agent")["created_at"].is_i64());

    let two = child(&one).await;
    assert!(offer(a, "from-agent", &two).await, "fast-forward");
    assert!(!offer(a, "from-agent", &main).await, "would go back");
    assert!(
        !offer(a, "from-agent", &child(&feat).await).await,
        "diverged"
    );
    let merged = child(&main).await;
    let vm = h.runner("vm").await;
    sqlx::query("UPDATE nodes SET isolation_tier = 'sandboxed' WHERE id = ?")
        .bind(vm.to_string())
        .execute(&h.state.db)
        .await
        .unwrap();
    assert!(!offer(vm, "main", &merged).await, "default branch, sandbox");
    assert!(offer(a, "main", &merged).await, "default branch, computer");
    assert!(!offer(a, "feat/x", &one).await, "name clash");
    // Another node works on it.
    h.new_block(p, "from-agent", Some(b)).await;
    let three = child(&two).await;
    assert!(!offer(a, "from-agent", &three).await);
    assert!(offer(b, "from-agent", &three).await);
}

/// `main` and `feat` both changed `a.txt`.
async fn conflicting(h: &H, s: &Srv) -> ProjectId {
    let p = api_project(s).await;
    push_commit(h, p, "main", "main", &[("a.txt", "base\n")]).await;
    push_commit(h, p, "feat", "main", &[("a.txt", "feat\n")]).await;
    push_commit(h, p, "main", "main", &[("a.txt", "main\n")]).await;
    p
}

/// What the agent does: merge `theirs` into `branch`, leaving `text` in the file.
async fn agent_merges(h: &H, p: ProjectId, branch: &str, theirs: &str, text: &str) {
    let dir = tempfile::tempdir().unwrap();
    let bare = h.state.repos.bare_path(p).display().to_string();
    git(dir.path(), &["clone", "-q", "-b", branch, &bare, "wt"]).await;
    let wt = dir.path().join("wt");
    git(&wt, &["fetch", "-q", "origin", theirs]).await;
    git(
        &wt,
        &["merge", "-q", "--no-commit", "-s", "ours", "FETCH_HEAD"],
    )
    .await;
    commit(&wt, "a.txt", text).await;
    git(&wt, &["push", "-q", "origin", branch]).await;
}

/// The last note of the Hub in a chat.
async fn note(h: &H, id: BlockId) -> String {
    let ev = db::events::latest_of_type(&h.state.db, id, SessionEventType::ToolCall)
        .await
        .unwrap()
        .expect("a note");
    match ev.payload {
        SessionPayload::ToolCall { raw, .. } => raw["output"].as_str().unwrap().to_owned(),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn auto_finish_merges_once_the_agent_really_resolved_it() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let node = h.runner("laptop").await;
    let url = format!("/projects/{p}/branches/merge");
    let req = json!({"head": "feat", "base": "main", "resolve_with_agent": true,
                     "harness": "codex", "auto_finish": true});
    let (st, r) = s.post(&url, req.clone()).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["chat"]["harness"], "codex");
    let chat: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();

    // Asking again returns the chat that is on it.
    let (st, again) = s.post(&url, req).await;
    assert_eq!(
        (st, &again["chat"]["id"]),
        (200, &r["chat"]["id"]),
        "{again}"
    );
    assert_eq!(again["conflicts"], json!(["a.txt"]));

    // Turn over, nothing merged.
    let main = h.state.repos.list_branches(p).await.unwrap()["main"].clone();
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::NeedsApproval).await;
    assert!(
        note(&h, chat)
            .await
            .contains("doesn't contain the latest main")
    );

    // Merged, but with the markers in it.
    let reply = async || {
        let body = json!({"text": "go on"});
        let (st, e) = s.post(&format!("/blocks/{chat}/prompt"), body).await;
        assert_eq!(st, 200, "{e}");
        assert_eq!(h.block(chat).await.status, BlockStatus::Running);
    };
    reply().await;
    let marked = "<<<<<<< HEAD\nfeat\n=======\nmain\n>>>>>>> main\n";
    agent_merges(&h, p, "feat", "main", marked).await;
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::NeedsApproval).await;
    assert!(
        note(&h, chat)
            .await
            .starts_with("there are still conflict markers in a.txt")
    );
    assert_eq!(h.state.repos.list_branches(p).await.unwrap()["main"], main);

    // Resolved.
    reply().await;
    push_commit(&h, p, "feat", "main", &[("a.txt", "both\n")]).await;
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::Merged).await;
    let heads = h.state.repos.list_branches(p).await.unwrap();
    assert_eq!(heads["main"], heads["feat"]);
    assert_eq!(
        lane(&h.graph(&s, p).await, "feat")["merged_into"]["base"],
        "main"
    );
}

#[tokio::test]
async fn auto_finish_asks_again_when_the_base_moved_but_not_forever() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let node = h.runner("laptop").await;
    let (_, r) = s
        .post(
            &format!("/projects/{p}/branches/merge"),
            json!({"head": "feat", "base": "main", "resolve_with_agent": true, "auto_finish": true}),
        )
        .await;
    let chat: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    h.mock.take();
    for round in 0..3 {
        agent_merges(&h, p, "feat", "main", &format!("resolved {round}\n")).await;
        push_commit(
            &h,
            p,
            "main",
            "main",
            &[("a.txt", &format!("moved {round}\n"))],
        )
        .await;
        h.status(node, chat, BlockStatus::Completed).await;
        if round < 2 {
            h.until("the agent is asked again", async || {
                let sent = h.mock.starts();
                sent.iter().any(|(_, s)| {
                    s.prompt
                        .as_deref()
                        .unwrap_or_default()
                        .contains("`main` got new commits")
                })
            })
            .await;
            assert_eq!(h.block(chat).await.status, BlockStatus::Running);
        }
    }
    h.until_status(chat, BlockStatus::NeedsApproval).await;
    assert!(note(&h, chat).await.contains("keeps changing"));

    // Moved, but without a new conflict: just merged.
    s.post(&format!("/blocks/{chat}/prompt"), json!({"text": "again"}))
        .await;
    agent_merges(&h, p, "feat", "main", "final\n").await;
    push_commit(&h, p, "main", "main", &[("other.txt", "x\n")]).await;
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::Merged).await;
    let bare = h.state.repos.bare_path(p);
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await, "final");
    assert_eq!(git(&bare, &["show", "main:other.txt"]).await, "x");
}

#[tokio::test]
async fn pull_fast_forwards_merges_or_asks_an_agent() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path();
    repo(origin).await;
    let p = import(&s, origin).await;
    let node = h.runner("laptop").await;
    let url = format!("/projects/{p}/branches/pull");
    let pull = async |extra: Value| {
        let mut body = json!({"branch": "main"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        s.post(&url, body).await
    };
    let bare = h.state.repos.bare_path(p);
    let hub_main = async |f: &str| git(&bare, &["show", &format!("main:{f}")]).await;

    // Nobody works on it.
    commit(origin, "o.txt", "1\n").await;
    let (st, r) = pull(json!({})).await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");
    assert_eq!(hub_main("o.txt").await, "1");
    assert_eq!(pull(json!({})).await.1["outcome"], "up_to_date");

    // Checked out on a node: refused while a chat works, then its worktree follows.
    let chat = h.new_block(p, "main", Some(node)).await;
    commit(origin, "o.txt", "2\n").await;
    let (st, e) = pull(json!({})).await;
    assert_eq!(st, 409, "{e}");
    h.status(node, chat.id, BlockStatus::Completed).await;
    h.mock.take();
    let (_, r) = pull(json!({})).await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let sent: Vec<HubRequest> = h.mock.take().into_iter().map(|(_, r)| r).collect();
    assert!(matches!(&sent[0], HubRequest::CommitBranch { branch, .. } if branch == "main"));
    assert!(matches!(&sent[1], HubRequest::FastForward { commit, .. } if r["commit"] == **commit));
    assert_eq!(h.block(chat.id).await.status, BlockStatus::Completed);

    // Both moved. Pushing says what to do.
    push_commit(&h, p, "main", "main", &[("h.txt", "hub\n")]).await;
    commit(origin, "o.txt", "3\n").await;
    let (st, e) = s
        .post(
            &format!("/projects/{p}/branches/push"),
            json!({"branch": "main"}),
        )
        .await;
    assert_eq!(st, 409);
    assert!(e["message"].as_str().unwrap().contains("Pull them"), "{e}");
    let (_, r) = pull(json!({})).await;
    assert_eq!(r["outcome"], "merged", "{r}");
    assert_eq!(
        (hub_main("o.txt").await, hub_main("h.txt").await),
        ("3".into(), "hub".into())
    );

    // Conflicts.
    push_commit(&h, p, "main", "main", &[("a.txt", "hub\n")]).await;
    commit(origin, "a.txt", "origin\n").await;
    let (_, r) = pull(json!({})).await;
    assert_eq!(
        (&r["outcome"], &r["chat"]),
        (&json!("conflicts"), &Value::Null)
    );
    h.mock.take();
    let (_, r) = pull(json!({"resolve_with_agent": true, "auto_finish": true})).await;
    let id: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    let starts = h.mock.starts();
    let prompt = starts[0].1.prompt.as_deref().unwrap();
    assert!(
        prompt.contains("git fetch turnout refs/remotes/origin/main"),
        "{prompt}"
    );
    let (_, again) = pull(json!({"resolve_with_agent": true})).await;
    assert_eq!(again["chat"]["id"], r["chat"]["id"]);
    agent_merges(&h, p, "main", "refs/remotes/origin/main", "both\n").await;
    h.status(node, id, BlockStatus::Completed).await;
    h.until_status(id, BlockStatus::Completed).await;
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "main")["behind_origin"], 0);
    assert_eq!(lane(&g, "main")["merged_into"], Value::Null);

    let (st, _) = s.post(&url, json!({"branch": "nope"})).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn graph_is_quick_with_many_branches() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path()).await;
    let p = import(&s, tmp.path()).await;
    let bare = h.state.repos.bare_path(p);
    let main = git(&bare, &["rev-parse", "main"]).await;
    let main = main.trim();
    // 250 only on origin, 200 in sync, 50 that differ.
    for i in 0..50 {
        let (m, t) = (format!("c{i}"), format!("{main}^{{tree}}"));
        let args = ["commit-tree", "-m", &m, "-p", main, &t];
        let c = git(&bare, &args).await;
        git(
            &bare,
            &["update-ref", &format!("refs/heads/d{i}"), c.trim()],
        )
        .await;
    }
    let mut packed = git(
        &bare,
        &["for-each-ref", "--format=%(objectname) %(refname)"],
    )
    .await;
    for i in 0..500 {
        packed += &format!("{main} refs/remotes/origin/b{i}\n");
        if i % 2 == 0 {
            packed += &format!("{main} refs/heads/b{i}\n");
        }
        if i < 50 {
            packed += &format!("{main} refs/remotes/origin/d{i}\n");
        }
    }
    let mut lines: Vec<&str> = packed.lines().collect();
    lines.sort_by_key(|l| l[41..].to_owned());
    std::fs::write(
        bare.join("packed-refs"),
        format!(
            "# pack-refs with: peeled fully-peeled sorted \n{}\n",
            lines.join("\n")
        ),
    )
    .unwrap();
    let project = db::projects::get(&h.state.db, p).await.unwrap().unwrap();
    for (run, max) in [("first", 3000), ("again", 1000)] {
        let t = std::time::Instant::now();
        let g = turnout_hub::branches::graph(&h.state, &project)
            .await
            .unwrap();
        let ms = t.elapsed().as_millis();
        eprintln!("graph of {} branches, {run}: {ms} ms", g.lanes.len());
        assert_eq!(g.lanes.len(), 551);
        let d = g.lanes.iter().find(|l| l.branch == "d7").unwrap();
        assert_eq!((d.ahead_origin, d.behind_origin), (1, 0));
        assert!(ms < max, "{ms} ms");
    }
}

// ---------------------------------------------------------------------------
// Code browser
// ---------------------------------------------------------------------------

/// A project whose `main` is checked out on a node that syncs snapshots.
struct Code {
    h: H,
    s: Srv,
    p: ProjectId,
    node: NodeId,
    epoch: i64,
}

impl Code {
    async fn new(files: &[(&str, &str)]) -> Self {
        let h = harness().await;
        let s = h.serve().await;
        let p = api_project(&s).await;
        push_commit(&h, p, "main", "main", files).await;
        let node = h.runner("laptop").await;
        let chat = h.new_block(p, "main", Some(node)).await;
        h.status(node, chat.id, BlockStatus::Completed).await;
        let epoch = h.lease(p, "main").await.lease_epoch;
        Self {
            h,
            s,
            p,
            node,
            epoch,
        }
    }

    async fn manifest(
        &self,
        base: &str,
        files: &[(&str, &[u8])],
        deleted: &[&str],
        env: &[(&str, &[u8])],
    ) -> CasManifest {
        let mut m = CasManifest {
            branch: "main".into(),
            base_commit: base.into(),
            deleted: deleted.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        for (path, data) in files {
            m.files
                .insert(path.to_string(), self.h.put_blob(data).await);
        }
        for (path, data) in env {
            m.env_files
                .insert(path.to_string(), self.h.put_blob(data).await);
        }
        m
    }

    async fn snapshot(&self, base: &str, files: &[(&str, &[u8])], deleted: &[&str]) {
        let m = self.manifest(base, files, deleted, &[]).await;
        self.h
            .sched
            .commit_cas(self.node, self.p, self.epoch, m)
            .await
            .unwrap();
    }

    async fn tip(&self, branch: &str) -> String {
        self.h.state.repos.list_branches(self.p).await.unwrap()[branch].clone()
    }

    async fn get(&self, what: &str) -> Value {
        let (st, v) = self.try_get(what).await;
        assert_eq!(st, 200, "{what}: {v}");
        v
    }

    async fn try_get(&self, what: &str) -> (u16, Value) {
        self.s
            .get(&format!("/projects/{}/code/{what}", self.p))
            .await
    }

    /// `path:change` of every changed file, then the count of uncommitted ones.
    async fn changes(&self) -> (Vec<String>, u64) {
        let t = self.get("files?branch=main").await;
        (changed(&t), t["uncommitted"]["files"].as_u64().unwrap_or(0))
    }

    async fn text(&self, path: &str) -> Value {
        self.get(&format!("file?branch=main&path={path}")).await["text"].clone()
    }
}

fn changed(tree: &Value) -> Vec<String> {
    tree["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| !e["change"].is_null())
        .map(|e| {
            format!(
                "{}:{}",
                e["path"].as_str().unwrap(),
                e["change"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test]
async fn code_shows_uncommitted_work_over_the_tip() {
    let c = Code::new(&[
        ("a.txt", "one\ntwo\n"),
        ("gone.txt", "bye\n"),
        ("same.txt", "same\n"),
        ("z.txt", "z\n"),
    ])
    .await;
    let tip = c.tip("main").await;
    let big = vec![b'x'; 11 * 1024 * 1024];
    let long = "line\n".repeat(80_000);
    let m = c
        .manifest(
            &tip,
            &[
                ("a.txt", b"one\n2\n"),
                ("same.txt", b"same\n"), // e.g. chmod +x
                ("new dir/new.txt", b"hello"),
                ("bin", b"\x00\x01"),
                ("latin1.txt", b"caf\xe9\n"),
                ("big", &big),
                ("long.txt", long.as_bytes()),
            ],
            &["gone.txt"],
            &[(".env", b"TOKEN=hunter2\n")],
        )
        .await;
    c.h.sched.commit_cas(c.node, c.p, c.epoch, m).await.unwrap();

    let t = c.get("files?branch=main").await;
    assert_eq!(
        changed(&t),
        [
            ".env:env",
            "a.txt:modified",
            "big:added",
            "bin:added",
            "gone.txt:deleted",
            "latin1.txt:added",
            "long.txt:added",
            "new dir/new.txt:added",
        ]
    );
    assert_eq!(t["entries"].as_array().unwrap().len(), 10);
    assert_eq!(t["commit"]["sha"], json!(tip));
    assert_eq!(t["commit"]["on_origin"], false);
    assert_eq!(t["uncommitted"]["files"], 7);
    assert_eq!(t["uncommitted"]["node_name"], "laptop");
    assert_eq!(t["uncommitted"]["node_online"], true);

    assert_eq!(c.text("a.txt").await, "one\n2\n");
    assert_eq!(c.text("z.txt").await, "z\n");
    assert_eq!(c.text("new%20dir/new.txt").await, "hello");
    let f = c.get("file?branch=main&path=gone.txt").await;
    assert_eq!(
        (&f["text"], &f["change"]),
        (&json!("bye\n"), &json!("deleted"))
    );
    for p in ["bin", "latin1.txt"] {
        let f = c.get(&format!("file?branch=main&path={p}")).await;
        assert_eq!((&f["binary"], &f["text"]), (&json!(true), &Value::Null));
    }
    let f = c.get("file?branch=main&path=big").await;
    assert_eq!((&f["too_large"], &f["text"]), (&json!(true), &Value::Null));

    // The committed version is one query away.
    let f = c.get(&format!("file?commit={tip}&path=a.txt")).await;
    assert_eq!(
        (&f["text"], &f["change"]),
        (&json!("one\ntwo\n"), &Value::Null)
    );

    let (st, d) = c.try_get("diff?branch=main").await;
    assert_eq!(st, 200);
    let by: std::collections::HashMap<&str, &Value> = d["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["path"].as_str().unwrap(), f))
        .collect();
    assert_eq!(by.len(), 7);
    assert_eq!(by["a.txt"]["patch"], "@@ -1,2 +1,2 @@\n one\n-two\n+2\n");
    assert_eq!(
        (&by["a.txt"]["added"], &by["a.txt"]["deleted"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        by["new dir/new.txt"]["patch"],
        "@@ -0,0 +1 @@\n+hello\n\\ No newline at end of file\n"
    );
    assert_eq!(by["gone.txt"]["status"], "deleted");
    assert_eq!(by["gone.txt"]["patch"], "@@ -1 +0,0 @@\n-bye\n");
    assert_eq!(by["bin"]["binary"], true);
    assert_eq!(by["latin1.txt"]["binary"], true);
    assert_eq!(by["big"]["patch"], Value::Null);
    assert_eq!(
        (&by["long.txt"]["patch"], &by["long.txt"]["added"]),
        (&Value::Null, &json!(80_000))
    );
    assert_eq!(by["long.txt"]["binary"], false);

    // `.env`: listed, never shown.
    let f = c.get("file?branch=main&path=.env").await;
    assert_eq!(f["change"], "env");
    assert_eq!((&f["text"], &f["size"]), (&Value::Null, &json!(14)));
    assert!(!d.to_string().contains("hunter2") && !t.to_string().contains("hunter2"));
    let (st, _) = c.try_get("file?branch=main&version=origin&path=.env").await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn code_never_shows_committed_work_as_uncommitted() {
    let c = Code::new(&[("a.txt", "1\n"), ("b.txt", "1\n"), ("c.txt", "1\n")]).await;
    let base = c.tip("main").await;
    c.snapshot(
        &base,
        &[
            ("a.txt", b"2\n"),
            ("b.txt", b"wip\n"),
            ("c.txt", b"real\n"),
            ("new.txt", b"n\n"),
        ],
        &[],
    )
    .await;
    assert_eq!(c.changes().await.1, 4);

    // The node commits three of them (one edited once more) and pushes; its next snapshot
    // isn't here yet.
    let commit = [("a.txt", "2\n"), ("b.txt", "done\n"), ("new.txt", "n\n")];
    push_commit(&c.h, c.p, "main", "main", &commit).await;
    assert_eq!(c.changes().await, (vec!["c.txt:modified".into()], 1));
    assert_eq!(c.text("b.txt").await, "done\n");
    assert_eq!(c.text("c.txt").await, "real\n");
    let d = c.get("diff?branch=main").await;
    assert_eq!(d["files"].as_array().unwrap().len(), 1);

    // Then commits the rest, and changes it again: still nothing uncommitted.
    push_commit(&c.h, c.p, "main", "main", &[("c.txt", "real\n")]).await;
    push_commit(&c.h, c.p, "main", "main", &[("c.txt", "1\n")]).await;
    assert_eq!(c.changes().await, (vec![], 0));
    let t = c.get("files?branch=main").await;
    assert_eq!(t["uncommitted"], Value::Null);
    assert_eq!(c.get("diff?branch=main").await["files"], json!([]));
}

#[tokio::test]
async fn code_keeps_uncommitted_work_when_the_hub_moves_the_branch() {
    let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n{last}\n");
    let c = Code::new(&[
        ("both.txt", &lines("1", "8")),
        ("clash.txt", "x\n"),
        ("mine.txt", "x\n"),
    ])
    .await;
    let base = c.tip("main").await;
    push_commit(
        &c.h,
        c.p,
        "feat",
        "main",
        &[
            ("both.txt", &lines("feat", "8")),
            ("clash.txt", "feat\n"),
            ("feat.txt", "feat\n"),
        ],
    )
    .await;
    // Merged on the Hub; the worktree on the node stays on `base` with changes in it.
    c.h.state
        .repos
        .merge(c.p, "feat", "main", "Merge feat")
        .await
        .unwrap();
    c.snapshot(
        &base,
        &[
            ("both.txt", lines("1", "mine").as_bytes()),
            ("clash.txt", b"mine\n"),
            ("mine.txt", b"mine\n"),
        ],
        &[],
    )
    .await;
    assert_eq!(
        c.changes().await.0,
        [
            "both.txt:modified",
            "clash.txt:modified",
            "mine.txt:modified"
        ]
    );
    assert_eq!(c.text("both.txt").await, lines("feat", "mine"));
    assert_eq!(c.text("clash.txt").await, "mine\n");
    assert_eq!(c.text("feat.txt").await, "feat\n");
    let d = c.get("diff?branch=main").await;
    assert_eq!(
        (&d["files"][0]["added"], &d["files"][0]["deleted"]),
        (&json!(1), &json!(1)),
        "{d}"
    );

    // Unknown base: show rather than hide.
    c.snapshot(&"1".repeat(40), &[("mine.txt", b"?\n")], &["nope"])
        .await;
    assert_eq!(c.changes().await, (vec!["mine.txt:modified".into()], 1));
}

#[tokio::test]
async fn code_diffs_commits_including_root_merge_and_odd_files() {
    let c = Code::new(&[("a.txt", "1\n")]).await;
    push_commit(&c.h, c.p, "feat", "main", &[("f.txt", "f\n")]).await;
    push_commit(&c.h, c.p, "main", "main", &[("a.txt", "2\n")]).await;
    c.h.state
        .repos
        .merge(c.p, "feat", "main", "Merge feat\n\nThe body\nhas lines")
        .await
        .unwrap();

    let log = c.get("commits?branch=main").await;
    let log = log.as_array().unwrap();
    assert_eq!(log.len(), 5);
    assert_eq!(log[0]["subject"], "Merge feat");
    assert_eq!(log[0]["body"], "The body\nhas lines");
    assert_eq!(log[0]["parents"].as_array().unwrap().len(), 2);
    assert!(log[0]["committed_at"].as_i64().unwrap() > 1_600_000_000_000);
    let page = c.get("commits?branch=main&skip=1&limit=2").await;
    assert_eq!(page, json!([log[1], log[2]]));
    let of = c
        .get(&format!(
            "commits?commit={}",
            log[4]["sha"].as_str().unwrap()
        ))
        .await;
    assert_eq!(of, json!([log[4]]));

    let diff = async |sha: &Value| {
        let sha = sha.as_str().unwrap().to_owned();
        c.get(&format!("diff?commit={}", &sha[..10])).await
    };
    // Merge: against the first parent.
    let d = diff(&log[0]["sha"]).await;
    assert_eq!(d["commit"]["sha"], log[0]["sha"]);
    assert_eq!(d["files"].as_array().unwrap().len(), 1);
    assert_eq!(d["files"][0]["path"], "f.txt");
    // Root (an empty commit here).
    assert_eq!(diff(&log[4]["sha"]).await["files"], json!([]));

    // Another root with files, a rename, a symlink that replaces a file, a submodule and
    // names that look like options or pathspecs.
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let long = "some\nlonger\ntext\nto\nfind\nthe\nrename\n";
    git(d, &["init", "-q", "-b", "odd"]).await;
    std::fs::write(d.join("old"), long).unwrap();
    std::fs::write(d.join("file"), "x\n").unwrap();
    std::fs::write(d.join(":(glob)*"), "colon\n").unwrap();
    std::fs::write(d.join("-x"), "dash\n").unwrap();
    git(d, &["add", "-A"]).await;
    git(d, &["commit", "-qm", "root"]).await;
    let root = git(d, &["rev-parse", "HEAD"]).await.trim().to_owned();
    git(d, &["mv", "old", "zażółć"]).await;
    std::fs::remove_file(d.join("file")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", d.join("file")).unwrap();
    git(d, &["add", "-A"]).await;
    let sub = format!("160000,{root},sub");
    git(d, &["update-index", "--add", "--cacheinfo", &sub]).await;
    git(d, &["commit", "-qm", "odd"]).await;
    let bare = c.h.state.repos.bare_path(c.p).display().to_string();
    git(d, &["push", "-q", &bare, "odd"]).await;

    let r = c.get(&format!("diff?commit={root}")).await;
    assert_eq!(r["files"].as_array().unwrap().len(), 4);
    assert!(
        r["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["status"] == "added")
    );
    let r = c.get(&format!("diff?commit={}", c.tip("odd").await)).await;
    let files = r["files"].as_array().unwrap();
    assert_eq!(files.len(), 3, "{r}");
    assert_eq!(files[0]["path"], "file");
    assert_eq!(files[0]["status"], "modified");
    let patch = files[0]["patch"].as_str().unwrap();
    assert!(
        patch.contains("-x") && patch.contains("+/etc/passwd"),
        "{patch}"
    );
    assert_eq!(
        (&files[1]["path"], &files[1]["added"]),
        (&json!("sub"), &json!(1))
    );
    assert_eq!(files[2]["path"], "zażółć");
    assert_eq!(files[2]["old_path"], "old");
    assert_eq!(files[2]["status"], "renamed");

    let t = c.get("files?branch=odd").await;
    assert_eq!(t["entries"].as_array().unwrap().len(), 5);
    let text =
        async |path: &str| c.get(&format!("file?branch=odd&path={path}")).await["text"].clone();
    assert_eq!(text("file").await, "/etc/passwd");
    assert_eq!(text("-x").await, "dash\n");
    assert_eq!(text(":(glob)*").await, "colon\n");
    assert_eq!(text("sub").await, format!("Subproject commit {root}\n"));
}

#[tokio::test]
async fn code_compares_with_origin() {
    let h = harness().await;
    let s = h.serve().await;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q", "-b", "main"]).await;
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(repo, &["add", "-A"]).await;
    git(repo, &["commit", "-qm", "first"]).await;
    let (_, p) = s
        .post(
            "/projects",
            json!({"name": "app", "origin_url": repo.display().to_string()}),
        )
        .await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    push_commit(&h, p, "main", "main", &[("a.txt", "two\n")]).await;
    push_commit(&h, p, "feat", "main", &[("b.txt", "b\n")]).await;
    let get = async |what: &str| {
        let (st, v) = s.get(&format!("/projects/{p}/code/{what}")).await;
        assert_eq!(st, 200, "{what}: {v}");
        v
    };
    let state = |t: &Value| {
        (
            t["has_origin"].as_bool().unwrap(),
            t["ahead"].as_i64().unwrap(),
            t["behind"].as_i64().unwrap(),
            t["commit"]["on_origin"].as_bool(),
        )
    };
    assert_eq!(
        state(&get("files?branch=main").await),
        (true, 1, 0, Some(false))
    );
    let origin = get("files?branch=main&version=origin").await;
    assert_eq!(state(&origin), (true, 1, 0, Some(true)));
    assert_eq!(origin["commit"]["subject"], "first");
    let f = get("file?branch=main&version=origin&path=a.txt").await;
    assert_eq!(f["text"], "one\n");
    assert_eq!(get("file?branch=main&path=a.txt").await["text"], "two\n");
    let flags = |l: Value| -> Vec<bool> {
        l.as_array()
            .unwrap()
            .iter()
            .map(|c| c["on_origin"].as_bool().unwrap())
            .collect()
    };
    assert_eq!(flags(get("commits?branch=main").await), [false, true]);
    assert_eq!(
        flags(get("commits?branch=main&version=origin").await),
        [true]
    );

    // Never pushed: nothing on the origin side, but shared history counts as pushed.
    assert_eq!(
        state(&get("files?branch=feat").await),
        (false, 2, 0, Some(false))
    );
    assert_eq!(
        flags(get("commits?branch=feat").await),
        [false, false, true]
    );
    let t = get("files?branch=feat&version=origin").await;
    assert_eq!((&t["commit"], &t["entries"]), (&Value::Null, &json!([])));
    assert_eq!(get("commits?branch=feat&version=origin").await, json!([]));

    // origin moves on.
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    git(repo, &["add", "-A"]).await;
    git(repo, &["commit", "-qm", "second"]).await;
    h.state.repos.fetch_origin(p).await.unwrap();
    assert_eq!(
        state(&get("files?branch=main").await),
        (true, 1, 1, Some(false))
    );
}

#[tokio::test]
async fn code_refuses_bad_queries_and_survives_missing_things() {
    let c = Code::new(&[("a.txt", "1\n")]).await;
    // Exists in the mirror, but no ref leads to it.
    let bare = c.h.state.repos.bare_path(c.p);
    let lost = git(
        &bare,
        &["commit-tree", "-m", "secret", "refs/heads/main^{tree}"],
    )
    .await;
    let lost = lost.trim();
    let blob = git(&bare, &["rev-parse", "main:a.txt"]).await;
    let tip = c.tip("main").await;
    for (q, want) in [
        (format!("files?commit={lost}"), 404),
        (format!("diff?commit={}", &lost[..12]), 404),
        (format!("commits?commit={lost}"), 404),
        (format!("file?commit={lost}&path=a.txt"), 404),
        (format!("files?commit={}", blob.trim()), 404),
        ("files?commit=main".into(), 400),
        ("files?commit=--all".into(), 400),
        (format!("files?commit={tip}:a.txt"), 400),
        ("files".into(), 400),
        ("diff".into(), 400),
        ("files?branch=main&version=nope".into(), 400),
        ("files?branch=--output=x".into(), 400),
        ("files?branch=a..b".into(), 400),
        ("commits?branch=main%5E".into(), 400),
        (format!("diff?commit={tip}&branch=-x"), 400),
        ("file?branch=main".into(), 400),
        ("file?branch=main&path=../a.txt".into(), 400),
        ("file?branch=main&path=/etc/passwd".into(), 400),
        ("file?branch=main&path=x/./y".into(), 400),
        ("file?branch=main&path=.git/config".into(), 400),
        ("file?branch=main&path=nope".into(), 404),
        ("file?branch=nope&path=a.txt".into(), 404),
    ] {
        let (st, v) = c.try_get(&q).await;
        assert_eq!(st, want, "{q}: {v}");
    }

    // Unknown branch, and a project without a mirror: empty, not an error.
    let bare_less = c.h.project().await;
    for base in [
        format!("/projects/{}/code", c.p),
        format!("/projects/{bare_less}/code"),
    ] {
        let (st, t) = c.s.get(&format!("{base}/files?branch=nope")).await;
        assert_eq!((st, &t["entries"]), (200, &json!([])), "{t}");
        assert_eq!(t["commit"], Value::Null);
        let (st, l) = c.s.get(&format!("{base}/commits?branch=nope")).await;
        assert_eq!((st, l), (200, json!([])));
        let (st, d) = c.s.get(&format!("{base}/diff?branch=nope")).await;
        assert_eq!((st, &d["files"]), (200, &json!([])));
    }
    let (st, _) =
        c.s.get(&format!("/projects/{bare_less}/code/files?commit={tip}"))
            .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn code_limits_the_number_of_files_in_a_diff() {
    let c = Code::new(&[("a.txt", "1\n")]).await;
    let names: Vec<String> = (0..310).map(|i| format!("f{i:03}")).collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x\n"[..])).collect();
    let base = c.tip("main").await;
    c.snapshot(&base, &files, &[]).await;
    let check = |d: Value| {
        assert_eq!(d["files"].as_array().unwrap().len(), 300);
        assert_eq!(d["truncated"], true);
        assert_eq!(d["files"][299]["patch"], "@@ -0,0 +1 @@\n+x\n");
    };
    check(c.get("diff?branch=main").await);
    assert_eq!(c.changes().await.1, 310);
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "x\n")).collect();
    push_commit(&c.h, c.p, "main", "main", &files).await;
    check(c.get(&format!("diff?commit={}", c.tip("main").await)).await);
    assert_eq!(c.changes().await.1, 0);
}

#[tokio::test]
async fn code_refresh_asks_the_node_to_sync() {
    let c = Code::new(&[("a.txt", "1\n")]).await;
    let base = c.tip("main").await;
    let m = c.manifest(&base, &[("a.txt", b"fresh\n")], &[], &[]).await;
    let (sched, node, p, epoch) = (c.h.sched.clone(), c.node, c.p, c.epoch);
    *c.h.mock.on_snapshot.lock().unwrap() = Some(Box::pin(async move {
        sched.commit_cas(node, p, epoch, m).await.unwrap();
    }));
    let url = format!("/projects/{p}/code/refresh");
    let refresh = async |branch: &str| c.s.post(&url, json!({"branch": branch})).await;
    let asked = || {
        c.h.mock
            .take()
            .iter()
            .any(|(n, r)| *n == node && matches!(r, HubRequest::Snapshot { .. }))
    };
    c.h.mock.take();
    let (st, t) = refresh("main").await;
    assert_eq!(st, 200, "{t}");
    assert_eq!(changed(&t), ["a.txt:modified"]);
    assert!(asked());

    // The node fails, then goes away: show what we have.
    c.h.mock.fail.lock().unwrap().insert(node);
    assert_eq!(changed(&refresh("main").await.1), ["a.txt:modified"]);
    assert!(asked());
    c.h.sched.node_disconnected(node).await;
    let (st, t) = refresh("main").await;
    assert_eq!((st, changed(&t)), (200, vec!["a.txt:modified".to_string()]));
    assert_eq!(t["uncommitted"]["node_online"], false);
    assert!(!asked());

    assert_eq!(refresh("nobody-has-it").await.0, 200);
    assert_eq!(refresh("-x").await.0, 400);
}

#[tokio::test]
async fn retry_sends_the_last_prompt_again() {
    let h = harness().await;
    let p = h.project().await;
    let node = h.runner("laptop").await;
    let b = h.new_block(p, "feat/retry", Some(node)).await;
    h.sched.prompt(b.id, "do it".into()).await.unwrap();
    h.status(node, b.id, BlockStatus::Failed).await;
    h.mock.take();
    h.sched.run(b.id).await.unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    assert!(starts[0].1.prompt.as_deref().unwrap().contains("do it"));
}

// ---------------------------------------------------------------------------
// Moving a chat
// ---------------------------------------------------------------------------

/// A project with a real mirror: `main` with one commit, and `feat/x` on it.
async fn repo_project(h: &H) -> (ProjectId, String) {
    let p = h.project().await;
    let repos = &h.state.repos;
    repos.init_bare(p, None).await.unwrap();
    repos.ensure_initial_commit(p, "main").await.unwrap();
    let tip = repos.tip(p, "main").await.unwrap().unwrap();
    repos.create_branch(p, "feat/x", &tip, false).await.unwrap();
    (p, tip)
}

/// A chat on `feat/x` that has answered once.
async fn answered_chat(h: &H, p: ProjectId, node: NodeId) -> Block {
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let says = SessionPayload::AgentMsg {
        text: "The bug is in parser.rs".into(),
        harness: HarnessKind::ClaudeCode,
    };
    h.sched.append_event(b.id, says).await.unwrap();
    b
}

fn to_node(n: NodeId) -> MoveChat {
    MoveChat {
        node_id: Some(n),
        ..Default::default()
    }
}

async fn last_move(h: &H, id: BlockId) -> SessionPayload {
    db::events::latest_of_type(&h.state.db, id, SessionEventType::Moved)
        .await
        .unwrap()
        .expect("a moved event")
        .payload
}

#[tokio::test]
async fn idle_chat_moves_to_another_node_and_keeps_its_story() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    h.status(n1, b.id, BlockStatus::Completed).await;
    h.mock.take();

    let moved = h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    assert_eq!(
        (moved.status, moved.target_node_id),
        (BlockStatus::Completed, Some(n2))
    );
    // The laptop saves everything and lets the branch go, so it may be closed now.
    let sent = h.mock.take();
    assert!(matches!(&sent[0], (n, HubRequest::StopBlock { .. }) if *n == n1));
    assert!(matches!(&sent[1], (n, HubRequest::FlushAndRelease { .. }) if *n == n1));
    assert_eq!(sent.len(), 2, "nothing starts before the user writes");
    assert_eq!(h.lease(p, "feat/x").await.holder_node_id, None);

    h.sched.prompt(b.id, "Fix it".into()).await.unwrap();
    let (node, spec) = h.mock.starts().pop().unwrap();
    assert_eq!((node, spec.prompt.as_deref()), (n2, Some("Fix it")));
    let ctx = spec.handoff_context.unwrap();
    assert!(
        ctx.contains("The bug is in parser.rs") && ctx.contains("server (before: laptop)"),
        "{ctx}"
    );

    // Until a turn has finished the new agent may know nothing: a retry tells it again.
    h.status(n2, b.id, BlockStatus::Failed).await;
    h.sched.run(b.id).await.unwrap();
    assert!(h.mock.starts()[0].1.handoff_context.is_some());
    h.status(n2, b.id, BlockStatus::Completed).await;
    h.sched.prompt(b.id, "Thanks".into()).await.unwrap();
    assert!(h.mock.starts()[0].1.handoff_context.is_none());

    for (to, why) in [
        (to_node(n2), "already there"),
        (MoveChat::default(), "already there"),
    ] {
        let e = h.sched.move_chat(b.id, to).await.unwrap_err();
        assert!(e.to_string().contains(why), "{e}");
    }
}

#[tokio::test]
async fn working_chat_is_stopped_and_continues_on_the_other_node() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    let ask = SessionPayload::ApprovalReq {
        request_id: "r1".into(),
        title: "rm -rf".into(),
        options: vec!["allow".into()],
    };
    h.sched.append_event(b.id, ask).await.unwrap();
    h.mock.take();

    let moved = h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    assert_eq!(
        (moved.status, moved.target_node_id),
        (BlockStatus::Running, Some(n2))
    );
    let (node, spec) = h.mock.starts().pop().unwrap();
    assert_eq!((node, spec.prompt), (n2, None));
    assert!(spec.handoff_context.unwrap().contains("interrupted"));
    // Nobody is left to take the answer.
    let res = db::events::latest_of_type(&h.state.db, b.id, SessionEventType::ApprovalRes);
    assert!(res.await.unwrap().is_some());
    // What the old agent still reports doesn't count.
    h.status(n1, b.id, BlockStatus::Failed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
}

#[tokio::test]
async fn moving_away_from_an_offline_node_fences_it() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    h.sched.node_disconnected(n1).await;
    let before = h.lease(p, "feat/x").await.lease_epoch;

    let moved = h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    assert_eq!(moved.status, BlockStatus::Running);
    let l = h.lease(p, "feat/x").await;
    assert_eq!((l.lease_epoch, l.holder_node_id), (before + 1, Some(n2)));
    let SessionPayload::Moved { note, .. } = last_move(&h, b.id).await else {
        unreachable!()
    };
    assert!(note.unwrap().contains("laptop was offline"));
    let e = h.sched.move_chat(b.id, to_node(n1)).await.unwrap_err();
    assert!(e.to_string().contains("offline"), "{e}");
}

#[tokio::test]
async fn new_branch_can_take_the_uncommitted_changes_along() {
    let h = harness().await;
    let n1 = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    let blob = h.put_blob(b"draft").await;
    let mut m = manifest("feat/x", &[("notes.md", &blob)]);
    m.base_commit = tip.clone();
    let epoch = h.lease(p, "feat/x").await.lease_epoch;
    h.sched.commit_cas(n1, p, epoch, m).await.unwrap();
    h.status(n1, b.id, BlockStatus::Completed).await;

    let to = MoveChat {
        branch: Some("feat/y".into()),
        new_from: Some("feat/x".into()),
        with_changes: true,
        node_id: None,
    };
    let moved = h.sched.move_chat(b.id, to.clone()).await.unwrap();
    assert_eq!(
        (moved.branch.as_str(), moved.parent_branch.as_deref()),
        ("feat/y", Some("feat/x"))
    );
    assert_eq!(moved.target_node_id, Some(n1), "stays where it was");
    assert_eq!(h.state.repos.tip(p, "feat/y").await.unwrap(), Some(tip));
    // feat/x keeps its node and its copy.
    assert_eq!(h.lease(p, "feat/x").await.holder_node_id, Some(n1));

    h.mock.take();
    h.sched.prompt(b.id, "go".into()).await.unwrap();
    let (_, spec) = h.mock.starts().pop().unwrap();
    let snap = spec.restore_snapshot.expect("the changes");
    assert_eq!(
        (snap.branch.as_str(), snap.files.get("notes.md")),
        ("feat/y", Some(&blob))
    );

    let e = h.sched.move_chat(b.id, to).await.unwrap_err();
    assert!(!e.to_string().is_empty());
    let wrong = MoveChat {
        branch: Some("feat/z".into()),
        new_from: Some("main".into()),
        with_changes: true,
        node_id: None,
    };
    assert!(h.sched.move_chat(b.id, wrong).await.is_err());
}

#[tokio::test]
async fn switching_branch_follows_the_branch_to_its_node() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let other = h.new_block(p, "main", Some(n2)).await; // works on main, on the server
    let b = answered_chat(&h, p, n1).await;
    h.status(n1, b.id, BlockStatus::Completed).await;
    let to_main = |node_id| MoveChat {
        branch: Some("main".into()),
        node_id,
        ..Default::default()
    };
    // Not to the laptop: main is in use on the server.
    let e = h
        .sched
        .move_chat(b.id, to_main(Some(n1)))
        .await
        .unwrap_err();
    assert!(e.to_string().contains(&other.title), "{e}");
    let moved = h.sched.move_chat(b.id, to_main(None)).await.unwrap();
    assert_eq!(
        (moved.branch.as_str(), moved.target_node_id),
        ("main", Some(n2))
    );
    let nope = MoveChat {
        branch: Some("nope".into()),
        ..Default::default()
    };
    assert!(h.sched.move_chat(b.id, nope).await.is_err());
}

#[tokio::test]
async fn full_access_does_not_leave_the_sandbox() {
    let h = harness().await;
    let (n1, n2) = (h.runner("vm").await, h.runner("laptop").await);
    sqlx::query("UPDATE nodes SET isolation_tier = 'sandboxed' WHERE id = ?")
        .bind(n1.to_string())
        .execute(&h.state.db)
        .await
        .unwrap();
    let (p, _) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    assert_eq!(b.permission_mode, PermissionMode::Bypass);
    h.status(n1, b.id, BlockStatus::Completed).await;
    let moved = h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    assert_eq!(moved.permission_mode, PermissionMode::Auto);
    assert!(!db::blocks::sandbox_only(&h.state.db, b.id).await.unwrap());
}

#[tokio::test]
async fn effort_over_the_api() {
    let h = harness().await;
    let srv = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "main", Some(n)).await;
    h.mock.take();
    // Also while the agent works; the node hears about it right away.
    let path = format!("/blocks/{}", b.id);
    let (st, r) = srv.patch(&path, json!({"effort": "xhigh"})).await;
    assert_eq!((st, r["effort"].as_str()), (200, Some("xhigh")));
    assert!(h.mock.take().iter().any(|(_, r)| matches!(
        r,
        HubRequest::ConfigureBlock {
            effort: Some(Effort::Xhigh),
            ..
        }
    )));
    let (_, r) = srv.patch(&path, json!({"title": "x"})).await;
    assert_eq!(r["effort"], "xhigh", "unchanged when not mentioned");
    let (_, r) = srv.patch(&path, json!({"effort": null})).await;
    assert_eq!(r["effort"], Value::Null);
    let (st, _) = srv
        .post(
            &format!("{path}/actions"),
            json!({"action": "move", "branch": null, "new_from": null, "with_changes": false, "node_id": null}),
        )
        .await;
    assert_eq!(st, 400, "a move to nowhere");
}

// ---------------------------------------------------------------------------
// Live text
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_text_is_there_until_its_event_is() {
    let h = harness().await;
    let srv = h.serve().await;
    let (n1, n2) = (h.runner("n1").await, h.runner("n2").await);
    let p = h.project().await;
    let b = h.new_block(p, "main", Some(n1)).await;
    let id = SessionEventId::new();
    let mut rx = h.state.events.subscribe();
    let chunk = |id: &str, part, at, text: &str| {
        DaemonEvent::Live(LiveChunk {
            block_id: b.id,
            id: id.into(),
            part,
            at,
            text: text.into(),
        })
    };
    let msg = id.to_string();
    h.sched
        .on_event(n1, chunk("x", LivePart::Thought, 0, "hm"))
        .await;
    h.sched
        .on_event(n1, chunk(&msg, LivePart::Text, 0, "Zażółć "))
        .await;
    h.sched
        .on_event(n1, chunk(&msg, LivePart::Text, 7, "👍"))
        .await;
    h.sched
        .on_event(n1, chunk(&msg, LivePart::Text, 9, "!"))
        .await;
    h.sched
        .on_event(n1, chunk(&msg, LivePart::Text, 99, "lost its beginning"))
        .await;
    h.sched
        .on_event(n2, chunk(&msg, LivePart::Text, 10, "not your chat"))
        .await;
    h.sched
        .on_event(n1, chunk("t1", LivePart::ToolOutput, 0, "ok"))
        .await;
    let mut sent = 0;
    while let Ok(e) = rx.try_recv() {
        sent += usize::from(matches!(e, ServerEvent::Live { .. }));
    }
    assert_eq!(sent, 5);
    let live = srv.get(&format!("/blocks/{}", b.id)).await.1["live"].clone();
    assert_eq!(
        live,
        json!([{"id": msg, "part": "text", "text": "Zażółć 👍!"},
               {"id": "t1", "part": "tool_output", "text": "ok"}])
    );

    let event = |id, payload: SessionPayload| {
        DaemonEvent::SessionEvent(Json(SessionEvent {
            id,
            block_id: b.id,
            seq: 1,
            event_type: payload.event_type(),
            payload,
            created_at: now_ms(),
        }))
    };
    let said = SessionPayload::AgentMsg {
        text: "Zażółć 👍!".into(),
        harness: HarnessKind::ClaudeCode,
    };
    h.sched.on_event(n1, event(id, said)).await;
    let tool = |status: &str| SessionPayload::ToolCall {
        tool_call_id: "t1".into(),
        title: "ls".into(),
        status: status.into(),
        raw: json!({}),
    };
    h.sched
        .on_event(n1, event(SessionEventId::new(), tool("pending")))
        .await;
    assert_eq!(h.state.live.of(b.id).len(), 1, "the call is still running");
    h.sched
        .on_event(n1, event(SessionEventId::new(), tool("completed")))
        .await;
    assert!(h.state.live.of(b.id).is_empty());
    h.sched
        .on_event(n1, chunk("t2", LivePart::ToolInput, 0, "ls"))
        .await;
    h.status(n1, b.id, BlockStatus::Failed).await;
    assert!(h.state.live.of(b.id).is_empty());
}

// ---------------------------------------------------------------------------
// Agents that switch branch or node themselves
// ---------------------------------------------------------------------------

async fn ask_switch(
    h: &H,
    node: NodeId,
    id: BlockId,
    branch: &str,
    new_from: Option<&str>,
) -> RpcResult<turnout_protocol::rpc::StartBlockSpec> {
    let req = DaemonRequest::SwitchBranch {
        block_id: id,
        branch: branch.into(),
        new_from: new_from.map(str::to_owned),
    };
    match h.sched.on_request(node, req).await? {
        HubResponse::Switched(s) => Ok(s),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn agent_switches_branch_and_keeps_working() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, tip) = repo_project(&h).await;
    let b = h.new_block(p, "feat/x", Some(n1)).await;
    let beside = h.new_block(p, "main", Some(n1)).await; // same node: in parallel
    h.mock.take();

    let spec = ask_switch(&h, n1, b.id, "main", None).await.unwrap();
    assert_eq!(spec.block.branch, "main");
    assert!(h.mock.take().is_empty(), "nothing is stopped or started");
    let now = h.block(b.id).await;
    assert_eq!(
        (now.branch.as_str(), now.status, now.target_node_id),
        ("main", BlockStatus::Running, Some(n1))
    );
    assert_eq!(h.lease(p, "main").await.active_count, 2);
    assert_eq!(h.lease(p, "feat/x").await.active_count, 0);

    // A new branch, from another one than the current.
    ask_switch(&h, n1, b.id, "feat/new", Some("feat/x"))
        .await
        .unwrap();
    let now = h.block(b.id).await;
    assert_eq!(now.parent_branch.as_deref(), Some("feat/x"));
    assert_eq!(h.state.repos.tip(p, "feat/new").await.unwrap(), Some(tip));

    // The server works on feat/x: not from here.
    let there = h.new_block(p, "feat/x", Some(n2)).await;
    assert_eq!(h.block(there.id).await.status, BlockStatus::Running);
    let e = ask_switch(&h, n1, b.id, "feat/x", None).await.unwrap_err();
    assert!(e.message.contains(&there.title), "{}", e.message);
    assert_eq!(h.block(b.id).await.branch, "feat/new");
    // It has finished: it hands the branch over.
    h.status(n2, there.id, BlockStatus::Completed).await;
    h.mock.take();
    ask_switch(&h, n1, b.id, "feat/x", None).await.unwrap();
    assert!(h.mock.take().iter().any(|(n, r)| *n == n2
        && matches!(r, HubRequest::FlushAndRelease { branch, .. } if branch == "feat/x")));
    assert_eq!(h.lease(p, "feat/x").await.holder_node_id, Some(n1));

    // Only for chats that work on the asking node.
    assert!(ask_switch(&h, n2, b.id, "main", None).await.is_err());
    // One that has just finished there goes along, but stays finished.
    h.status(n1, beside.id, BlockStatus::Completed).await;
    let other = ask_switch(&h, n2, beside.id, "feat/new", None).await;
    assert!(other.is_err());
    ask_switch(&h, n1, beside.id, "feat/new", None)
        .await
        .unwrap();
    let now = h.block(beside.id).await;
    assert_eq!(
        (now.branch.as_str(), now.status),
        ("feat/new", BlockStatus::Completed)
    );
    assert_eq!(h.lease(p, "feat/new").await.active_count, 0);
}

#[tokio::test]
async fn agent_moves_to_another_node_but_not_out_of_its_sandbox() {
    let h = harness().await;
    let (n1, _n2) = (h.runner("vm").await, h.runner("Server").await);
    let (p, _) = repo_project(&h).await;
    let b = answered_chat(&h, p, n1).await;
    let ask = |node: &str| {
        let req = DaemonRequest::MoveToNode {
            block_id: b.id,
            node: node.into(),
        };
        h.sched.on_request(n1, req)
    };
    assert!(ask("nowhere").await.is_err());
    db::blocks::set_sandbox_only(&h.state.db, b.id, true)
        .await
        .unwrap();
    let e = ask("server").await.unwrap_err();
    assert!(e.message.contains("sandbox"), "{}", e.message);
    db::blocks::set_sandbox_only(&h.state.db, b.id, false)
        .await
        .unwrap();
    ask("server").await.unwrap();
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let hold = db::leases::get_hold(&h.state.db, b.id).await.unwrap();
        if hold.is_some_and(|h| h.node_id != n1) {
            break;
        }
    }
    assert!(
        matches!(last_move(&h, b.id).await, SessionPayload::Moved { to_node: Some(n), .. } if n == "Server")
    );

    let req = DaemonRequest::Overview { block_id: b.id };
    assert!(
        h.sched.on_request(n1, req.clone()).await.is_err(),
        "it left"
    );
    let n2 = h.block(b.id).await.target_node_id.unwrap();
    let HubResponse::Overview(s) = h.sched.on_request(n2, req).await.unwrap() else {
        panic!()
    };
    assert!(
        s.contains("You are on feat/x on Server") && s.contains("- main (default)"),
        "{s}"
    );
}
