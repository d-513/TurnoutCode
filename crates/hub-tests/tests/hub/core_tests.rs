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
    api::{DependsOn, MoveChat, RewindRequest},
    artifacts::{ArtifactChange, ArtifactFiles},
    cas::{BlobHash, CasManifest},
    credentials::{OfferState, RequestOutcome},
    events::{LiveChunk, LivePart, ServerEvent},
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        ApprovalKind, ApprovalOption, Block, BlockStatus, Effort, HarnessKind,
        HarnessProfileSecret, IsolationTier, NodeCapabilities, NodeStatus, PermissionMode, PrState,
        PullRequest, RunnerCapabilities, SessionEvent, SessionEventType, SessionPayload, StepInput,
        StepKind, Workspace, WorkspaceKind,
    },
    now_ms,
    rpc::{
        DaemonEvent, DaemonRequest, DaemonResponse, FolderInfo, Hello, HubRequest, HubResponse,
        Json, ReconcileOutcome, RpcError, RpcResult, StartBlockSpec, Turn, rpc_error_codes,
    },
    sandboxes::SandboxBackendKind,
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
    /// Nodes on which Git is in the middle of a rebase.
    rebasing: Mutex<HashSet<NodeId>>,
    /// Runs when the next `HubRequest::Snapshot` arrives, like the node's sync would.
    on_snapshot: Mutex<Option<futures::future::BoxFuture<'static, ()>>>,
    /// What nodes say to `HubRequest::DeleteFolder`, if not that it is done.
    on_delete: Mutex<std::collections::HashMap<NodeId, RpcResult<DaemonResponse>>>,
    /// Answers the next `HubRequest::EditBranch`: stale files, or an error code.
    on_edit: Mutex<Option<Result<Vec<String>, &'static str>>>,
    /// What nodes say to `HubRequest::SuggestChatTitle`.
    title: Mutex<Option<String>>,
    /// Nobody on the node waits for answers (`HubRequest::AnswerQuestion` -> `NOT_FOUND`).
    nobody_asks: Mutex<bool>,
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
            HubRequest::ExecutorProvision { .. } => DaemonResponse::Provisioned {
                instance: "inst-1".into(),
            },
            HubRequest::Snapshot { .. } => DaemonResponse::Snapshotted { seq: 1 },
            HubRequest::MeasureFolders { branches, .. } => DaemonResponse::Folders(
                branches
                    .iter()
                    .map(|b| FolderInfo {
                        branch: b.clone(),
                        bytes: Some(4096),
                        stashes: vec![],
                    })
                    .collect(),
            ),
            HubRequest::DeleteFolder(_) => DaemonResponse::FolderDeleted {
                freed_bytes: 4096,
                note: None,
            },
            HubRequest::SuggestCommitMessage { harness, .. } => {
                DaemonResponse::CommitMessage(turnout_protocol::api::CommitSuggestion {
                    message: "Written by an agent".into(),
                    agent: *harness,
                    groups: vec![],
                })
            }
            HubRequest::SuggestChatTitle { .. } => {
                DaemonResponse::ChatTitle(self.title.lock().unwrap().clone())
            }
            HubRequest::EditBranch { .. } => match self.on_edit.lock().unwrap().take() {
                Some(Err(code)) => {
                    return Err(RpcError {
                        code: code.into(),
                        message: "mock".into(),
                    });
                }
                stale => DaemonResponse::Edited {
                    stale: stale.and_then(Result::ok).unwrap_or_default(),
                },
            },
            _ => DaemonResponse::Ack,
        };
        let sync = match &req {
            HubRequest::Snapshot { .. } => self.on_snapshot.lock().unwrap().take(),
            _ => None,
        };
        if self.rebasing.lock().unwrap().contains(&node_id)
            && matches!(
                req,
                HubRequest::FlushAndRelease { .. } | HubRequest::CommitBranch { .. }
            )
        {
            return Err(RpcError {
                code: rpc_error_codes::UNFINISHED.into(),
                message: "a rebase is not finished on it".into(),
            });
        }
        let deletes = matches!(req, HubRequest::DeleteFolder(_));
        let answers = matches!(req, HubRequest::AnswerQuestion { .. });
        self.sent.lock().unwrap().push((node_id, req));
        if answers && *self.nobody_asks.lock().unwrap() {
            return Err(RpcError {
                code: rpc_error_codes::NOT_FOUND.into(),
                message: "nobody waits".into(),
            });
        }
        if let Some(sync) = sync {
            sync.await;
        }
        if deletes && let Some(r) = self.on_delete.lock().unwrap().get(&node_id) {
            return r.clone();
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
    admin_id: turnout_protocol::ids::UserId,
    sched: Arc<Scheduler>,
    mock: Arc<MockDispatch>,
    _dir: tempfile::TempDir,
}

async fn harness() -> H {
    let dir = tempfile::tempdir().unwrap();
    let mut config = HubConfig::for_test(dir.path().to_path_buf());
    config.admin_password = ADMIN_PW.into();
    config.api_token = Some(STATIC_TOKEN.into());
    config.cors_origins = vec!["http://localhost:5173".into()];
    config.hub_guest_url = Some("http://10.0.0.1:7878".into());
    let db = db::test_pool().await;
    let admin_id = turnout_hub::auth::ensure_bootstrap_admin(&db, &config)
        .await
        .unwrap()
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(1024);
    let state = AppState::new(
        Arc::new(config),
        db,
        events,
        NodeRegistry::new("hub-test-endpoint".into()),
        RepoStore::new(dir.path().join("repos")),
        turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
    );
    let mock = Arc::new(MockDispatch::default());
    let sched = Arc::new(Scheduler::with_dispatch(state.clone(), mock.clone()));
    H {
        state,
        admin_id,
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
            http: turnout_hub::tls::http().build().unwrap(),
        }
    }

    async fn project(&self) -> ProjectId {
        let p = turnout_protocol::model::Project {
            id: ProjectId::new(),
            name: "demo".into(),
            bare_repo_path: "/tmp/x.git".into(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: now_ms(),
        };
        db::projects::insert(&self.state.db, self.admin_id, &p)
            .await
            .unwrap();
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

    /// As the node reports it, about the last message that it was given.
    async fn status(&self, node: NodeId, block: BlockId, status: BlockStatus) {
        let turn = self.turn(block).await;
        self.status_of(node, block, status, turn).await;
    }

    async fn status_of(&self, node: NodeId, block_id: BlockId, status: BlockStatus, turn: Turn) {
        let detail = None;
        let ev = DaemonEvent::BlockStatus {
            block_id,
            status,
            detail,
            turn,
        };
        self.sched.on_event(node, ev).await;
    }

    async fn turn(&self, block: BlockId) -> Turn {
        let db = &self.state.db;
        let last = db::blocks::delivered(db, block).await.unwrap();
        let prompts = db::events::prompts_after(db, block, 0).await.unwrap();
        prompts.iter().rfind(|e| e.seq <= last).map(|e| e.id)
    }

    /// The agent reports something about `turn`.
    async fn reports(&self, node: NodeId, block_id: BlockId, payload: SessionPayload, turn: Turn) {
        let event = Json(SessionEvent {
            id: SessionEventId::new(),
            block_id,
            seq: 0,
            event_type: payload.event_type(),
            payload,
            turn,
            created_at: now_ms(),
        });
        let ev = DaemonEvent::SessionEvent(event);
        self.sched.on_event(node, ev).await;
    }

    async fn answers(&self, node: NodeId, block: BlockId, harness: HarnessKind, text: &str) {
        let text = text.into();
        let turn = self.turn(block).await;
        let says = SessionPayload::AgentMsg { text, harness };
        self.reports(node, block, says, turn).await;
    }

    async fn events(&self, block: BlockId) -> Vec<SessionEvent> {
        db::events::list(&self.state.db, block, 0, 1000)
            .await
            .unwrap()
    }

    /// The conversation in short: what the user said, `agent: text`, `from>to`, `moved`.
    async fn story(&self, block: BlockId) -> Vec<String> {
        let short = |e: SessionEvent| match e.payload {
            SessionPayload::UserPrompt { text, .. } => text,
            SessionPayload::AgentMsg { text, harness } => format!("{harness}: {text}"),
            SessionPayload::Handoff { from, to } => format!("{from}>{to}"),
            p => p.event_type().to_string(),
        };
        let events = db::events::conversation(&self.state.db, block).await;
        events.unwrap().into_iter().map(short).collect()
    }

    /// What a node asks before it lets an agent go on.
    async fn catch_up(
        &self,
        node: NodeId,
        block_id: BlockId,
        harness: HarnessKind,
        known: &[SessionEventId],
        next: &[SessionEventId],
    ) -> (u32, Option<String>) {
        let req = DaemonRequest::CatchUp {
            block_id,
            harness,
            known: known.to_vec(),
            next: next.to_vec(),
        };
        match self.sched.on_request(node, req).await.unwrap() {
            HubResponse::CatchUp { kept, missed, .. } => (kept, missed),
            r => panic!("{r:?}"),
        }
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
        step: None,
        step_input: None,
        branch: branch.into(),
        parent_branch: None,
        harness: HarnessKind::ClaudeCode,
        permission_mode: None,
        model: None,
        effort: None,
        use_browser: None,
        desktop_mode: None,
        target_node_id: target,
        sandbox_backend_id: None,
        prompt: Some("do it".into()),
        attachments: vec![],
        task: None,
        reviews: None,
        depends_on: deps,
        title_source: turnout_protocol::model::TitleSource::Turnout,
        submit: true,
    }
}

fn texts(s: &StartBlockSpec) -> Vec<&str> {
    s.prompts.iter().map(|m| m.text.as_str()).collect()
}

fn approval(id: &str, kind: ApprovalKind) -> ApprovalOption {
    ApprovalOption {
        id: id.into(),
        name: id.into(),
        kind,
    }
}

fn runner_caps() -> NodeCapabilities {
    NodeCapabilities {
        build: None,
        runner: Some(RunnerCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            harnesses: vec![HarnessKind::ClaudeCode, HarnessKind::Codex],
            git_version: Some("2.47".into()),
            gui: false,
            host_gui: false,
            host_gui_backend: None,
        }),
        built_in: vec![],
    }
}

/// A computer that only runs sandboxes (OCI containers + KVM microVMs).
fn provider_caps() -> NodeCapabilities {
    NodeCapabilities {
        build: None,
        runner: None,
        built_in: vec![turnout_protocol::sandboxes::BuiltInCapability {
            kind: SandboxBackendKind::Oci,
            available: true,
            capabilities: turnout_protocol::sandboxes::SandboxCapabilities {
                containers: true,
                vms: true,
            },
            detail: "/usr/bin/podman (microVM: krun)".into(),
            hint: None,
        }],
    }
}

fn fc(host: NodeId) -> String {
    turnout_protocol::sandboxes::built_in_id(host, SandboxBackendKind::Oci)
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
        git_name: None,
        git_email: None,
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
        ..Default::default()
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
    async fn put(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .put(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn put_json(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .put(self.url(path))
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
    async fn send_bytes(&self, path: &str, bytes: &[u8]) -> (u16, Value) {
        let r = self
            .http
            .put(self.url(path))
            .bearer_auth(STATIC_TOKEN)
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    /// Status, headers and body; `auth`: logged in.
    async fn raw(&self, path: &str, auth: bool) -> (u16, reqwest::header::HeaderMap, Vec<u8>) {
        let mut r = self.http.get(self.url(path));
        if auth {
            r = r.bearer_auth(STATIC_TOKEN);
        }
        let r = r.send().await.unwrap();
        let (st, headers) = (r.status().as_u16(), r.headers().clone());
        (st, headers, r.bytes().await.unwrap().to_vec())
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
    db::sessions::insert(
        &h.state.db,
        &crypto::hash_token(token),
        h.admin_id,
        0,
        now_ms() - 1,
    )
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

    // The bound profile comes with the chat's setup.
    let p = h.project().await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let req = DaemonRequest::ChatSetup {
        block_id: b.id,
        harness: HarnessKind::ClaudeCode,
    };
    let resp = h.sched.on_request(node, req).await.unwrap();
    let HubResponse::ChatSetup(Json(setup)) = resp else {
        panic!("unexpected {resp:?}")
    };
    assert_eq!(
        setup.profile.unwrap().env["ANTHROPIC_API_KEY"],
        "sk-ant-SECRET"
    );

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
                   "bind_harnesses": ["antigravity"]}),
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
        ["antigravity", "claude_code", "codex"]
    );

    let (st, deleted) = srv.delete(&format!("/harness-profiles/{id}")).await;
    assert_eq!(st, 200, "{deleted}");
    assert_eq!(deleted["id"], meta["id"]);
    assert_eq!(deleted["name"], "to-delete");
    let (_, list) = srv.get("/harness-profiles").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], keep["id"]);
    assert_eq!(bindings(h.state.db.clone()).await, ["antigravity"]);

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
            "hub_data_dir": h.state.config.hub_data_dir.display().to_string(),
            "config_path": h.state.config.config_path.display().to_string(),
            "allow_ui_config_edit": true,
            "env_overrides": [],
            "preview_domain": "turnout.local",
            "origin_poll_secs": 45,
            "default_branch": "main",
            "endpoint_id": "hub-test-endpoint",
            "agent_limits": {"max_depth": 3, "max_running_per_chat": 10, "max_per_family": 40, "max_agent_turns": 200},
            "sync_mode": "automatic",
            "helper_agent": {"harness": null, "model": null, "effort": null},
            "hub_guest_url": "http://10.0.0.1:7878",
            "sandbox_idle_stop_mins": 0,
            "sandbox_default_oci_image": null,
            "sandbox_default_incus_vm_image": null,
            "sandbox_default_incus_container_image": null,
            "sandbox_default_incus_cloud_init": null,
            "sandbox_default_tart_image": null,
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
            json!({"preview_domain": " Preview.Example.COM. ", "origin_poll_secs": 120,
                   "default_branch": "trunk"}),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["preview_domain"], "preview.example.com");
    assert_eq!(s["origin_poll_secs"], 120);
    assert_eq!(s["default_branch"], "trunk");
    // Partial update keeps the other overrides; persisted across reads.
    let (_, s) = srv
        .patch("/settings", json!({"origin_poll_secs": 30}))
        .await;
    assert_eq!(
        (s["origin_poll_secs"].as_u64(), s["default_branch"].as_str()),
        (Some(30), Some("trunk"))
    );
    let (_, s2) = srv.get("/settings").await;
    assert_eq!(s, s2);
    assert_eq!(
        turnout_hub::settings::preview_domain(&h.state).await,
        "preview.example.com"
    );
    assert_eq!(turnout_hub::settings::origin_poll_secs(&h.state).await, 30);

    for bad in [
        json!({"origin_poll_secs": 1}),
        json!({"origin_poll_secs": 10_000_000}),
        json!({"preview_domain": "bad domain"}),
        json!({"preview_domain": ""}),
        json!({"default_branch": "a..b"}),
        json!({"origin_poll_secs": "x"}),
        json!({"sandbox_idle_stop_mins": 99_999}),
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

    // Login rate limiting + HTTPS Secure/Domain session cookie.
    let _ = srv
        .patch(
            "/settings",
            json!({"preview_domain": "turnout.example.com"}),
        )
        .await;
    let client = turnout_hub::tls::http().build().unwrap();
    for _ in 0..turnout_hub::auth::LOGIN_MAX_FAILURES {
        let r = client
            .post(srv.url("/auth/login"))
            .header("X-Forwarded-For", "198.51.100.77")
            .json(&json!({"username": "admin", "password": "wrong"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
    }
    let limited = client
        .post(srv.url("/auth/login"))
        .header("X-Forwarded-For", "198.51.100.77")
        .json(&json!({"username": "admin", "password": ADMIN_PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
    assert!(limited.headers().contains_key("retry-after"));

    let ok_https = client
        .post(srv.url("/auth/login"))
        .header("X-Forwarded-For", "198.51.100.88")
        .header("Host", "turnout.example.com")
        .header("X-Forwarded-Proto", "https")
        .json(&json!({"username": "admin", "password": ADMIN_PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_https.status(), 200);
    let cookie = ok_https.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("; Secure"), "{cookie}");
    assert!(cookie.contains("; Domain=turnout.example.com"), "{cookie}");
    let _ = srv
        .patch(
            "/settings",
            json!({"preview_domain": "preview.example.com"}),
        )
        .await;

    // The agent for git work: a model goes with an agent and is tidied.
    let (st, s) = srv
        .patch(
            "/settings",
            json!({"helper_agent": {"harness": "codex", "model": " gpt-5-mini "}}),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(
        s["helper_agent"],
        json!({"harness": "codex", "model": "gpt-5-mini", "effort": null})
    );
    let (st, s) = srv
        .patch(
            "/settings",
            json!({"helper_agent": {"harness": null, "model": "x", "effort": "high"}}),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    // Effort goes with the automatic agent too.
    assert_eq!(
        s["helper_agent"],
        json!({"harness": null, "model": null, "effort": "high"})
    );
    let (st, _) = srv
        .patch(
            "/settings",
            json!({"helper_agent": {"harness": "codex", "model": "a\nb"}}),
        )
        .await;
    assert_eq!(st, 400);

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
async fn origin_can_be_set_changed_and_removed() {
    let h = harness().await;
    let srv = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let up = tmp.path().join("up");
    std::fs::create_dir_all(&up).unwrap();
    git(&up, &["init", "-q", "-b", "main"]).await;
    std::fs::write(up.join("README.md"), "hi").unwrap();
    git(&up, &["add", "."]).await;
    git(&up, &["commit", "-q", "-m", "first"]).await;
    git(&up, &["branch", "feature"]).await;
    let up_sha = git(&up, &["rev-parse", "HEAD"]).await;
    let up_str = up.display().to_string();

    // A project that is only on the Hub: its main is the empty first commit.
    let (st, p) = srv
        .post("/projects", json!({"name": "silo", "origin_url": null}))
        .await;
    assert_eq!(st, 200, "{p}");
    let id = p["id"].as_str().unwrap().to_owned();
    let pid: ProjectId = id.parse().unwrap();
    let seed = h.state.repos.list_branches(pid).await.unwrap()["main"].clone();
    assert!(h.state.repos.is_seed(pid, &seed).await.unwrap());

    // Somewhere the Hub can't reach: refused, nothing changes.
    for bad in ["/nowhere/at/all", "https://127.0.0.1:1/x.git", "-uhoh"] {
        let (st, e) = srv
            .patch(&format!("/projects/{id}"), json!({"origin_url": bad}))
            .await;
        assert_eq!(st, 400, "{bad}: {e}");
    }
    let (_, got) = srv.get(&format!("/projects/{id}")).await;
    assert!(got["origin_url"].is_null(), "{got}");

    // Set: origin's history replaces the empty commit; its other branches are seen.
    let (st, p) = srv
        .patch(&format!("/projects/{id}"), json!({"origin_url": up_str}))
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["origin_url"], up_str.as_str());
    assert_eq!(
        h.state.repos.list_branches(pid).await.unwrap()["main"],
        up_sha
    );
    let project = db::projects::get(&h.state.db, pid).await.unwrap().unwrap();
    let g = turnout_hub::branches::graph(&h.state, &project)
        .await
        .unwrap();
    assert!(
        g.lanes.iter().any(|l| l.branch == "feature"),
        "{:?}",
        g.lanes
    );

    // A name change alone leaves the origin as it is.
    let (st, p) = srv
        .patch(&format!("/projects/{id}"), json!({"name": "app"}))
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["origin_url"], up_str.as_str());

    // Removed: what origin had is forgotten, the Hub's branches stay.
    let (st, p) = srv
        .patch(&format!("/projects/{id}"), json!({"origin_url": null}))
        .await;
    assert_eq!(st, 200, "{p}");
    assert!(p["origin_url"].is_null(), "{p}");
    assert!(
        h.state
            .repos
            .list_refs(pid, "refs/remotes/origin/")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        h.state.repos.list_branches(pid).await.unwrap()["main"],
        up_sha
    );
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
    assert!(p["forge"].is_null() && p["repo"].is_null());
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
    // The origin is never reached (no network in tests): `ssh` fails at once.
    // SAFETY: this test is alone in its process, and nothing else reads the environment yet.
    unsafe { std::env::set_var("GIT_SSH_COMMAND", "false") };
    let h = harness().await;
    let srv = h.serve().await;
    let (st, p) = srv
        .post(
            "/projects",
            json!({"name": "turnout", "origin_url": "git@github.com:acme/turnout.git", "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["forge"], "github");
    assert_eq!(p["repo"], "acme/turnout");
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
            "title": title, "branch": branch, "parent_branch": null,
            "harness": "claude_code", "permission_mode": null, "target_node_id": null,
            "prompt": "hello agent", "depends_on": []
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
    assert_eq!(c["status"], "stopped");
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
    let (st, list) = srv.get("/sandbox-backends").await;
    assert_eq!(st, 200);
    let b = &list.as_array().unwrap()[0];
    assert_eq!(b["id"], fc(host));
    assert_eq!(
        (b["family"].as_str(), b["status"].as_str()),
        (Some("built_in"), Some("ok"))
    );
    assert_eq!(b["host_node"], host.to_string());
    let enc = fc(host).replace('/', "%2F");
    let (st, child) = srv
        .post(
            &format!("/sandbox-backends/{enc}/provision"),
            json!({"name": "vm-1", "template": "debian/12", "vm": true}),
        )
        .await;
    assert_eq!(st, 200, "{child}");
    assert_eq!(child["status"], "provisioning");
    assert_eq!(child["isolation_tier"], "sandboxed");
    assert_eq!(child["provider_instance"], "inst-1");
    assert_eq!(child["parent_node_id"], host.to_string());
    let sent = h.mock.take();
    let HubRequest::ExecutorProvision {
        guest,
        child_node_id,
        ..
    } = &sent[0].1
    else {
        panic!("{sent:?}")
    };
    let join_token = &guest.join_token;
    assert_eq!(guest.hub_url, "http://10.0.0.1:7878");
    assert_eq!(child["sandbox_backend"], fc(host));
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

    // A backend the computer doesn't have -> 404; offline host -> 503.
    let (st, _) = srv
        .post(
            &format!("/sandbox-backends/{host}%2Ftart/provision"),
            json!({"name": "x"}),
        )
        .await;
    assert_eq!(st, 404);

    // Destroy: ExecutorOp::Destroy to the host, node removed.
    let (st, d) = srv
        .post(&format!("/nodes/{child_id}/destroy"), json!(null))
        .await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["status"], "destroying");
    assert!(h.mock.take().iter().any(|(n, r)| *n == host
        && matches!(
            r,
            HubRequest::ExecutorOp {
                op: turnout_protocol::rpc::InstanceOp::Destroy,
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
            &format!("/sandbox-backends/{enc}/provision"),
            json!({"name": "x"}),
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
        &PullRequest {
            project_id: p,
            number: 7,
            forge: turnout_protocol::model::ForgeKind::Gitlab,
            branch: "feat/pr".into(),
            title: "Add thing".into(),
            url: "https://gitlab.com/o/r/-/merge_requests/7".into(),
            state: PrState::Open,
            ci_status: Some(turnout_protocol::model::CiStatus::Failure),
            unresolved_cnt: 3,
            updated_at: now_ms(),
        },
    )
    .await
    .unwrap();
    let (_, prs) = srv.get(&format!("/projects/{p}/prs")).await;
    assert_eq!(
        (&prs[0]["number"], &prs[0]["forge"]),
        (&json!(7), &json!("gitlab"))
    );

    let (st, b) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"address_reviews": {"number": 7}}}),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["branch"], "feat/pr");
    assert_eq!(b["title"], "Address reviews on MR !7");
    let (st, b) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"fix_ci": {"number": 7}}}),
        )
        .await;
    assert_eq!(st, 200);
    assert!(b["title"].is_string());
    let (st, _) = srv
        .post(
            &format!("/projects/{p}/prs/action"),
            json!({"action": {"fix_ci": {"number": 99}}}),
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
    assert_eq!(lane["pr"]["number"], 7);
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
        matches!(rx.recv().await.unwrap().event(), Some(ServerEvent::NodeUpserted { node }) if node.status == NodeStatus::Online)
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
        turn: h.turn(b.id).await,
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
        .provision_sandbox_for(
            h.admin_id,
            &fc(host),
            turnout_protocol::sandboxes::ProvisionSandboxRequest {
                name: Some("vm".into()),
                project_id: None,
                template: None,
                vm: Some(true),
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
    assert_eq!(texts(spec), ["do it"]);
    assert_eq!(spec.project.id, p);
    assert!(spec.restore_snapshot.is_none());
    let l = h.lease(p, "feat/s").await;
    assert_eq!((l.holder_node_id, l.active_count), (Some(node), 1));
}

#[tokio::test]
async fn harness_capability_filtering() {
    let h = harness().await;
    let p = h.project().await;
    let _node = h.runner("laptop").await; // claude_code + codex only
    let mut req = nb(p, "feat/g", None, vec![]);
    req.harness = HarnessKind::Antigravity;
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
            // An agent may list them in any order and call them anything.
            options: vec![
                approval("no", ApprovalKind::RejectOnce),
                approval("always", ApprovalKind::AllowAlways),
                approval("allow_once", ApprovalKind::AllowOnce),
            ],
        },
        turn: h.turn(b.id).await,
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
    // A scheduling pass already under way (each join starts one) may be the one to hand it over;
    // then b starts a moment after this returns.
    let sent = std::sync::Mutex::new(vec![]);
    h.until("start on n2", async || {
        let mut sent = sent.lock().unwrap();
        sent.extend(h.mock.take());
        sent.iter()
            .any(|(n, r)| *n == n2 && matches!(r, HubRequest::StartBlock(s) if s.block.id == b.id))
    })
    .await;
    let sent = sent.into_inner().unwrap();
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
    h.until_status(c.id, BlockStatus::Running).await;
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
        merge_block_id: Some(merge_block_id),
    } = r
    else {
        panic!("{r:?}")
    };
    assert_eq!(branch, "feat/new-offline-dev-laptop");
    let q = h.lease(p, &branch).await;
    assert_eq!(
        (q.latest_seq, q.base_commit.as_deref(), q.holder_node_id),
        // Its folder on the node is still the one of `feat/new`.
        (1, Some("deadbeef"), None)
    );
    let (_, snap) = db::leases::latest_snapshot(&h.state.db, p, &branch)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snap.branch, branch);
    let m = h.block(merge_block_id).await;
    let asked =
        db::events::latest_of_type(&h.state.db, merge_block_id, SessionEventType::UserPrompt)
            .await
            .unwrap()
            .unwrap();
    assert!(matches!(
        asked.payload,
        SessionPayload::UserPrompt {
            step: Some(StepKind::Reconcile),
            ..
        }
    ));
    // A message with a step, not a merge in progress.
    assert!(!h.block(merge_block_id).await.reconciling);
    assert_eq!(m.status, BlockStatus::Planned);
    assert_eq!(m.branch, "feat/new");
    assert_eq!(m.parent_branch.as_deref(), Some(branch.as_str()));
    // Hub never overwrote the original branch.
    assert_eq!(
        h.lease(p, "feat/new").await.base_commit.as_deref(),
        Some("c0ffee2")
    );

    // The node didn't hear the answer and asks again: the same branch, no second merge chat.
    let chats = db::blocks::list_for_project(&h.state.db, p)
        .await
        .unwrap()
        .len();
    let again = h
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
    assert_eq!(
        again,
        ReconcileOutcome::Quarantined {
            branch: branch.clone(),
            merge_block_id: None
        }
    );
    let now = db::blocks::list_for_project(&h.state.db, p).await.unwrap();
    assert_eq!(now.len(), chats);
    assert_eq!(h.lease(p, &branch).await.latest_seq, 1);

    // Quarantining again picks a unique name.
    let r = h
        .sched
        .reconcile_offline(n1, p, "feat/new", 1, 1, "x".into(), None)
        .await
        .unwrap();
    assert!(
        matches!(r, ReconcileOutcome::Quarantined { ref branch, .. } if branch == "feat/new-offline-dev-laptop-2")
    );

    // A reminder to merge is a chat like any other: no approval gate after its turn.
    h.sched.run(merge_block_id).await.unwrap();
    let holder = h.block(merge_block_id).await.target_node_id.unwrap();
    h.status(holder, merge_block_id, BlockStatus::Completed)
        .await;
    assert_eq!(h.block(merge_block_id).await.status, BlockStatus::Completed);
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
    assert_eq!(c.status, BlockStatus::Stopped);
    assert_eq!(h.lease(p, "feat/z").await.active_count, 0);
    assert!(h.mock.take().iter().any(|(n, r)| *n == node
        && matches!(r, HubRequest::CancelBlock { block_id } if *block_id == b.id)));

    // A stopped chat goes on with the next message.
    h.mock.take();
    h.sched
        .prompt(b.id, "go on".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    assert_eq!(h.mock.starts().len(), 1);
}

#[tokio::test]
async fn stopping_a_subagent_goes_to_the_node_and_leaves_the_chat_alone() {
    let h = harness().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/sub", Some(node)).await;
    h.mock.take();
    let after = h.sched.stop_subagent(b.id, "child-1".into()).await.unwrap();
    assert_eq!(after.status, BlockStatus::Running);
    assert!(h.mock.take().iter().any(|(n, r)| *n == node
        && matches!(r, HubRequest::CancelSubagent { block_id, session_id }
            if *block_id == b.id && session_id == "child-1")));
    assert_eq!(h.lease(p, "feat/sub").await.active_count, 1);

    // The node is not reachable: the user is told.
    h.mock.fail.lock().unwrap().insert(node);
    assert!(h.sched.stop_subagent(b.id, "child-1".into()).await.is_err());
}

#[tokio::test]
async fn prompt_snapshot_rebase() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/h", Some(node)).await;
    h.mock.take();

    // Prompts on a running block wait for the end of its turn.
    h.sched
        .prompt(b.id, "next step".into(), vec![], None)
        .await
        .unwrap();
    h.sched
        .prompt(b.id, "and this".into(), vec![], None)
        .await
        .unwrap();
    assert!(h.mock.take().is_empty());
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    assert_eq!(texts(&h.mock.starts()[0].1), ["next step", "and this"]);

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
    h.sched
        .prompt(b.id, "one more thing".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    let starts = h.mock.starts();
    assert_eq!(texts(&starts[0].1), ["one more thing"]);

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
    let rebase: BlockId = r["id"].as_str().unwrap().parse().unwrap();
    let asked = db::events::latest_of_type(&h.state.db, rebase, SessionEventType::UserPrompt)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        asked.payload,
        SessionPayload::UserPrompt {
            step: Some(StepKind::Reconcile),
            ..
        }
    ));
    // A message with a step, not a merge in progress.
    assert!(!h.block(rebase).await.reconciling);
    assert_eq!(r["branch"], "feat/h");
    assert!(r["title"].as_str().unwrap().contains("origin/main"));
}

#[tokio::test]
async fn steps_go_with_their_message() {
    let h = harness().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let mut req = nb(p, "feat/plan", Some(node), vec![]);
    req.step = Some(StepKind::Plan);
    let b = h.sched.create_block(req).await.unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts.last().unwrap().1.step, Some(StepKind::Plan));
    h.status(node, b.id, BlockStatus::Completed).await;

    // The step is for that message only: a plain reply is plain again.
    h.sched
        .prompt(b.id, "sounds good".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(h.mock.starts().last().unwrap().1.step, None);
    h.status(node, b.id, BlockStatus::Completed).await;
    let ev = h
        .sched
        .prompt(b.id, "build it".into(), vec![], Some(StepKind::Build))
        .await
        .unwrap();
    assert!(matches!(
        ev.payload,
        SessionPayload::UserPrompt {
            step: Some(StepKind::Build),
            ..
        }
    ));
    assert_eq!(
        h.mock.starts().last().unwrap().1.step,
        Some(StepKind::Build)
    );
    // An ordinary chat doesn't wait for approval after its turn.
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Completed);
}

/// The brief of a step the user chose, recorded right after their message.
fn brief_of(events: &[SessionEvent], message: SessionEventId) -> (StepInput, String) {
    events
        .iter()
        .find_map(|e| match &e.payload {
            SessionPayload::StepBrief { input, brief } if e.turn == Some(message) => {
                Some((input.clone(), brief.clone()))
            }
            _ => None,
        })
        .expect("a brief")
}

#[tokio::test]
async fn the_hub_briefs_a_step_and_the_text_stays_the_users() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("n").await;
    let p = h.project().await;
    let (st, a) = srv
        .send_bytes(
            &format!("/projects/{p}/artifacts/file?path=plans/login.md"),
            b"# Login\n- [ ] form\n- [ ] tests\n",
        )
        .await;
    assert_eq!(st, 200, "{a}");

    // Build with only a plan: no words of the user, the brief says it all.
    let (st, b) = srv
        .post(
            &format!("/projects/{p}/blocks"),
            json!({
                "title": "Build login", "branch": "feat/login", "parent_branch": "main",
                "harness": "claude_code", "target_node_id": node, "depends_on": [],
                "step": "build", "step_input": {"plan": "plans/login.md"},
            }),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    let id: BlockId = b["id"].as_str().unwrap().parse().unwrap();
    let events = h.events(id).await;
    let SessionPayload::UserPrompt {
        text, attachments, ..
    } = &events[0].payload
    else {
        panic!("{events:?}")
    };
    assert_eq!(text, "");
    assert_eq!(attachments, &["plans/login.md"], "the plan goes along");
    let (input, brief) = brief_of(&events, events[0].id);
    assert_eq!(input.plan.as_deref(), Some("plans/login.md"));
    assert!(
        brief.contains("carry out the plan `plans/login.md`"),
        "{brief}"
    );
    let start = h.mock.starts().last().unwrap().1.clone();
    assert_eq!(texts(&start), [brief.as_str()]);
    assert_eq!(start.step, Some(StepKind::Build));
    h.status(node, id, BlockStatus::Completed).await;

    // Review: compared with where the branch started, the user's words after the brief.
    let (st, ev) = srv
        .post(
            &format!("/blocks/{id}/prompt"),
            json!({"text": "look at the error paths", "step": "review", "step_input": {"plan": "plans/login.md"}}),
        )
        .await;
    assert_eq!(st, 200, "{ev}");
    let review: SessionEventId = ev["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(ev["payload"]["text"], "look at the error paths");
    let (input, brief) = brief_of(&h.events(id).await, review);
    assert_eq!(input.base.as_deref(), Some("main"));
    assert!(brief.contains("`git diff main...HEAD`"), "{brief}");
    let start = h.mock.starts().last().unwrap().1.clone();
    assert_eq!(
        texts(&start),
        [format!("{brief}\n\nlook at the error paths")]
    );
    h.status(node, id, BlockStatus::Completed).await;

    // Fix: the problems word for word.
    let (st, ev) = srv
        .post(
            &format!("/blocks/{id}/prompt"),
            json!({"text": "", "step": "build", "step_input": {"problems": ["no test for a wrong password"]}}),
        )
        .await;
    assert_eq!(st, 200, "{ev}");
    let fix: SessionEventId = ev["id"].as_str().unwrap().parse().unwrap();
    let (_, brief) = brief_of(&h.events(id).await, fix);
    assert!(brief.contains("1. no test for a wrong password"), "{brief}");

    // A plan that isn't in the artifacts, and a plain empty message, are refused.
    h.status(node, id, BlockStatus::Completed).await;
    let (st, _) = srv
        .post(
            &format!("/blocks/{id}/prompt"),
            json!({"text": "", "step": "build", "step_input": {"plan": "plans/nope.md"}}),
        )
        .await;
    assert_eq!(st, 400);
    let (st, _) = srv
        .post(&format!("/blocks/{id}/prompt"), json!({"text": " "}))
        .await;
    assert_eq!(st, 400);

    // Going back to the review takes its brief along.
    h.sched.rewind(id, back(review, None)).await.unwrap();
    assert!(
        !h.events(id)
            .await
            .iter()
            .any(|e| e.turn == Some(review) || e.turn == Some(fix))
    );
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
    let parent = h.join("host", None, provider_caps()).await;
    let child = h.runner("box").await;
    let mut n = db::nodes::get(&h.state.db, child).await.unwrap().unwrap();
    n.parent_node_id = Some(parent);
    n.sandbox_backend = Some(fc(parent));
    n.provider_instance = Some("inst-1".into());
    db::nodes::upsert(&h.state.db, Some(h.admin_id), &n)
        .await
        .unwrap();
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
    db::nodes::upsert(&h.state.db, Some(h.admin_id), &n)
        .await
        .unwrap();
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
    let host = h.runner("laptop").await;
    for agent in ["claude_code", "codex"] {
        srv.post(
            "/harness-profiles",
            json!({"name": agent, "secret": HarnessProfileSecret::default(),
                   "bind_harnesses": [agent]}),
        )
        .await;
    }
    let p = h.project().await;
    let b = h.new_block(p, "feat/vm", Some(vm)).await; // Claude Code
    let other = h.new_block(p, "feat/host", Some(host)).await;
    let fetch = |node, block_id, harness| {
        h.sched
            .on_request(node, DaemonRequest::ChatSetup { block_id, harness })
    };
    assert!(fetch(vm, b.id, HarnessKind::ClaudeCode).await.is_ok());
    assert!(fetch(vm, b.id, HarnessKind::Codex).await.is_err());
    // Not for chats elsewhere.
    assert!(fetch(vm, other.id, HarnessKind::ClaudeCode).await.is_err());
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

    // No origin: sync is a successful no-op.
    let (st, s) = srv.post(&format!("/projects/{id}/sync"), json!({})).await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["prs_synced"], false);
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
    let http = turnout_hub::tls::http().build().unwrap();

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

#[tokio::test]
async fn a_stacked_branch_squashed_into_main_moves_its_children_there() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    for (name, from, file) in [
        ("feat/a", "main", "a.txt"),
        ("feat/b", "feat/a", "b.txt"),
        ("feat/c", "feat/b", "c.txt"),
    ] {
        let (st, e) = s
            .post(
                &format!("/projects/{p}/branches"),
                json!({"name": name, "from": from}),
            )
            .await;
        assert_eq!(st, 200, "{e}");
        push_commit(&h, p, name, from, &[(file, "x\n")]).await;
    }
    // feat/b (started from feat/a) goes into main in one commit, feat/a's work with it.
    push_commit(&h, p, "main", "main", &[("a.txt", "x\n"), ("b.txt", "x\n")]).await;

    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat/b")["merged_into"]["base"], "main");
    assert_eq!(
        lane(&g, "feat/c")["restack"]["onto"],
        "main",
        "{}",
        lane(&g, "feat/c")
    );
    assert_eq!(lane(&g, "feat/c")["restack"]["parent"], "feat/b");
}

async fn api_project(s: &Srv) -> ProjectId {
    let (st, p) = s.post("/projects", json!({"name": "app"})).await;
    assert_eq!(st, 200, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

/// What bringing `head` into `base` would do.
async fn compare(s: &Srv, p: ProjectId, head: &str, base: &str) -> Value {
    let url = format!("/projects/{p}/branches/merge/preview");
    let (st, r) = s.post(&url, json!({"heads": [head], "base": base})).await;
    assert_eq!(st, 200, "{r}");
    r[0].clone()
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
async fn merge_commits_leftovers_then_merges_and_goes_on() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    push_commit(&h, p, "feat", "main", &[("b.txt", "new\nfile\n")]).await;
    let chat = h.new_block(p, "feat", Some(node)).await;
    h.mock.take();

    let preview = format!("/projects/{p}/branches/merge/preview");
    let one = json!({"heads": ["feat"], "base": "main"});
    let (st, c) = s.post(&preview, one.clone()).await;
    assert_eq!(st, 200, "{c}");
    let c = &c[0];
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
    let req = one.clone();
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
    let (_, c) = s.post(&preview, one).await;
    let c = &c[0];
    assert_eq!(c["blocked"], Value::Null);
    assert_eq!(c["uncommitted"][0]["files"], json!(["wip.txt"]));
    assert_eq!(c["uncommitted"][0]["node_name"], "laptop");

    let (st, r) = s
        .post(&format!("/projects/{p}/branches/merge"), req.clone())
        .await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");
    assert_eq!(r["merged"], json!(["feat"]));
    assert!(
        h.mock.take().iter().any(|(n, r)| *n == node
            && matches!(r, HubRequest::CommitBranch { branch, .. } if branch == "feat")),
        "asked the node to commit leftovers"
    );
    let heads = h.state.repos.list_branches(p).await.unwrap();
    assert_eq!(heads["main"], heads["feat"]);
    // A merge is a fact about the branch: its chat is a chat like any other, and can be written to.
    assert_eq!(h.block(chat.id).await.status, BlockStatus::Completed);
    h.sched
        .prompt(chat.id, "one more thing".into(), vec![], None)
        .await
        .unwrap();
    h.status(node, chat.id, BlockStatus::Completed).await;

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
            json!({"heads": ["feat"], "base": "main", "message": "Ship it"}),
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
async fn conflicts_become_a_reconcile_step_in_a_chat_that_goes_on() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let node = h.runner("laptop").await;
    let before = h.state.repos.list_branches(p).await.unwrap();
    let url = format!("/projects/{p}/branches/merge");

    // Without anybody to finish it, nothing changes.
    let (_, r) = s
        .post(&url, json!({"heads": ["feat"], "base": "main"}))
        .await;
    assert_eq!(
        (&r["outcome"], &r["stopped_at"], &r["conflicts"], &r["chat"]),
        (
            &json!("conflicts"),
            &json!("feat"),
            &json!(["a.txt"]),
            &Value::Null
        ),
        "{r}"
    );
    assert_eq!(h.state.repos.list_branches(p).await.unwrap(), before);

    // A chat that talks on `main` takes the step.
    let talk = h.new_block(p, "main", Some(node)).await;
    h.status(node, talk.id, BlockStatus::Completed).await;
    h.mock.take();
    let req = json!({"heads": ["feat"], "base": "main", "reconcile": {"chat": talk.id}});
    let (st, r) = s.post(&url, req.clone()).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(
        (&r["chat"]["id"], &r["chat"]["reconciling"]),
        (&json!(talk.id), &json!(true))
    );
    let (_, spec) = h.mock.starts().pop().unwrap();
    let begin = spec.merge.clone().unwrap();
    assert_eq!(
        (
            begin.commit.as_str(),
            begin.git_ref.as_str(),
            begin.message.as_str()
        ),
        (
            before["feat"].as_str(),
            "refs/heads/feat",
            "Merge feat into main"
        )
    );
    assert_eq!(spec.step, Some(StepKind::Reconcile));
    let prompt = texts(&spec)[0];
    assert!(
        prompt.contains("- a.txt\n") && prompt.contains("already started in your folder"),
        "{prompt}"
    );
    let g = h.graph(&s, p).await;
    let open = &lane(&g, "main")["reconcile"];
    assert_eq!(
        (&open["from"], &open["paths"]),
        (&json!("feat"), &json!(["a.txt"]))
    );
    // Asking again is the same step; bringing in something else waits for it.
    assert_eq!(s.post(&url, req).await.1["chat"]["id"], json!(talk.id));
    push_commit(&h, p, "other", "main", &[("o.txt", "o\n")]).await;
    let (st, e) = s
        .post(&url, json!({"heads": ["other"], "base": "main"}))
        .await;
    assert!(
        st == 409 && e["message"].as_str().unwrap().contains("feat"),
        "{e}"
    );
    // It stays on its branch until then.
    let (st, _) = s
        .post(
            &format!("/blocks/{}/actions", talk.id),
            json!({"action": "move", "branch": "other", "new_from": null, "with_changes": false, "node_id": null}),
        )
        .await;
    assert_eq!(st, 409);

    // Turn over, nothing merged: the chat needs the user.
    h.status(node, talk.id, BlockStatus::Completed).await;
    h.until_status(talk.id, BlockStatus::NeedsApproval).await;
    assert!(note(&h, talk.id).await.contains("doesn't contain feat"));
    let reply = async || {
        let (st, e) = s
            .post(
                &format!("/blocks/{}/prompt", talk.id),
                json!({"text": "go on"}),
            )
            .await;
        assert_eq!(st, 200, "{e}");
        assert_eq!(h.block(talk.id).await.status, BlockStatus::Running);
    };

    // Merged, but with the markers in it.
    reply().await;
    let marked = "<<<<<<< HEAD\nmain\n=======\nfeat\n>>>>>>> feat\n";
    agent_merges(&h, p, "main", "feat", marked).await;
    h.status(node, talk.id, BlockStatus::Completed).await;
    h.until_status(talk.id, BlockStatus::NeedsApproval).await;
    assert!(
        note(&h, talk.id)
            .await
            .starts_with("There are still conflict markers in a.txt")
    );

    // Resolved: the step is done, and the chat is a plain chat again.
    reply().await;
    agent_merges(&h, p, "main", "feat", "both\n").await;
    h.status(node, talk.id, BlockStatus::Completed).await;
    h.until_status(talk.id, BlockStatus::Completed).await;
    assert!(!h.block(talk.id).await.reconciling);
    assert_eq!(note(&h, talk.id).await, "Merged feat into main.");
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat")["merged_into"]["base"], "main");
    assert_eq!(lane(&g, "main")["reconcile"], Value::Null);
    h.mock.take();
    s.post(
        &format!("/blocks/{}/prompt", talk.id),
        json!({"text": "thanks"}),
    )
    .await;
    let (_, spec) = h.mock.starts().pop().unwrap();
    assert_eq!((spec.step, spec.merge), (None, None));
}

#[tokio::test]
async fn a_reconcile_step_waits_for_approval_when_asked_to() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let node = h.runner("laptop").await;
    let url = format!("/projects/{p}/branches/merge");
    let with = json!({"harness": "codex", "approve": true});
    let (_, r) = s
        .post(
            &url,
            json!({"heads": ["feat"], "base": "main", "reconcile": with}),
        )
        .await;
    let chat: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        (
            &r["chat"]["branch"],
            &r["chat"]["harness"],
            &r["chat"]["title"]
        ),
        (
            &json!("main"),
            &json!("codex"),
            &json!("Bring feat into main")
        )
    );
    let (_, spec) = h.mock.starts().pop().unwrap();
    assert!(texts(&spec)[0].contains("don't commit"));

    // Approving what isn't there yet explains why and changes nothing.
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::NeedsApproval).await;
    let approve = json!({"action": "approve", "request_id": null, "choice": null});
    let (st, e) = s
        .post(&format!("/blocks/{chat}/actions"), approve.clone())
        .await;
    assert!(
        st == 409
            && e["message"]
                .as_str()
                .unwrap()
                .contains("doesn't contain feat")
    );

    s.post(&format!("/blocks/{chat}/prompt"), json!({"text": "go on"}))
        .await;
    agent_merges(&h, p, "main", "feat", "both\n").await;
    h.status(node, chat, BlockStatus::Completed).await;
    h.until_status(chat, BlockStatus::NeedsApproval).await;
    assert!(note(&h, chat).await.starts_with("Resolved. Approve"));
    assert!(h.block(chat).await.reconciling);
    // Meanwhile nothing takes main elsewhere: its folder is half-way through the merge.
    push_commit(&h, p, "other", "main", &[("o.txt", "o\n")]).await;
    let (st, e) = s
        .post(&url, json!({"heads": ["main"], "base": "other"}))
        .await;
    assert_eq!(st, 409, "{e}");
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("in the middle of bringing in feat")
    );
    let (st, b) = s.post(&format!("/blocks/{chat}/actions"), approve).await;
    assert_eq!((st, &b["status"]), (200, &json!("completed")), "{b}");
    assert!(!h.block(chat).await.reconciling);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat")["merged_into"]["base"], "main");
}

#[tokio::test]
async fn several_branches_go_fewest_conflicts_first_and_stop_at_a_conflict() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    let base = [("a.txt", "base\n"), ("b.txt", "base\n")];
    push_commit(&h, p, "main", "main", &base).await;
    push_commit(&h, p, "clean", "main", &[("c.txt", "c\n")]).await;
    push_commit(
        &h,
        p,
        "two",
        "main",
        &[("a.txt", "two\n"), ("b.txt", "two\n")],
    )
    .await;
    push_commit(&h, p, "one", "main", &[("a.txt", "one\n")]).await;
    let moved = [("a.txt", "main\n"), ("b.txt", "main\n")];
    push_commit(&h, p, "main", "main", &moved).await;
    let heads = json!(["two", "one", "clean"]);

    let preview = format!("/projects/{p}/branches/merge/preview");
    let (_, all) = s
        .post(&preview, json!({"heads": heads, "base": "main"}))
        .await;
    let order: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["head"].clone())
        .collect();
    assert_eq!(order, ["clean", "one", "two"]);
    assert_eq!(all[2]["conflicts"], json!(["a.txt", "b.txt"]));

    let url = format!("/projects/{p}/branches/merge");
    let req = json!({"heads": heads, "base": "main", "reconcile": {}});
    let (_, r) = s.post(&url, req).await;
    assert_eq!(
        (&r["merged"], &r["stopped_at"], &r["remaining"]),
        (&json!(["clean"]), &json!("one"), &json!(["two"])),
        "{r}"
    );
    let chat: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    let bare = h.state.repos.bare_path(p);
    assert_eq!(git(&bare, &["show", "main:c.txt"]).await, "c");
    assert_eq!(
        lane(&h.graph(&s, p).await, "main")["reconcile"]["then"],
        json!(["two"])
    );

    // Once `one` is in, `two` follows, and conflicts in the same chat.
    agent_merges(&h, p, "main", "one", "one and main\n").await;
    h.status(node, chat, BlockStatus::Completed).await;
    h.until("the next branch is brought in", async || {
        let g = h.graph(&s, p).await;
        lane(&g, "main")["reconcile"]["source"] == "two"
    })
    .await;
    assert!(h.block(chat).await.reconciling);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "one")["merged_into"]["base"], "main");
    assert_eq!(lane(&g, "main")["reconcile"]["then"], json!([]));
    // The chat is started again for it, maybe a moment after the graph says so.
    let mut git_ref = String::new();
    for _ in 0..200 {
        if let Some((_, spec)) = h.mock.starts().pop() {
            git_ref = spec.merge.map(|m| m.git_ref).unwrap_or_default();
        }
        if git_ref == "refs/heads/two" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(git_ref, "refs/heads/two");
}

#[tokio::test]
async fn keep_up_to_date_brings_the_base_in_when_idle_and_only_conflicts_need_you() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "base\n")]).await;
    push_commit(&h, p, "feat", "main", &[("f.txt", "f\n")]).await;
    let url = format!("/projects/{p}/branches/follow");
    let (st, _) = s
        .put_json(&url, json!({"branch": "feat", "base": "main"}))
        .await;
    assert_eq!(st, 204);
    let g = h.graph(&s, p).await;
    assert_eq!(
        lane(&g, "feat")["follow"],
        json!({"base": "main", "conflicts": []})
    );
    let repos = &h.state.repos;
    let contains = async |b: &str| {
        let (main, tip) = (repos.tip(p, "main"), repos.tip(p, b));
        let (main, tip) = (main.await.unwrap().unwrap(), tip.await.unwrap().unwrap());
        repos.is_ancestor(p, &main, &tip).await.unwrap()
    };

    // Idle: its own commit goes on top of main's, and the old tip is an undo point.
    push_commit(&h, p, "main", "main", &[("b.txt", "b\n")]).await;
    h.sched.follow_bases().await.unwrap();
    assert!(contains("feat").await);
    let bare = h.state.repos.bare_path(p);
    assert_eq!(
        git(&bare, &["log", "-1", "--format=%s", "feat"]).await,
        "work on feat"
    );
    let (_, undo) = s
        .get(&format!("/projects/{p}/branches/undo?branch=feat"))
        .await;
    assert_eq!(undo.as_array().unwrap().len(), 1, "{undo}");

    // Not while a chat works there.
    let chat = h.new_block(p, "feat", Some(node)).await;
    push_commit(&h, p, "main", "main", &[("c.txt", "c\n")]).await;
    h.sched.follow_bases().await.unwrap();
    assert!(!contains("feat").await);
    h.status(node, chat.id, BlockStatus::Completed).await;
    h.sched.follow_bases().await.unwrap();
    assert!(contains("feat").await);

    // Conflicts: nothing changes, the lane says so, and it isn't tried again for the same main.
    push_commit(&h, p, "feat", "main", &[("a.txt", "feat\n")]).await;
    push_commit(&h, p, "main", "main", &[("a.txt", "main\n")]).await;
    let tip = repos.tip(p, "feat").await.unwrap();
    h.sched.follow_bases().await.unwrap();
    assert_eq!(repos.tip(p, "feat").await.unwrap(), tip);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat")["follow"]["conflicts"], json!(["a.txt"]));
    h.mock.take();
    h.sched.follow_bases().await.unwrap();
    assert!(h.mock.take().is_empty());

    let (st, _) = s
        .put_json(&url, json!({"branch": "feat", "base": null}))
        .await;
    assert_eq!(st, 204);
    assert_eq!(lane(&h.graph(&s, p).await, "feat")["follow"], Value::Null);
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
                "env": {"ANTHROPIC_BASE_URL": "sk-secret", "OTHER": "x"},
                "files": {".claude/settings.json": "{\"hidden\":1}"},
                "mcp_servers": {"fs": {"command": "mcp-fs", "env": {"T": "mcp-secret"}}},
                "instructions": "Be brief"
            }),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["env"], json!(["ANTHROPIC_BASE_URL", "OTHER"]));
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
    assert_eq!(a["env"], json!(["ANTHROPIC_BASE_URL"]));
    assert_eq!(a["files"], json!([".claude/settings.json"]));
    let id = db::harness::binding_for(&h.state.db, h.admin_id, HarnessKind::ClaudeCode)
        .await
        .unwrap()
        .unwrap();
    let blob = db::harness::get_blob(&h.state.db, id)
        .await
        .unwrap()
        .unwrap();
    let key = crypto::SecretKey::from_hex(&"ab".repeat(32)).unwrap();
    let secret = crypto::decrypt_profile(&key, id, &blob).unwrap();
    assert_eq!(secret.env["ANTHROPIC_BASE_URL"], "sk-secret");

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
    let (_, e) = s.get(&entry("kind=variable&name=ANTHROPIC_BASE_URL")).await;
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

    /// What a node is sent next to start, also a moment later.
    async fn next_start(&self) -> StartBlockSpec {
        for _ in 0..500 {
            if let Some((_, spec)) = self.mock.starts().pop() {
                return spec;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("nothing was started");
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

async fn events_until_changed(
    rx: &mut tokio::sync::broadcast::Receiver<turnout_hub::state::ScopedEvent>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !matches!(
            rx.recv().await.unwrap().event(),
            Some(ServerEvent::BranchesChanged { .. })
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
            json!({"heads": ["brand/new"], "base": "main"}),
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
    assert!(offer(vm, "main", &merged).await, "default branch, sandbox");
    let more = child(&merged).await;
    assert!(offer(a, "main", &more).await, "default branch, computer");
    // A sandbox that holds the default branch may push it like any other.
    let on_main = h.new_block(p, "main", Some(vm)).await;
    let sha = heads().await["main"].clone();
    assert!(
        turnout_hub::transport::git_stream::sandbox_may_push(
            &h.state,
            vm,
            p,
            &sha,
            "refs/heads/main"
        )
        .await
        .unwrap(),
        "{on_main:?}"
    );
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
    let (_, r) = pull(json!({"reconcile": {}})).await;
    let id: BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    let starts = h.mock.starts();
    let begin = starts[0].1.merge.clone().unwrap();
    assert_eq!(
        (begin.git_ref.as_str(), begin.name.as_str()),
        ("refs/remotes/origin/main", "origin/main")
    );
    let (_, again) = pull(json!({"reconcile": {}})).await;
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
    for (run, max) in [("first", 5000), ("again", 1500)] {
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
    h.status(node, b.id, BlockStatus::Failed).await;
    h.sched
        .prompt(b.id, "and that".into(), vec![], None)
        .await
        .unwrap();
    h.status(node, b.id, BlockStatus::Failed).await;
    h.mock.take();
    h.sched.run(b.id).await.unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    // Nobody has answered either.
    let spec = &starts[0].1;
    assert_eq!(
        (texts(spec), spec.again),
        (vec!["do it", "and that"], false)
    );

    h.answers(node, b.id, HarnessKind::ClaudeCode, "half of it")
        .await;
    h.status(node, b.id, BlockStatus::Failed).await;
    h.sched.run(b.id).await.unwrap();
    let spec = h.mock.starts().pop().unwrap().1;
    assert_eq!((texts(&spec), spec.again), (vec!["and that"], true));
    assert_eq!(spec.turn, h.turn(b.id).await);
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

    h.sched
        .prompt(b.id, "Fix it".into(), vec![], None)
        .await
        .unwrap();
    let (node, spec) = h.mock.starts().pop().unwrap();
    assert_eq!((node, texts(&spec)), (n2, vec!["Fix it"]));
    let claude = HarnessKind::ClaudeCode;
    let fix_it = spec.prompts[0].event_id;
    let (_, missed) = h.catch_up(n2, b.id, claude, &[], &[fix_it]).await;
    let ctx = missed.unwrap();
    assert!(
        ctx.contains("The bug is in parser.rs") && ctx.contains("to the machine server"),
        "{ctx}"
    );
    assert!(!ctx.contains("Fix it"), "{ctx}");
    // An agent that has been given the message knows it all.
    let told = h.catch_up(n2, b.id, claude, &[fix_it], &[]).await;
    assert_eq!(told, (1, None));
    // Only the node that has the chat may ask.
    let req = DaemonRequest::CatchUp {
        block_id: b.id,
        harness: claude,
        known: vec![],
        next: vec![],
    };
    assert!(h.sched.on_request(n1, req).await.is_err());
    h.status(n2, b.id, BlockStatus::Completed).await;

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
        options: vec![approval("allow", ApprovalKind::AllowOnce)],
    };
    h.sched.append_event(b.id, ask).await.unwrap();
    h.mock.take();

    let moved = h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    assert_eq!(
        (moved.status, moved.target_node_id),
        (BlockStatus::Running, Some(n2))
    );
    let (node, spec) = h.mock.starts().pop().unwrap();
    assert_eq!((node, spec.prompts.len()), (n2, 0));
    assert!(spec.turn.is_some(), "it goes on with that");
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
        sandbox_backend_id: None,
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
    h.sched
        .prompt(b.id, "go".into(), vec![], None)
        .await
        .unwrap();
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
        sandbox_backend_id: None,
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
    assert_eq!(b.effort, Effort::DEFAULT);
    h.mock.take();
    // Also while the agent works; the node hears about it right away.
    let path = format!("/blocks/{}", b.id);
    let (st, r) = srv.patch(&path, json!({"effort": "xhigh"})).await;
    assert_eq!((st, r["effort"].as_str()), (200, Some("xhigh")));
    assert!(h.mock.take().iter().any(|(_, r)| matches!(
        r,
        HubRequest::ConfigureBlock {
            effort: Effort::Xhigh,
            ..
        }
    )));
    let (_, r) = srv.patch(&path, json!({"title": "x"})).await;
    assert_eq!(r["effort"], "xhigh", "unchanged when not mentioned");
    let (_, r) = srv.patch(&path, json!({"effort": null})).await;
    assert_eq!(r["effort"], "xhigh", "effort cannot be cleared to null");
    let (_, r) = srv.patch(&path, json!({"effort": "max"})).await;
    assert_eq!(r["effort"], "max");
    let (_, r) = srv.patch(&path, json!({"harness": "codex"})).await;
    assert_eq!(
        r["effort"], "xhigh",
        "switching harness clamps effort to nearest supported step"
    );
    let (st, _) = srv
        .post(
            &format!("{path}/actions"),
            json!({"action": "move", "branch": null, "new_from": null, "with_changes": false, "node_id": null}),
        )
        .await;
    assert_eq!(st, 400, "a move to nowhere");
}

#[tokio::test]
async fn model_and_tool_toggles_over_the_api() {
    let h = harness().await;
    let srv = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let (st, created) = srv
        .post(
            &format!("/projects/{p}/blocks"),
            json!({
                "title": "Check options",
                "branch": "main",
                "parent_branch": null,
                "harness": "claude_code",
                "permission_mode": null,
                "model": " claude-opus-4-6 ",
                "effort": null,
                "use_browser": false,
                "desktop_mode": "off",
                "target_node_id": n,
                "prompt": "hi",
                "depends_on": []
            }),
        )
        .await;
    assert_eq!(st, 200, "{created}");
    assert_eq!(created["model"], "claude-opus-4-6");
    assert_eq!(created["use_browser"], false);
    assert_eq!(created["desktop_mode"], "off");
    h.mock.take();

    let path = format!("/blocks/{}", created["id"].as_str().unwrap());
    let (st, r) = srv
        .patch(
            &path,
            json!({"model": "claude-sonnet-4-6", "use_browser": true, "desktop_mode": "isolated"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["model"], "claude-sonnet-4-6");
    assert_eq!(r["use_browser"], true);
    assert_eq!(r["desktop_mode"], "isolated");
    assert!(h.mock.take().iter().any(|(_, r)| matches!(
        r,
        HubRequest::ConfigureBlock {
            model: Some(m),
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Isolated,
            ..
        } if m == "claude-sonnet-4-6"
    )));

    // Switching agents clears the previous agent's model unless a new one is given.
    let (st, r) = srv.patch(&path, json!({"harness": "codex"})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["harness"], "codex");
    assert_eq!(r["model"], Value::Null);

    // Explicitly resetting to null returns to default; invalid control chars are refused.
    let (st, r) = srv.patch(&path, json!({"model": "gpt-5.4"})).await;
    assert_eq!((st, r["model"].as_str()), (200, Some("gpt-5.4")));
    let (st, r) = srv.patch(&path, json!({"model": null})).await;
    assert_eq!((st, &r["model"]), (200, &Value::Null));
    let (st, _) = srv.patch(&path, json!({"model": "bad\nname"})).await;
    assert_eq!(st, 400);

    // Pinning and unpinning persists pinned_at without disturbing updated_at.
    assert_eq!(r["pinned_at"], Value::Null);
    let updated_before = r["updated_at"].as_i64().unwrap();
    let (st, pinned) = srv.patch(&path, json!({"pinned": true})).await;
    assert_eq!(st, 200, "{pinned}");
    let pinned_at = pinned["pinned_at"]
        .as_i64()
        .expect("pinned_at set when pinned");
    assert_eq!(pinned["updated_at"].as_i64(), Some(updated_before));
    // Re-pinning keeps the original pinned_at timestamp.
    let (st, again) = srv.patch(&path, json!({"pinned": true})).await;
    assert_eq!(st, 200);
    assert_eq!(again["pinned_at"].as_i64(), Some(pinned_at));
    // Persisted in detail endpoint.
    let (st, detail) = srv.get(&path).await;
    assert_eq!(st, 200);
    assert_eq!(detail["block"]["pinned_at"].as_i64(), Some(pinned_at));
    // Unpinning clears pinned_at without disturbing updated_at.
    let (st, unpinned) = srv.patch(&path, json!({"pinned": false})).await;
    assert_eq!(st, 200, "{unpinned}");
    assert_eq!(unpinned["pinned_at"], Value::Null);
    assert_eq!(unpinned["updated_at"].as_i64(), Some(updated_before));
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
    let chunk = |id: &str, part, at, text: &str| DaemonEvent::Live {
        chunk: LiveChunk {
            block_id: b.id,
            id: id.into(),
            part,
            at,
            text: text.into(),
            subagent: None,
        },
        turn: None,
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
        sent += usize::from(matches!(e.event(), Some(ServerEvent::Live { .. })));
    }
    assert_eq!(sent, 5);
    let live = srv.get(&format!("/blocks/{}", b.id)).await.1["live"].clone();
    assert_eq!(
        live,
        json!([{"id": msg, "part": "text", "text": "Zażółć 👍!", "subagent": null},
               {"id": "t1", "part": "tool_output", "text": "ok", "subagent": null}])
    );
    let turn = h.turn(b.id).await;

    let event = |id, payload: SessionPayload| {
        DaemonEvent::SessionEvent(Json(SessionEvent {
            id,
            block_id: b.id,
            seq: 1,
            event_type: payload.event_type(),
            payload,
            turn,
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
    // The laptop hands feat/x over first (`FlushAndRelease`), then the server starts.
    h.until_status(there.id, BlockStatus::Running).await;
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

async fn ask_open(
    h: &H,
    node: NodeId,
    id: BlockId,
    branch: &str,
    new_from: Option<&str>,
) -> RpcResult<turnout_protocol::rpc::StartBlockSpec> {
    let req = DaemonRequest::OpenBranch {
        block_id: id,
        branch: branch.into(),
        new_from: new_from.map(str::to_owned),
    };
    match h.sched.on_request(node, req).await? {
        HubResponse::Switched(s) => Ok(s),
        r => panic!("{r:?}"),
    }
}

async fn closed(h: &H, node: NodeId, id: BlockId, branch: &str) {
    let closed = DaemonEvent::BranchClosed {
        block_id: id,
        branch: branch.into(),
    };
    h.sched.on_event(node, closed).await;
}

#[tokio::test]
async fn agent_opens_another_branch_and_stays_on_its_own() {
    let h = harness().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, tip) = repo_project(&h).await;
    let b = h.new_block(p, "feat/x", Some(n1)).await;
    h.mock.take();

    let spec = ask_open(&h, n1, b.id, "main", None).await.unwrap();
    assert_eq!(spec.block.branch, "main", "which folder to set up");
    assert_eq!(h.block(b.id).await.branch, "feat/x");
    let main = h.lease(p, "main").await;
    assert_eq!((main.holder_node_id, main.active_count), (Some(n1), 1));
    assert_eq!(h.lease(p, "feat/x").await.active_count, 1);
    // Asking twice is harmless.
    ask_open(&h, n1, b.id, "main", None).await.unwrap();
    assert_eq!(h.lease(p, "main").await.active_count, 1);
    assert!(ask_open(&h, n1, b.id, "feat/x", None).await.is_err());
    assert!(ask_open(&h, n2, b.id, "other", None).await.is_err());

    // Nobody else gets in, also not on the same node, and the Hub doesn't merge there.
    let here = h.new_block(p, "main", Some(n1)).await;
    let there = h.new_block(p, "main", Some(n2)).await;
    for id in [here.id, there.id] {
        assert_eq!(h.block(id).await.status, BlockStatus::QueuedForLease);
    }
    let y = h.new_block(p, "feat/y", Some(n1)).await;
    let e = ask_switch(&h, n1, y.id, "main", None).await.unwrap_err();
    assert!(e.message.contains(&b.title), "{}", e.message);

    // Only its own node can close it, and then the first in the queue starts.
    closed(&h, n2, b.id, "main").await;
    assert_eq!(h.block(here.id).await.status, BlockStatus::QueuedForLease);
    closed(&h, n1, b.id, "main").await;
    assert_eq!(h.block(here.id).await.status, BlockStatus::Running);
    assert_eq!(h.block(there.id).await.status, BlockStatus::QueuedForLease);

    // Somebody works there: it waits until they are done.
    let (sched, first, turn) = (h.sched.clone(), here.id, h.turn(here.id).await);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let done = DaemonEvent::BlockStatus {
            block_id: first,
            status: BlockStatus::Completed,
            detail: None,
            turn,
        };
        sched.on_event(n1, done).await;
    });
    h.sched.cancel(there.id).await.unwrap();
    ask_open(&h, n1, b.id, "main", None).await.unwrap();
    assert_eq!(h.block(here.id).await.status, BlockStatus::Completed);

    // A new branch, next to the first one.
    ask_open(&h, n1, b.id, "feat/new", Some("main"))
        .await
        .unwrap();
    assert_eq!(h.state.repos.tip(p, "feat/new").await.unwrap(), Some(tip));

    // Going there for good: the lock becomes the chat's own place.
    let spec = ask_switch(&h, n1, b.id, "main", None).await.unwrap();
    assert_eq!(spec.open_branches, ["feat/new"]);
    assert_eq!(h.lease(p, "main").await.active_count, 1);
    // Its turn may end with a merge unfinished, so only a chat that stops lets go of it.
    h.status(n1, b.id, BlockStatus::Completed).await;
    assert_eq!(h.lease(p, "main").await.active_count, 0);
    assert_eq!(h.lease(p, "feat/new").await.active_count, 1);
    let c = h.new_block(p, "feat/z", Some(n1)).await;
    ask_open(&h, n1, c.id, "main", None).await.unwrap();
    h.status(n1, c.id, BlockStatus::Failed).await;
    assert_eq!(h.lease(p, "main").await.active_count, 0);
}

#[tokio::test]
async fn the_hub_does_not_merge_into_an_open_branch_until_it_is_unlocked() {
    let h = harness().await;
    let srv = h.serve().await;
    let n1 = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let b = h.new_block(p, "feat/x", Some(n1)).await;
    ask_open(&h, n1, b.id, "main", None).await.unwrap();
    ask_open(&h, n1, b.id, "feat/y", Some("main"))
        .await
        .unwrap();
    closed(&h, n1, b.id, "feat/y").await;
    let r = compare(&srv, p, "feat/y", "main").await;
    assert!(r.to_string().contains(&b.title), "{r}");

    // The way out for the user if a chat never lets go.
    let (st, l) = srv
        .post(
            &format!("/projects/{p}/leases/force-unlock"),
            json!({"branch": "main", "grant_to": null}),
        )
        .await;
    assert_eq!((st, &l["active_count"]), (200, &json!(0)), "{l}");
    let r = compare(&srv, p, "feat/y", "main").await;
    assert!(!r.to_string().contains(&b.title), "{r}");
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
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

// ---------------------------------------------------------------------------
// Editing a branch by hand
// ---------------------------------------------------------------------------

/// The Code page's editor on a branch.
struct Editor<'a> {
    s: &'a Srv,
    p: ProjectId,
    branch: &'a str,
}

impl Editor<'_> {
    async fn try_open(&self) -> (u16, Value) {
        let url = format!("/projects/{}/code/edit", self.p);
        self.s.post(&url, json!({"branch": self.branch})).await
    }
    async fn open(&self) -> String {
        let (st, v) = self.try_open().await;
        assert_eq!(st, 200, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }
    async fn save(&self, id: &str, edits: Value) -> (u16, Value) {
        let url = format!("/projects/{}/code/edit/{id}", self.p);
        self.s.post(&url, json!({ "edits": edits })).await
    }
    async fn saved(&self, id: &str, edits: Value) -> Value {
        let (st, v) = self.save(id, edits).await;
        assert_eq!((st, &v["stale"]), (200, &json!([])), "{v}");
        v
    }
    async fn close(&self, id: &str) {
        let url = format!("/projects/{}/code/edit/{id}", self.p);
        assert_eq!(self.s.delete(&url).await.0, 204);
    }
    async fn commit(&self, message: &str) -> (u16, Value) {
        let url = format!("/projects/{}/code/commit", self.p);
        let req = json!({"branch": self.branch, "message": message});
        self.s.post(&url, req).await
    }
    async fn tree(&self) -> Value {
        let url = format!("/projects/{}/code/files?branch={}", self.p, self.branch);
        let (st, v) = self.s.get(&url).await;
        assert_eq!(st, 200, "{v}");
        v
    }
    async fn file(&self, path: &str) -> Value {
        let (p, b) = (self.p, self.branch);
        let url = format!("/projects/{p}/code/file?branch={b}&path={path}");
        self.s.get(&url).await.1
    }
    /// An edit that starts from what the editor sees now.
    async fn write(&self, path: &str, text: &str) -> Value {
        let base = self.file(path).await["hash"].clone();
        json!({"op": "write", "path": path, "text": text, "base": base})
    }
}

#[tokio::test]
async fn editing_holds_the_branch_like_a_chat() {
    let h = harness().await;
    let s = h.serve().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let ed = Editor {
        s: &s,
        p,
        branch: "feat/x",
    };

    // Allowed while a chat works or waits for approval on the branch's online holder node.
    let chat = h.new_block(p, "feat/x", Some(n1)).await;
    let t = ed.tree().await;
    assert_eq!(t["locked"], Value::Null, "{t}");
    let (st, s1) = ed.try_open().await;
    assert_eq!(st, 200, "{s1}");
    ed.close(s1["id"].as_str().unwrap()).await;
    h.status(n1, chat.id, BlockStatus::NeedsApproval).await;
    let t = ed.tree().await;
    assert_eq!(t["locked"], Value::Null, "{t}");
    let (st, s2) = ed.try_open().await;
    assert_eq!(st, 200, "{s2}");
    ed.close(s2["id"].as_str().unwrap()).await;
    h.status(n1, chat.id, BlockStatus::Running).await;
    h.status(n1, chat.id, BlockStatus::Completed).await;
    // Still refused while a chat on another branch has it open (cross-branch lock).
    let other = h.new_block(p, "main", Some(n1)).await;
    ask_open(&h, n1, other.id, "feat/x", None).await.unwrap();
    let (st, e) = ed.try_open().await;
    assert_eq!(st, 409);
    assert!(e["message"].as_str().unwrap().contains("is using feat/x"));
    closed(&h, n1, other.id, "feat/x").await;
    h.mock.take();

    let id = ed.open().await;
    assert!(
        matches!(&h.mock.take()[..], [(n, HubRequest::EditBranch { edits, .. })]
            if *n == n1 && edits.0.is_empty()),
        "the node brings its folder up to date"
    );
    assert_eq!(h.lease(p, "feat/x").await.active_count, 1);
    let t = ed.tree().await;
    assert_eq!(t["editing"]["id"], id.as_str());
    assert_eq!(t["editing"]["node_name"], "laptop");
    assert_eq!(t["locked"], Value::Null);
    let (_, main) = s
        .get(&format!("/projects/{p}/code/files?branch=main"))
        .await;
    assert_eq!(main["editing"], Value::Null);
    assert_eq!(ed.open().await, id, "another window");

    // Same-node chat starts immediately alongside the editor; another node waits.
    let here = h.new_block(p, "feat/x", Some(n1)).await;
    let there = h.new_block(p, "feat/x", Some(n2)).await;
    assert_eq!(h.block(here.id).await.status, BlockStatus::Running);
    assert_eq!(h.block(there.id).await.status, BlockStatus::QueuedForLease);
    let e = ask_switch(&h, n1, other.id, "feat/x", None)
        .await
        .unwrap_err();
    assert!(e.message.contains("editing feat/x"), "{}", e.message);
    for (head, base) in [("feat/x", "main"), ("main", "feat/x")] {
        h.status(n1, other.id, BlockStatus::Completed).await;
        let c = compare(&s, p, head, base).await;
        let why = c["blocked"].as_str().unwrap();
        assert!(why.contains("You are editing feat/x") || why.contains("working on feat/x"));
        let req = json!({"heads": [head], "base": base});
        let (st, _) = s.post(&format!("/projects/{p}/branches/merge"), req).await;
        assert_eq!(st, 409);
    }
    // Once the same-node chat finishes, the edit session alone still holds the branch on n1:
    // another node still waits and moving a chat doesn't flush n1 yet.
    h.status(n1, here.id, BlockStatus::Completed).await;
    assert_eq!(h.block(there.id).await.status, BlockStatus::QueuedForLease);
    h.mock.take();
    h.sched.move_chat(chat.id, to_node(n2)).await.unwrap();
    assert!(
        !h.mock
            .take()
            .iter()
            .any(|(_, r)| matches!(r, HubRequest::FlushAndRelease { .. }))
    );
    assert_eq!(h.lease(p, "feat/x").await.holder_node_id, Some(n1));

    // The answer of the node is the answer, except for files nobody asked about.
    let w = json!([{"op": "write", "path": "a", "text": "x", "base": null}]);
    let v = ed.saved(&id, w.clone()).await;
    assert_eq!(
        v["saved"][0]["hash"],
        turnout_cas::hash_bytes(b"x").as_str()
    );
    let stale = Ok(vec!["a".into(), "../b".into()]);
    *h.mock.on_edit.lock().unwrap() = Some(stale);
    let (_, v) = ed.save(&id, w.clone()).await;
    assert_eq!(v, json!({"saved": [], "stale": ["a"]}));
    let bad = json!([{"op": "delete", "path": "../x"}]);
    assert_eq!(ed.save(&id, bad).await.0, 400);

    // Done: whoever waited on the other node starts.
    ed.close(&id).await;
    h.until_status(there.id, BlockStatus::Running).await;
    assert_eq!(ed.save(&id, w).await.0, 404);
    ed.close(&id).await;
}

#[tokio::test]
async fn editing_ends_when_the_editor_is_gone() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let ed = Editor {
        s: &s,
        p,
        branch: "feat/x",
    };
    let long_ago = async |id: &str| {
        db::edits::touch(&h.state.db, id, now_ms() - 61_000)
            .await
            .unwrap();
    };
    let id = ed.open().await;
    let chat = h.new_block(p, "feat/x", Some(n)).await;
    long_ago(&id).await;
    ed.saved(&id, json!([])).await; // still there
    h.sched.tick().await.unwrap();
    assert_eq!(h.block(chat.id).await.status, BlockStatus::QueuedForLease);
    long_ago(&id).await;
    let mut rx = h.state.events.subscribe();
    h.sched.tick().await.unwrap();
    events_until_changed(&mut rx).await;
    h.until_status(chat.id, BlockStatus::Running).await;
    assert_eq!(ed.save(&id, json!([])).await.0, 404);
    h.status(n, chat.id, BlockStatus::Completed).await;

    // Its node goes away: nothing can be saved, but the session waits for it.
    let id = ed.open().await;
    h.sched.node_disconnected(n).await;
    let w = json!([{"op": "write", "path": "a", "text": "x", "base": null}]);
    let (st, e) = ed.save(&id, w).await;
    assert_eq!(st, 503, "{e}");
    assert_eq!(e["message"], "feat/x is on laptop, which is offline.");
    assert_eq!(ed.save(&id, json!([])).await.0, 200);
    let t = ed.tree().await;
    assert_eq!(t["editing"]["id"], id.as_str());
    assert!(t["locked"].as_str().unwrap().contains("offline"));
    ed.close(&id).await;
    assert_eq!(ed.try_open().await.0, 409);

    // Taking the branch away by force ends it as well.
    let url = format!("/projects/{p}/leases/force-unlock");
    let unlock = json!({"branch": "feat/x"});
    let (st, r) = s.post(&url, unlock.clone()).await;
    assert_eq!(st, 200, "{r}");
    let id = ed.open().await;
    assert_eq!(ed.tree().await["editing"]["node_id"], Value::Null);
    s.post(&url, unlock).await;
    assert_eq!(ed.save(&id, json!([])).await.0, 404);
    assert_eq!(h.lease(p, "feat/x").await.active_count, 0);

    let id = ed.open().await;
    assert_eq!(s.delete(&format!("/projects/{p}")).await.0, 200);
    assert_eq!(ed.save(&id, json!([])).await.0, 404);
}

#[tokio::test]
async fn a_branch_without_a_node_is_edited_on_the_hub() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let files = [
        (".gitignore", ".env\n*.log\n"),
        ("a.txt", "one\n"),
        ("b.txt", "b\n"),
        ("run.sh", "#!/bin/sh\n"),
    ];
    push_commit(&h, p, "main", "main", &files).await;
    let ed = Editor {
        s: &s,
        p,
        branch: "main",
    };
    let snapshot = async || {
        db::leases::latest_snapshot(&h.state.db, p, "main")
            .await
            .unwrap()
    };
    let tip = h.state.repos.tip(p, "main").await.unwrap().unwrap();
    let id = ed.open().await;
    assert_eq!(ed.tree().await["editing"]["node_id"], Value::Null);

    let edits = json!([
        ed.write("a.txt", "two\r\n").await,
        {"op": "write", "path": "src/new.rs", "text": "fn x() {}\n", "base": null},
        {"op": "delete", "path": "b.txt"},
        {"op": "rename", "from": "run.sh", "to": "bin/run.sh"},
    ]);
    let v = ed.saved(&id, edits.clone()).await;
    let a = ed.file("a.txt").await;
    assert_eq!(a["text"], "two\r\n");
    assert_eq!(v["saved"][0], json!({"path": "a.txt", "hash": a["hash"]}));
    let want = [
        "a.txt:modified",
        "b.txt:deleted",
        "bin/run.sh:added",
        "run.sh:deleted",
        "src/new.rs:added",
    ];
    assert_eq!(changed(&ed.tree().await), want);
    let (meta, m) = snapshot().await.unwrap();
    assert_eq!((meta.seq, meta.created_by_node), (1, None));
    assert_eq!((&m.base_commit, &m.branch), (&tip, &"main".to_string()));
    assert_eq!(h.lease(p, "main").await.latest_seq, 1);

    // Once more: `b.txt` is gone already, so nothing happens at all.
    let (_, v) = ed.save(&id, edits).await;
    assert_eq!(v, json!({"saved": [], "stale": ["b.txt", "run.sh"]}));
    let stale = json!([
        {"op": "write", "path": "x", "text": "", "base": null},
        {"op": "write", "path": "a.txt", "text": "mine", "base": m.files["src/new.rs"]},
        {"op": "write", "path": ".gitignore", "text": "mine", "base": null},
        {"op": "write", "path": "b.txt", "text": "mine", "base": m.files["src/new.rs"]},
    ]);
    let (_, v) = ed.save(&id, stale).await;
    assert_eq!(v["stale"], json!(["a.txt", ".gitignore", "b.txt"]));
    for bad in [
        json!({"op": "write", "path": "a.txt/x", "text": "", "base": null}),
        json!({"op": "write", "path": "src", "text": "", "base": null}),
        json!({"op": "write", "path": ".env", "text": "SECRET", "base": null}),
        json!({"op": "write", "path": "src/x.log", "text": "", "base": null}),
        json!({"op": "rename", "from": "a.txt", "to": "src/a.log"}),
        json!({"op": "rename", "from": "a.txt", "to": "src/new.rs"}),
        json!({"op": "rename", "from": "a.txt", "to": "src"}),
    ] {
        let (st, e) = ed.save(&id, json!([bad])).await;
        assert_eq!(st, 409, "{bad}: {e}");
    }
    assert_eq!(snapshot().await.unwrap().0.seq, 1, "nothing was saved");

    // A folder, and changes that take earlier ones back.
    let edits = json!([
        {"op": "rename", "from": "src", "to": "lib/deep"},
        {"op": "rename", "from": "bin/run.sh", "to": "run.sh"},
        ed.write("a.txt", "one\n").await,
        {"op": "write", "path": "b.txt", "text": "b\n", "base": null},
    ]);
    ed.saved(&id, edits).await;
    assert_eq!(changed(&ed.tree().await), ["lib/deep/new.rs:added"]);
    let m = snapshot().await.unwrap().1;
    assert_eq!(m.files.len(), 1);
    assert!(m.deleted.is_empty());
    ed.saved(&id, json!([{"op": "delete", "path": "lib"}]))
        .await;
    let m = snapshot().await.unwrap().1;
    assert!(m.files.is_empty() && m.deleted.is_empty(), "{m:?}");
    assert_eq!(ed.tree().await["uncommitted"], Value::Null);

    // The node that gets the branch next is told, also that nothing is left.
    let n = h.runner("laptop").await;
    let chat = h.new_block(p, "main", Some(n)).await;
    h.mock.take();
    ed.close(&id).await;
    let spec = h.next_start().await;
    assert_eq!(spec.block.id, chat.id);
    assert_eq!(spec.restore_snapshot, Some(m));
}

#[tokio::test]
async fn hub_edits_win_over_a_node_that_was_out_of_reach() {
    let c = Code::new(&[("a.txt", "one\n"), (".gitignore", ".env\n")]).await;
    let (h, p) = (&c.h, c.p);
    let ed = Editor {
        s: &c.s,
        p,
        branch: "main",
    };
    let tip = c.tip("main").await;
    let m = c
        .manifest(
            &tip,
            &[("a.txt", b"laptop\n"), ("new.txt", b"new\n")],
            &[],
            &[(".env", b"SECRET=1")],
        )
        .await;
    h.sched.commit_cas(c.node, p, c.epoch, m).await.unwrap();

    // Its folder was deleted there: what the Hub knows is all there is.
    *h.mock.on_edit.lock().unwrap() = Some(Err(rpc_error_codes::NOT_FOUND));
    let id = ed.open().await;
    let lease = h.lease(p, "main").await;
    assert_eq!((lease.holder_node_id, lease.active_count), (None, 1));
    assert!(lease.lease_epoch > c.epoch);
    assert_eq!(c.text("a.txt").await, "laptop\n");
    ed.saved(&id, json!([ed.write("a.txt", "hub\n").await]))
        .await;
    let (st, e) = ed
        .save(&id, json!([{"op": "delete", "path": ".env"}]))
        .await;
    assert_eq!(st, 409, "{e}");
    assert_eq!(
        c.changes().await.0,
        [".env:env", "a.txt:modified", "new.txt:added"]
    );

    // The node still thinks the branch is its own.
    let late = c.manifest(&tip, &[("a.txt", b"late\n")], &[], &[]).await;
    let e = h.sched.commit_cas(c.node, p, c.epoch, late.clone()).await;
    assert_eq!(e.unwrap_err().code, rpc_error_codes::STALE_EPOCH);
    let req = DaemonRequest::ReconcileOffline {
        project_id: p,
        branch: "main".into(),
        base_epoch: c.epoch,
        base_seq: 1,
        head_commit: tip,
        manifest: Some(late),
    };
    let res = h.sched.on_request(c.node, req).await.unwrap();
    assert!(matches!(
        res,
        HubResponse::Reconciled(ReconcileOutcome::Quarantined { .. })
    ));
    assert_eq!(c.text("a.txt").await, "hub\n");

    // It gets the branch again, and with it what was written meanwhile.
    ed.close(&id).await;
    h.mock.take();
    h.new_block(p, "main", Some(c.node)).await;
    let spec = h.mock.starts().remove(0).1;
    let m = spec.restore_snapshot.unwrap();
    assert_eq!(m.files.keys().collect::<Vec<_>>(), ["a.txt", "new.txt"]);
    assert_eq!(m.files["a.txt"], turnout_cas::hash_bytes(b"hub\n"));
    assert!(m.env_files.contains_key(".env"));
    assert_eq!(spec.lease_epoch, h.lease(p, "main").await.lease_epoch);
}

#[tokio::test]
async fn committing_by_hand() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    push_commit(
        &h,
        p,
        "main",
        "main",
        &[("a.txt", "one\n"), ("run.sh", "#!/bin/sh\n")],
    )
    .await;
    push_commit(&h, p, "feat", "main", &[("f.txt", "f\n")]).await;
    let bare = h.state.repos.bare_path(p);
    for (k, v) in [("user.name", "Ada"), ("user.email", "ada@example.com")] {
        git(&bare, &["config", k, v]).await;
    }
    // Make it executable, which snapshots can't express.
    let scratch = tempfile::tempdir().unwrap();
    git(
        scratch.path(),
        &["clone", "-q", bare.to_str().unwrap(), "wt"],
    )
    .await;
    let wt = scratch.path().join("wt");
    git(&wt, &["checkout", "-q", "feat"]).await;
    git(&wt, &["update-index", "--chmod=+x", "run.sh"]).await;
    git(&wt, &["commit", "-qm", "x"]).await;
    git(&wt, &["push", "-q", "origin", "feat"]).await;

    let ed = Editor {
        s: &s,
        p,
        branch: "feat",
    };
    assert_eq!(ed.commit("nothing").await.0, 409);
    assert_eq!(ed.commit("  ").await.0, 400);
    let id = ed.open().await;
    let edits = json!([
        ed.write("a.txt", "two\n").await,
        {"op": "rename", "from": "run.sh", "to": "bin/run"},
    ]);
    ed.saved(&id, edits).await;
    let (st, c) = ed.commit("Say two\n\nBecause.").await;
    assert_eq!((st, &c["outcome"]), (200, &json!("committed")), "{c}");
    let c = &c["commit"];
    assert_eq!(
        (&c["subject"], &c["body"]),
        (&json!("Say two"), &json!("Because."))
    );
    assert_eq!(
        (&c["author"], &c["on_origin"]),
        (&json!("Ada"), &json!(false))
    );
    assert_eq!(git(&bare, &["show", "feat:a.txt"]).await.trim(), "two");
    let ls = git(&bare, &["ls-tree", "-r", "feat"]).await;
    assert!(ls.contains("100755") && ls.contains("bin/run"), "{ls}");
    let t = ed.tree().await;
    assert_eq!(t["uncommitted"], Value::Null);
    assert_eq!(t["commit"]["sha"], c["sha"]);
    assert_eq!(t["editing"]["id"], id.as_str(), "goes on");

    // Merging takes along what is uncommitted on a branch without a node.
    ed.saved(&id, json!([ed.write("a.txt", "three\n").await]))
        .await;
    ed.close(&id).await;
    let req = json!({"heads": ["feat"], "base": "main"});
    let (st, r) = s.post(&format!("/projects/{p}/branches/merge"), req).await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await.trim(), "three");
    assert_eq!(h.lease(p, "feat").await.active_count, 0);

    // A chat works there: the commit waits for the end of its turn, unless the user cancels it.
    let n = h.runner("laptop").await;
    let chat = h.new_block(p, "feat", Some(n)).await;
    let pending = async || {
        let g = h.graph(&s, p).await;
        let lanes = g["lanes"].as_array().unwrap().clone();
        let feat = lanes.into_iter().find(|l| l["branch"] == "feat").unwrap();
        feat["pending_commit"]["message"].clone()
    };
    let (st, q) = ed.commit("Not this").await;
    assert_eq!((st, &q["outcome"]), (200, &json!("queued")), "{q}");
    assert_eq!(pending().await, json!("Not this"));
    let (st, _) = s
        .delete(&format!("/projects/{p}/code/commit?branch=feat"))
        .await;
    assert_eq!(st, 204);
    assert_eq!(pending().await, Value::Null);
    let (st, q) = ed.commit("After the turn").await;
    assert_eq!(
        (st, &q["pending"]["message"]),
        (200, &json!("After the turn"))
    );
    h.sched.schedule().await.unwrap();
    h.mock.take();
    assert_eq!(pending().await, json!("After the turn"), "still working");
    h.status(n, chat.id, BlockStatus::Completed).await;
    let sent = Mutex::new(vec![]);
    h.until("the commit after the turn", async || {
        sent.lock().unwrap().extend(h.mock.take());
        h.lease(p, "feat").await.active_count == 0
            && sent
                .lock()
                .unwrap()
                .iter()
                .any(|(_, r)| matches!(r, HubRequest::CommitBranch { .. }))
    })
    .await;
    let commits: Vec<String> = (sent.into_inner().unwrap().into_iter())
        .filter_map(|(_, r)| match r {
            HubRequest::CommitBranch { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(commits, ["After the turn"]);
    assert_eq!(pending().await, Value::Null);

    // Nobody works there: at once, and what counts is what arrives here.
    let (st, e) = ed.commit("Mine").await;
    assert_eq!(st, 409, "{e}");
    assert!(e["message"].as_str().unwrap().contains("nothing to commit"));
    assert!(matches!(&h.mock.take()[..],
        [(_, HubRequest::CommitBranch { branch, message, .. })]
            if branch == "feat" && message == "Mine"));
    assert_eq!(h.lease(p, "feat").await.active_count, 0, "let go again");
}

#[tokio::test]
async fn suggesting_a_commit_message() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    push_commit(&h, p, "feat", "main", &[("f.txt", "f\n")]).await;
    let ed = Editor {
        s: &s,
        p,
        branch: "feat",
    };
    let id = ed.open().await;
    ed.saved(&id, json!([ed.write("a.txt", "two\n").await]))
        .await;
    ed.close(&id).await;
    let url = format!("/projects/{p}/code/commit/suggest");
    let req = json!({"branch": "feat"});

    // No node has the branch: made from what the Hub has.
    let (st, m) = s.post(&url, req.clone()).await;
    assert_eq!(st, 200, "{m}");
    assert_eq!(
        m,
        json!({"message": "Update a.txt", "agent": null, "groups": []})
    );

    // The node that has it asks the agent of the branch's latest chat.
    let n = h.runner("laptop").await;
    let mut chat = nb(p, "feat", Some(n), vec![]);
    chat.harness = HarnessKind::Codex;
    let chat = h.sched.create_block(chat).await.unwrap();
    h.status(n, chat.id, BlockStatus::Completed).await;
    h.mock.take();
    let (st, m) = s.post(&url, req.clone()).await;
    assert_eq!(st, 200, "{m}");
    assert_eq!(
        m,
        json!({"message": "Written by an agent", "agent": "codex", "groups": []})
    );
    assert!(matches!(&h.mock.take()[..],
        [(to, HubRequest::SuggestCommitMessage { branch, harness: Some(HarnessKind::Codex), .. })]
            if *to == n && branch == "feat"));

    // An agent that node doesn't have: the first one it has.
    let mut chat = nb(p, "feat", Some(n), vec![]);
    chat.harness = HarnessKind::Antigravity;
    h.sched.create_block(chat).await.unwrap();
    h.mock.take();
    let (_, m) = s.post(&url, req.clone()).await;
    assert_eq!(m["agent"], "claude_code");

    // The agent and model chosen in Settings win over the chat's agent.
    let (st, _) = s
        .patch(
            "/settings",
            json!({"helper_agent": {"harness": "claude_code", "model": "haiku", "effort": "medium"}}),
        )
        .await;
    assert_eq!(st, 200);
    h.mock.take();
    s.post(&url, req.clone()).await;
    assert!(matches!(&h.mock.take()[..],
        [(_, HubRequest::SuggestCommitMessage { harness: Some(HarnessKind::ClaudeCode), model: Some(m), effort: Some(Effort::Medium), .. })]
            if m == "haiku"));

    // One the node doesn't have: as if none were chosen, and the model with it.
    s.patch(
        "/settings",
        json!({"helper_agent": {"harness": "grok", "model": "grok-fast", "effort": "low"}}),
    )
    .await;
    h.mock.take();
    s.post(&url, req).await;
    assert!(matches!(
        &h.mock.take()[..],
        [(
            _,
            HubRequest::SuggestCommitMessage {
                harness: Some(HarnessKind::ClaudeCode),
                model: None,
                effort: Some(Effort::Low),
                ..
            }
        )]
    ));
}

// ---------------------------------------------------------------------------
// Deleting branches and folders
// ---------------------------------------------------------------------------

impl MockDispatch {
    fn deletes(&self) -> Vec<(NodeId, turnout_protocol::rpc::DeleteFolder)> {
        self.take()
            .into_iter()
            .filter_map(|(n, r)| match r {
                HubRequest::DeleteFolder(d) => Some((n, d)),
                _ => None,
            })
            .collect()
    }
}

impl H {
    /// A finished chat on `feat/x`, whose folder is on `node`.
    async fn settled_chat(&self, p: ProjectId, node: NodeId) -> Block {
        let b = answered_chat(self, p, node).await;
        self.folder(node, p, "feat/x").await;
        self.status(node, b.id, BlockStatus::Completed).await;
        self.mock.take();
        b
    }

    async fn folder(&self, node: NodeId, p: ProjectId, branch: &str) {
        let w = Workspace {
            node_id: node,
            project_id: p,
            branch: branch.into(),
            path: format!("/code/demo-turnout/{branch}"),
            kind: WorkspaceKind::Worktree,
            updated_at: 0,
        };
        self.sched
            .on_event(node, DaemonEvent::WorkspaceReady(w))
            .await;
    }

    async fn dirty(&self, p: ProjectId, node: NodeId, base: &str, text: &[u8]) -> BlobHash {
        let blob = self.put_blob(text).await;
        let mut m = manifest("feat/x", &[("a.txt", &blob)]);
        m.base_commit = base.into();
        let epoch = self.lease(p, "feat/x").await.lease_epoch;
        self.sched.commit_cas(node, p, epoch, m).await.unwrap();
        blob
    }
}

async fn delete(s: &Srv, p: ProjectId, what: &str, extra: Value) -> Value {
    let mut body = json!({"branches": ["feat/x"], "what": what, "origin": false, "chats": false,
        "force": false});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let (st, r) = s
        .post(&format!("/projects/{p}/branches/delete"), body)
        .await;
    assert_eq!(st, 200, "{r}");
    r
}

async fn usage(s: &Srv, p: ProjectId, branch: &str) -> Value {
    let (st, all) = s.get(&format!("/projects/{p}/branches/usage")).await;
    assert_eq!(st, 200, "{all}");
    let mut all = all.as_array().unwrap().iter();
    all.find(|u| u["branch"] == branch)
        .unwrap_or(&Value::Null)
        .clone()
}

#[tokio::test]
async fn deleting_a_folder_keeps_the_branch_and_its_work() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let b = h.settled_chat(p, n).await;
    h.dirty(p, n, &tip, b"wip").await;

    let u = usage(&s, p, "feat/x").await;
    assert_eq!(u["folders"][0]["bytes"], 4096, "{u}");
    assert_eq!(u["uncommitted_files"], 1);
    assert_eq!(u["blocked"], Value::Null);
    h.mock.take();

    let r = delete(&s, p, "folders", json!({})).await;
    assert_eq!(r["deleted"][0]["freed_bytes"], 4096, "{r}");
    let sent = h.mock.deletes();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.save && !sent[0].1.branch_too && !sent[0].1.force);
    assert_eq!(usage(&s, p, "feat/x").await["folders"], json!([]));
    assert_eq!(h.lease(p, "feat/x").await.holder_node_id, None);

    // The work belongs to this commit, so origin must not move the branch away.
    assert_eq!(
        db::leases::parked_branches(&h.state.db, p).await.unwrap(),
        ["feat/x"]
    );

    // The same node starts from what the Hub has.
    h.mock.take();
    h.sched
        .prompt(b.id, "go on".into(), vec![], None)
        .await
        .unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    let restored = starts[0].1.restore_snapshot.as_ref().unwrap();
    assert!(restored.files.contains_key("a.txt"));
}

#[tokio::test]
async fn deletions_are_refused_for_a_reason() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let b = answered_chat(&h, p, n).await;
    h.folder(n, p, "feat/x").await;
    let refused = |r: &Value| {
        assert_eq!(r["deleted"], json!([]), "{r}");
        let r = &r["refused"][0];
        (
            r["reason"].as_str().unwrap().to_owned(),
            r["can_force"].as_bool().unwrap(),
        )
    };

    // Working.
    for what in ["folders", "branch"] {
        let (why, can) = refused(&delete(&s, p, what, json!({"force": true})).await);
        assert!(why.contains("is working on it") && !can, "{why}");
    }
    assert!(
        usage(&s, p, "feat/x").await["blocked"]
            .as_str()
            .unwrap()
            .contains("is working")
    );
    h.status(n, b.id, BlockStatus::Completed).await;

    let main = json!({"branches": ["main"], "force": true});
    let (why, can) = refused(&delete(&s, p, "branch", main).await);
    assert!(why.contains("default") && !can);
    let nothing = json!({"branches": ["feat/none"]});
    let (why, can) = refused(&delete(&s, p, "branch", nothing).await);
    assert!(why.contains("no such") && !can, "{why}");

    // Commits and files that are nowhere else.
    push_commit(&h, p, "feat/x", "main", &[("n.txt", "new")]).await;
    let head = h.state.repos.tip(p, "feat/x").await.unwrap().unwrap();
    h.dirty(p, n, &head, b"wip").await;
    let u = usage(&s, p, "feat/x").await;
    assert_eq!(u["own_commits"], 1, "{u}");
    assert_eq!(u["chats"], 1);
    h.mock.take();
    let (why, can) = refused(&delete(&s, p, "branch", json!({})).await);
    assert!(why.contains("1 commit is in no other branch"), "{why}");
    assert!(why.contains("1 file not committed") && can, "{why}");
    assert!(h.mock.deletes().is_empty());

    // The node has files that would be lost.
    let why = ".env.secret, which Git ignores".to_owned();
    let kept = Ok(DaemonResponse::FolderKept { why });
    h.mock.on_delete.lock().unwrap().insert(n, kept);
    let (why, can) = refused(&delete(&s, p, "folders", json!({})).await);
    assert!(why.contains("laptop") && why.contains(".env.secret") && can);
    let busy = RpcError {
        code: rpc_error_codes::BUSY.into(),
        message: "a chat is working there".into(),
    };
    h.mock.on_delete.lock().unwrap().insert(n, Err(busy));
    let (_, can) = refused(&delete(&s, p, "folders", json!({})).await);
    assert!(!can);

    // Being merged: not before that is decided.
    h.mock.on_delete.lock().unwrap().clear();
    db::merges::save(
        &h.state.db,
        &db::merges::Reconcile {
            block_id: b.id,
            event_id: None,
            project_id: p,
            branch: "feat/x".into(),
            kind: db::merges::Kind::Merge,
            source: "main".into(),
            theirs: tip,
            paths: vec![],
            message: "Merge main into feat/x".into(),
            approve: false,
            queue: vec![],
            created_at: now_ms(),
        },
    )
    .await
    .unwrap();
    let now = now_ms();
    db::blocks::set_status(&h.state.db, b.id, BlockStatus::NeedsApproval, now)
        .await
        .unwrap();
    let (why, can) = refused(&delete(&s, p, "branch", json!({"force": true})).await);
    assert!(why.contains("being merged") && !can, "{why}");
}

#[tokio::test]
async fn a_branch_being_edited_by_hand_is_not_deleted() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    h.settled_chat(p, n).await;
    let edit = format!("/projects/{p}/code/edit");
    let (st, open) = s.post(&edit, json!({"branch": "feat/x"})).await;
    assert_eq!(st, 200, "{open}");

    let u = usage(&s, p, "feat/x").await;
    assert!(u["blocked"].as_str().unwrap().contains("editing"), "{u}");
    for what in ["folders", "branch"] {
        let r = delete(&s, p, what, json!({"force": true})).await;
        let refused = &r["refused"][0];
        assert!(refused["reason"].as_str().unwrap().contains("editing"));
        assert_eq!(refused["can_force"], false);
    }

    let url = format!("{edit}/{}", open["id"].as_str().unwrap());
    assert_eq!(s.delete(&url).await.0, 204);
    let r = delete(&s, p, "branch", json!({"force": true})).await;
    assert_eq!(r["refused"], json!([]), "{r}");
    // Nor does an editor that is still open somewhere bring it back.
    assert_eq!(s.post(&edit, json!({"branch": "feat/x"})).await.0, 404);
}

#[tokio::test]
async fn a_deleted_branch_is_gone_and_stays_gone() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let project = db::projects::get(&h.state.db, p).await.unwrap().unwrap();
    let b = h.settled_chat(p, n).await;
    push_commit(&h, p, "feat/x", "main", &[("n.txt", "new")]).await;
    let head = h.state.repos.tip(p, "feat/x").await.unwrap().unwrap();
    let blob = h.dirty(p, n, &head, b"wip").await;
    h.sched
        .create_branch(&project, "feat/child", "feat/x")
        .await
        .unwrap();
    let epoch = h.lease(p, "feat/x").await.lease_epoch;

    let r = delete(&s, p, "branch", json!({"force": true})).await;
    assert_eq!(r["refused"], json!([]), "{r}");
    let (to, sent) = h.mock.deletes().remove(0);
    assert!(to == n && sent.branch_too && sent.force && !sent.save);
    assert_eq!(h.state.repos.tip(p, "feat/x").await.unwrap(), None);
    let db = &h.state.db;
    assert!(db::leases::get(db, p, "feat/x").await.unwrap().is_none());
    let child = db::branches::get(db, p, "feat/child").await.unwrap();
    assert_eq!(child.unwrap().parent_branch.as_deref(), Some("main"));

    // Its blob is free, once it is old enough.
    let all = std::slice::from_ref(&blob);
    let hour = std::time::Duration::from_secs(3600);
    assert_eq!(
        turnout_hub::gc::sweep_vault(&h.state, hour).await.unwrap(),
        0
    );
    assert_eq!(h.state.vault.missing(all).await.len(), 0);
    // Not while the branch can be brought back.
    let none = std::time::Duration::ZERO;
    assert_eq!(
        turnout_hub::gc::sweep_vault(&h.state, none).await.unwrap(),
        0
    );
    let points = db::undo::list(db, p, "feat/x").await.unwrap();
    assert_eq!(
        points[0].reason,
        turnout_protocol::model::UndoReason::Deleted
    );
    for u in points {
        db::undo::delete(db, &u.id).await.unwrap();
    }
    assert_eq!(
        turnout_hub::gc::sweep_vault(&h.state, none).await.unwrap(),
        3
    );

    // The chat stays readable, and says why it doesn't go on.
    assert_eq!(h.block(b.id).await.branch, "feat/x");
    let (st, e) = s
        .post(&format!("/blocks/{}/prompt", b.id), json!({"text": "hi"}))
        .await;
    assert_eq!(st, 409, "{e}");
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("feat/x was deleted")
    );
    let story = h.story(b.id).await;
    let said = h.turn(b.id).await.unwrap();
    for err in [
        h.sched.rewind(b.id, back(said, Some("no"))).await.err(),
        h.sched.rebase(b.id).await.err(),
        h.sched.move_chat(b.id, to_node(n)).await.err(),
        h.sched
            .create_block(nb(p, "feat/x", None, vec![]))
            .await
            .err(),
    ] {
        assert!(err.unwrap().to_string().contains("deleted"));
    }
    assert_eq!(h.story(b.id).await, story);
    // A node that missed it is told to let go.
    let blob = h.put_blob(b"late").await;
    let late = manifest("feat/x", &[("a.txt", &blob)]);
    let err = h.sched.commit_cas(n, p, epoch, late).await.unwrap_err();
    assert_eq!(err.code, rpc_error_codes::STALE_EPOCH);
    assert!(db::leases::get(db, p, "feat/x").await.unwrap().is_none());

    // It can go on on another branch.
    let to = MoveChat {
        branch: Some("main".into()),
        ..Default::default()
    };
    h.sched.move_chat(b.id, to).await.unwrap();
    assert_eq!(h.block(b.id).await.branch, "main");

    // A new branch of that name is a new one: the old lease means nothing.
    h.sched
        .create_branch(&project, "feat/x", "main")
        .await
        .unwrap();
    assert!(h.lease(p, "feat/x").await.lease_epoch > epoch);
    h.new_block(p, "feat/x", Some(n)).await;
    // Deleting it again, with its chats.
    let chat = db::blocks::list_for_branch(db, p, "feat/x").await.unwrap()[0].id;
    h.status(n, chat, BlockStatus::Completed).await;
    let mut after = nb(p, "feat/child", None, vec![]);
    after.depends_on = vec![DependsOn {
        block_id: chat,
        require_approval: false,
    }];
    after.submit = false;
    let waits = h.sched.create_block(after).await.unwrap();
    db::blocks::set_status(db, waits.id, BlockStatus::Blocked, 0)
        .await
        .unwrap();
    let mut rx = h.state.events.subscribe();
    let r = delete(&s, p, "branch", json!({"chats": true})).await;
    assert_eq!(r["refused"], json!([]), "{r}");
    assert!(db::blocks::get(db, chat).await.unwrap().is_none());
    // No longer waits for the deleted chat; a scheduler pass may already have started it.
    assert!(matches!(
        h.block(waits.id).await.status,
        BlockStatus::Planned | BlockStatus::Running
    ));
    let told = std::iter::from_fn(|| rx.try_recv().ok()).any(
        |e| matches!(e.event(), Some(ServerEvent::BlockDeleted { block_id }) if *block_id == chat),
    );
    assert!(told);
    assert_eq!(usage(&s, p, "feat/x").await, Value::Null);
}

#[tokio::test]
async fn an_offline_node_deletes_its_folder_when_it_is_back() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let project = db::projects::get(&h.state.db, p).await.unwrap().unwrap();
    h.settled_chat(p, n).await;
    h.sched.node_disconnected(n).await;
    h.mock.take();

    let u = usage(&s, p, "feat/x").await;
    assert_eq!(u["folders"][0]["bytes"], Value::Null);
    let r = delete(&s, p, "branch", json!({})).await;
    let note = r["deleted"][0]["note"].as_str().unwrap();
    assert!(note.contains("laptop is offline"), "{note}");
    assert!(h.mock.deletes().is_empty());
    h.sched.tick().await.unwrap();
    assert!(h.mock.deletes().is_empty());

    // The user made a new one meanwhile. Nothing starts in the old folder.
    h.sched
        .create_branch(&project, "feat/x", "main")
        .await
        .unwrap();
    let b = h.new_block(p, "feat/x", Some(n)).await;

    // It is back, and had nothing that the Hub hasn't seen.
    let online = NodeStatus::Online;
    db::nodes::set_status(&h.state.db, n, online, now_ms())
        .await
        .unwrap();
    let mut m = manifest("feat/x", &[]);
    m.base_commit = tip.clone();
    let r = h
        .sched
        .reconcile_offline(n, p, "feat/x", 1, 0, tip.clone(), Some(m))
        .await
        .unwrap();
    assert_eq!(r, ReconcileOutcome::Merged);

    // Uncommitted work gets a branch of its own.
    let blob = h.put_blob(b"offline").await;
    let m = manifest("feat/x", &[("a.txt", &blob)]);
    let r = h
        .sched
        .reconcile_offline(n, p, "feat/x", 1, 0, tip.clone(), Some(m))
        .await
        .unwrap();
    let ReconcileOutcome::Quarantined {
        branch,
        merge_block_id: None,
    } = r
    else {
        panic!("{r:?}")
    };
    assert_eq!(branch, "feat/x-offline-laptop");
    assert_eq!(h.state.repos.tip(p, &branch).await.unwrap(), Some(tip));
    let (_, kept) = db::leases::latest_snapshot(&h.state.db, p, &branch)
        .await
        .unwrap()
        .unwrap();
    assert!(kept.files.contains_key("a.txt"));

    h.mock.take();
    h.sched.tick().await.unwrap();
    h.until("the folder is deleted and the chat starts", async || {
        let sent = h.mock.sent.lock().unwrap();
        matches!(sent.last(), Some((_, HubRequest::StartBlock(s))) if s.block.id == b.id)
    })
    .await;
    let sent = h.mock.take();
    let at = |want: fn(&HubRequest) -> bool| sent.iter().position(|(_, r)| want(r)).unwrap();
    let deleted = at(|r| matches!(r, HubRequest::DeleteFolder(d) if d.save && d.branch_too));
    assert!(deleted < at(|r| matches!(r, HubRequest::StartBlock(_))));
    let left = db::deleted::removals(&h.state.db).await.unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn deleting_on_origin_leaves_what_is_checked_out() {
    let h = harness().await;
    let s = h.serve().await;
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("app");
    std::fs::create_dir(&origin).unwrap();
    repo(&origin).await;
    commit(&origin, "a", "1").await;
    git(&origin, &["branch", "feat/x"]).await;
    let p = import(&s, &origin).await;
    git(&origin, &["checkout", "-q", "-b", "wip"]).await;
    let sp = db::projects::get(&h.state.db, p).await.unwrap().unwrap();
    turnout_hub::branches::refresh(&h.state, &sp).await.unwrap();

    // Here only.
    h.state.repos.ensure_local(p, "feat/x").await.unwrap();
    let r = delete(&s, p, "branch", json!({})).await;
    assert_eq!(r["refused"], json!([]), "{r}");
    let note = r["deleted"][0]["note"].as_str().unwrap();
    assert!(note.contains("still on origin"), "{r}");
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat/x")["on_hub"], false);
    assert_eq!(lane(&g, "feat/x")["on_origin"], true);

    // There, too.
    let r = delete(&s, p, "branch", json!({"origin": true})).await;
    assert_eq!(r["deleted"][0]["note"], Value::Null, "{r}");
    assert!(
        git(&origin, &["branch", "--list", "feat/x"])
            .await
            .is_empty()
    );
    assert!(!names(&h.graph(&s, p).await).contains(&"feat/x"));

    let wip = json!({"branches": ["wip"], "origin": true});
    let r = delete(&s, p, "branch", wip).await;
    assert_eq!(r["refused"], json!([]), "{r}");
    let note = r["deleted"][0]["note"].as_str().unwrap();
    assert!(note.contains("checked out"), "{r}");
    assert_eq!(git(&origin, &["branch", "--show-current"]).await, "wip");
}

// ---------------------------------------------------------------------------
// Operations that stopped half-way
// ---------------------------------------------------------------------------

/// `feat`'s folder on a node, where `main` conflicts with it.
struct Folder {
    _dir: tempfile::TempDir,
    wt: std::path::PathBuf,
}

impl Folder {
    async fn new(h: &H, p: ProjectId) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bare = h.state.repos.bare_path(p).display().to_string();
        git(
            dir.path(),
            &["clone", "-q", "-o", "turnout", "-b", "feat", &bare, "wt"],
        )
        .await;
        let wt = dir.path().join("wt");
        Self { _dir: dir, wt }
    }

    /// Stops at conflicts.
    async fn stop(&self, args: &[&str]) {
        let out = tokio::process::Command::new("git")
            .current_dir(&self.wt)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
    }

    async fn manifest(&self, h: &H) -> CasManifest {
        let cfg = Default::default();
        let vault = &h.state.vault;
        turnout_cas::snapshot::snapshot_worktree(&self.wt, vault, "feat", 1, &cfg)
            .await
            .unwrap()
            .manifest
    }

    async fn sync(&self, h: &H, node: NodeId, p: ProjectId) -> CasManifest {
        let m = self.manifest(h).await;
        if let Some(k) = m.unfinished.as_ref().and_then(|u| u.kept.as_ref()) {
            let to = format!("{0}:refs/turnout/unfinished/{0}", k.commit);
            git(&self.wt, &["push", "-q", "turnout", &to]).await;
        }
        let epoch = h.lease(p, "feat").await.lease_epoch;
        h.sched.commit_cas(node, p, epoch, m.clone()).await.unwrap();
        m
    }
}

async fn kept(h: &H, p: ProjectId) -> Vec<String> {
    let refs = h.state.repos.list_refs(p, "refs/turnout/unfinished/");
    refs.await.unwrap().into_keys().collect()
}

#[tokio::test]
async fn an_unfinished_merge_is_shown_kept_and_handed_on() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let b = h.new_block(p, "feat", Some(n1)).await;
    let f = Folder::new(&h, p).await;
    f.stop(&["merge", "turnout/main"]).await;

    // Without the objects it would be worth nothing.
    let epoch = h.lease(p, "feat").await.lease_epoch;
    let m = f.manifest(&h).await;
    let e = h.sched.commit_cas(n1, p, epoch, m).await.unwrap_err();
    assert_eq!(e.code, rpc_error_codes::NOT_FOUND);

    let m = f.sync(&h, n1, p).await;
    h.status(n1, b.id, BlockStatus::Completed).await;
    let commit = m.unfinished.as_ref().unwrap().kept.clone().unwrap().commit;
    assert_eq!(kept(&h, p).await, std::slice::from_ref(&commit));
    let want = json!({"kind": "merge", "theirs": "main", "conflicts": ["a.txt"]});
    let shown = async || {
        let g = h.graph(&s, p).await;
        let (_, t) = s
            .get(&format!("/projects/{p}/code/files?branch=feat"))
            .await;
        let lane = lane(&g, "feat")["dirty"]["unfinished"].clone();
        assert_eq!(lane, t["uncommitted"]["unfinished"]);
        lane
    };
    assert_eq!(shown().await, want);

    // It is not merged anywhere before that is sorted out.
    let c = compare(&s, p, "feat", "main").await;
    assert_eq!(
        c["blocked"],
        "A merge of main is not finished on feat (conflicts in a.txt). Finish or abort it first."
    );

    // Blindly added, but the markers are still in there.
    git(&f.wt, &["add", "a.txt"]).await;
    f.sync(&h, n1, p).await;
    assert_eq!(shown().await, want);

    // `main` moves on: it is still `main` that is being merged.
    push_commit(&h, p, "main", "main", &[("other.txt", "x\n")]).await;
    std::fs::write(f.wt.join("a.txt"), "both\n").unwrap();
    git(&f.wt, &["add", "a.txt"]).await;
    let resolved = f.sync(&h, n1, p).await;
    assert_eq!(
        shown().await,
        json!({"kind": "merge", "theirs": "main", "conflicts": []})
    );
    let now = kept(&h, p).await;
    assert!(now.len() == 1 && now[0] != commit, "only the latest one");
    // All that is missing is the commit, which the node can make.
    assert_eq!(compare(&s, p, "feat", "main").await["blocked"], Value::Null);

    // The next node gets all of it.
    h.sched.move_chat(b.id, to_node(n2)).await.unwrap();
    h.mock.take();
    h.sched
        .prompt(b.id, "Finish it".into(), vec![], None)
        .await
        .unwrap();
    let (node, spec) = h.mock.starts().pop().unwrap();
    let got = spec.restore_snapshot.unwrap();
    assert_eq!(node, n2);
    assert_eq!(got.unfinished, resolved.unfinished);

    // Committed: nothing is left to be kept.
    git(&f.wt, &["commit", "-qm", "merged"]).await;
    git(&f.wt, &["push", "-q", "turnout", "feat"]).await;
    assert_eq!(shown().await, Value::Null);
    f.sync(&h, n2, p).await;
    // Only for going back to "Finish it" with its files.
    let mut remembered = Vec::new();
    for json in db::undo::manifests(&h.state.db).await.unwrap() {
        let m: turnout_protocol::cas::CasManifest = serde_json::from_str(&json).unwrap();
        remembered.extend(m.unfinished.and_then(|u| u.kept).map(|k| k.commit));
    }
    assert_eq!(kept(&h, p).await, remembered);
    db::undo::forget_messages_before(&h.state.db, i64::MAX)
        .await
        .unwrap();
    f.sync(&h, n2, p).await;
    assert!(kept(&h, p).await.is_empty());
}

#[tokio::test]
async fn a_rebase_stays_where_it_is() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let b = h.new_block(p, "feat", Some(n1)).await;
    let f = Folder::new(&h, p).await;
    f.stop(&["rebase", "turnout/main"]).await;
    f.sync(&h, n1, p).await;
    h.status(n1, b.id, BlockStatus::Completed).await;
    h.mock.rebasing.lock().unwrap().insert(n1);
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "feat")["dirty"]["unfinished"]["kind"], "rebase");

    let refused = async |e: turnout_hub::error::ApiErr| {
        let e = e.to_string();
        assert!(e.contains("a rebase is not finished on"), "{e}");
        assert_eq!(h.lease(p, "feat").await.holder_node_id, Some(n1));
    };
    refused(h.sched.move_chat(b.id, to_node(n2)).await.unwrap_err()).await;
    let copy = MoveChat {
        branch: Some("copy".into()),
        new_from: Some("feat".into()),
        with_changes: true,
        node_id: None,
        sandbox_backend_id: None,
    };
    refused(h.sched.move_chat(b.id, copy).await.unwrap_err()).await;

    let merge = json!({"heads": ["feat"], "base": "main"});
    let url = format!("/projects/{p}/branches/merge");
    let (st, e) = s.post(&url, merge.clone()).await;
    assert_eq!(
        (st, &e["message"]),
        (409, &json!("A rebase is not finished on it."))
    );

    // Somebody else wants the branch on another node, whether this one can be asked or not.
    for online in [true, false] {
        if !online {
            h.sched.node_disconnected(n1).await;
        }
        let other = h.new_block(p, "feat", Some(n2)).await;
        h.until_status(other.id, BlockStatus::Failed).await;
        assert!(
            note(&h, other.id)
                .await
                .contains("a rebase is not finished")
        );
        assert_eq!(h.lease(p, "feat").await.holder_node_id, Some(n1));
    }
    assert!(h.mock.starts().iter().all(|(n, _)| *n == n1));
    let (st, e) = s.post(&url, merge).await;
    assert!(
        st == 409 && e["message"].as_str().unwrap().contains("A rebase is not"),
        "{e}"
    );
}

/// No node has the branch: the Hub does all of it.
#[tokio::test]
async fn a_merge_can_be_finished_without_a_node() {
    let h = harness().await;
    let s = h.serve().await;
    let p = conflicting(&h, &s).await;
    let n = h.runner("laptop").await;
    let b = h.new_block(p, "feat", Some(n)).await;
    let f = Folder::new(&h, p).await;
    f.stop(&["merge", "turnout/main"]).await;
    std::fs::write(f.wt.join("run.sh"), "#!/bin/sh\n").unwrap();
    git(&f.wt, &["add", "run.sh"]).await;
    git(&f.wt, &["update-index", "--chmod=+x", "run.sh"]).await;
    std::os::unix::fs::symlink("run.sh", f.wt.join("link")).unwrap();
    set_executable(&f.wt.join("run.sh"));
    f.sync(&h, n, p).await;
    h.status(n, b.id, BlockStatus::Completed).await;
    let url = format!("/projects/{p}/leases/force-unlock");
    s.post(&url, json!({"branch": "feat", "grant_to": null}))
        .await;

    let (_, e) = s
        .post(
            &format!("/projects/{p}/code/edit"),
            json!({"branch": "feat"}),
        )
        .await;
    let edit = format!("/projects/{p}/code/edit/{}", e["id"].as_str().unwrap());
    let file = format!("/projects/{p}/code/file?branch=feat&path=a.txt");
    let save = async |text: &str| {
        let base = s.get(&file).await.1["hash"].clone();
        let w = json!({"op": "write", "path": "a.txt", "text": text, "base": base});
        let (st, r) = s.post(&edit, json!({"edits": [w]})).await;
        assert_eq!((st, &r["stale"]), (200, &json!([])), "{r}");
    };
    let left = async || {
        let url = format!("/projects/{p}/code/files?branch=feat");
        s.get(&url).await.1["uncommitted"]["unfinished"]["conflicts"].clone()
    };
    let commit = async || {
        let body = json!({"branch": "feat", "message": "By hand"});
        s.post(&format!("/projects/{p}/code/commit"), body).await
    };
    // Saved half-way.
    save("<<<<<<< a\nx\n=======\ny\n>>>>>>> b\n").await;
    assert_eq!(left().await, json!(["a.txt"]));
    let (st, e) = commit().await;
    assert!(
        st == 409
            && e["message"]
                .as_str()
                .unwrap()
                .contains("conflicts in a.txt"),
        "{e}"
    );
    save("both\n").await;
    assert_eq!(left().await, json!([]));
    let (st, e) = commit().await;
    assert_eq!(st, 200, "{e}");
    let bare = h.state.repos.bare_path(p);
    let heads = h.state.repos.list_branches(p).await.unwrap();
    let parents = git(&bare, &["log", "-1", "--format=%P", "feat"]).await;
    assert!(
        parents.ends_with(&format!(" {}", heads["main"])),
        "{parents}"
    );
    let modes = ["ls-tree", "--format=%(objectmode) %(path)", "feat"];
    assert_eq!(
        git(&bare, &modes).await,
        "100644 a.txt\n120000 link\n100755 run.sh"
    );
    assert_eq!(left().await, Value::Null);
    assert!(kept(&h, p).await.is_empty());
}

fn set_executable(f: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// ---------------------------------------------------------------------------
// Another agent, going back, pins
// ---------------------------------------------------------------------------

const CLAUDE: HarnessKind = HarnessKind::ClaudeCode;
const CODEX: HarnessKind = HarnessKind::Codex;

async fn pick(s: &Srv, b: BlockId, harness: &str) -> (u16, Value) {
    s.patch(&format!("/blocks/{b}"), json!({ "harness": harness }))
        .await
}

#[tokio::test]
async fn another_agent_takes_the_next_message() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    h.answers(n, b, CLAUDE, "done").await;
    h.status(n, b, BlockStatus::Completed).await;
    h.mock.take();

    // Looking around leaves no trace.
    assert_eq!(pick(&s, b, "codex").await.1["harness"], "codex");
    assert_eq!(pick(&s, b, "claude_code").await.0, 200);
    h.sched
        .prompt(b, "more".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(h.story(b).await, ["do it", "claude_code: done", "more"]);
    h.answers(n, b, CLAUDE, "more done").await;
    h.status(n, b, BlockStatus::Completed).await;

    let (st, e) = pick(&s, b, "antigravity").await;
    assert_eq!(st, 409);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("Antigravity is not installed on laptop")
    );
    pick(&s, b, "codex").await;
    h.mock.take();
    h.sched
        .prompt(b, "check it".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(
        h.story(b).await[3..],
        ["claude_code: more done", "check it", "claude_code>codex"]
    );
    let spec = h.mock.starts().pop().unwrap().1;
    assert_eq!(
        (spec.block.harness, texts(&spec)),
        (CODEX, vec!["check it"])
    );
    let check_it = spec.prompts[0].event_id;
    let (_, told) = h.catch_up(n, b, CODEX, &[], &[check_it]).await;
    let told = told.unwrap();
    assert!(
        told.contains("## Claude Code (another agent)\n\nmore done"),
        "{told}"
    );
    h.answers(n, b, CODEX, "looks good").await;
    h.status(n, b, BlockStatus::Completed).await;

    // Back to the first one, whose session only misses the last turn.
    pick(&s, b, "claude_code").await;
    h.sched
        .prompt(b, "ship it".into(), vec![], None)
        .await
        .unwrap();
    let spec = h.mock.starts().pop().unwrap().1;
    let known: Vec<_> = db::events::prompts_after(&h.state.db, b, 0)
        .await
        .unwrap()
        .iter()
        .take(2)
        .map(|e| e.id)
        .collect();
    let (kept, told) = h
        .catch_up(n, b, CLAUDE, &known, &[spec.prompts[0].event_id])
        .await;
    let told = told.unwrap();
    assert_eq!(kept, 2);
    assert!(
        told.contains("check it") && told.contains("looks good"),
        "{told}"
    );
    assert!(
        !told.contains("more done") && !told.contains("ship it"),
        "{told}"
    );
}

#[tokio::test]
async fn another_agent_waits_for_the_end_of_the_turn() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    let first = h.turn(b).await;
    assert_eq!(pick(&s, b, "codex").await.0, 200, "also while it works");
    h.mock.take();
    let six = h
        .sched
        .prompt(b, "now you".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(six.turn, Some(six.id));
    assert!(h.mock.take().is_empty());
    let works = h.block(b).await;
    assert_eq!(works.status, BlockStatus::Running);
    let work = works.work.unwrap();
    assert_eq!((Some(work.turn), work.harness), (first, CLAUDE));
    let says = SessionPayload::AgentMsg {
        text: "done".into(),
        harness: CLAUDE,
    };
    h.reports(n, b, says, first).await;
    let late = h.events(b).await.pop().unwrap();
    assert!(late.seq > six.seq && late.turn == first);
    assert_eq!(h.story(b).await, ["do it", "claude_code: done", "now you"]);

    h.status_of(n, b, BlockStatus::Completed, first).await;
    assert_eq!(h.block(b).await.status, BlockStatus::Running);
    let spec = h.mock.starts().pop().unwrap().1;
    assert_eq!((spec.block.harness, texts(&spec)), (CODEX, vec!["now you"]));
    let work = h.block(b).await.work.unwrap();
    assert_eq!((work.turn, work.harness), (six.id, CODEX));
    assert_eq!(
        h.story(b).await,
        ["do it", "claude_code: done", "now you", "claude_code>codex"]
    );
    // Pins are in the same order.
    for e in [six.id, late.id] {
        assert_eq!(s.put(&format!("/blocks/{b}/pins/{e}")).await.0, 200);
    }
    let (_, d) = s.get(&format!("/blocks/{b}")).await;
    assert_eq!(d["pins"], json!([late.id, six.id]));
    let (_, told) = h
        .catch_up(n, b, CODEX, &[], &[spec.prompts[0].event_id])
        .await;
    assert!(told.unwrap().contains("done"));
    assert_eq!(h.lease(p, "feat/a").await.active_count, 1);
    h.status(n, b, BlockStatus::Completed).await;
    assert_eq!(h.block(b).await.work, None);
}

/// What was written while an agent failed is sent together with what it hasn't answered.
#[tokio::test]
async fn messages_wait_also_for_an_agent_that_fails() {
    let h = harness().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    h.answers(n, b, CLAUDE, "ok").await;
    h.status(n, b, BlockStatus::Completed).await;
    h.sched.prompt(b, "two".into(), vec![], None).await.unwrap();
    h.sched
        .prompt(b, "three".into(), vec![], None)
        .await
        .unwrap();
    h.mock.take();
    h.status(n, b, BlockStatus::Failed).await;
    assert_eq!(texts(&h.mock.starts()[0].1), ["two", "three"]);
    // Stopped by the user: nothing goes on by itself.
    h.sched
        .prompt(b, "four".into(), vec![], None)
        .await
        .unwrap();
    h.answers(n, b, CLAUDE, "well").await;
    h.mock.take();
    assert_eq!(h.sched.cancel(b).await.unwrap().work, None);
    assert!(h.mock.starts().is_empty());
    h.sched.run(b).await.unwrap();
    assert_eq!(texts(&h.mock.starts()[0].1), ["four"]);
}

#[tokio::test]
async fn a_retry_after_picking_another_agent_is_recorded() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    h.status(n, b, BlockStatus::Failed).await;
    pick(&s, b, "codex").await;
    h.mock.take();
    h.sched.run(b).await.unwrap();
    let spec = h.mock.starts().pop().unwrap().1;
    assert_eq!((spec.block.harness, texts(&spec)), (CODEX, vec!["do it"]));
    assert_eq!(h.story(b).await, ["do it", "claude_code>codex"]);
}

#[tokio::test]
async fn going_back_stops_the_agent_and_removes_the_rest() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    let one = h.turn(b).await;
    h.answers(n, b, CLAUDE, "first").await;
    h.status(n, b, BlockStatus::Completed).await;
    h.sched
        .prompt(b, "wrong".into(), vec![], None)
        .await
        .unwrap();
    let two = h.turn(b).await;
    h.answers(n, b, CLAUDE, "oh no").await;
    let ask = SessionPayload::ApprovalReq {
        request_id: "r".into(),
        title: "rm -rf".into(),
        options: vec![],
    };
    h.reports(n, b, ask, two).await;
    let last_seq = h.events(b).await.last().unwrap().seq;
    let chunk = |text: &str| LiveChunk {
        block_id: b,
        id: "x".into(),
        part: LivePart::Text,
        at: 0,
        text: text.into(),
        subagent: None,
    };
    let live = |turn| DaemonEvent::Live {
        chunk: chunk("typing"),
        turn,
    };
    h.sched.on_event(n, live(two)).await;
    assert_eq!(h.state.live.of(b).len(), 1);
    for e in h.events(b).await {
        let (st, _) = s.put(&format!("/blocks/{b}/pins/{}", e.id)).await;
        let message = !matches!(e.payload, SessionPayload::ApprovalReq { .. });
        assert_eq!(st, if message { 200 } else { 400 });
    }
    h.mock.take();
    let mut rx = h.state.events.subscribe();

    let url = format!("/blocks/{b}/rewind");
    let (st, r) = s
        .post(&url, json!({"event_id": two, "text": " right "}))
        .await;
    assert_eq!((st, &r["status"]), (200, &json!("running")), "{r}");
    assert_eq!(h.story(b).await, ["do it", "claude_code: first", "right"]);
    assert_eq!(h.events(b).await[2].seq, last_seq + 1, "no seq is reused");
    let sent = h.mock.take();
    let [
        (_, HubRequest::StopBlock { .. }),
        (_, HubRequest::StartBlock(spec)),
    ] = &sent[..]
    else {
        panic!("{sent:?}")
    };
    assert_eq!(texts(spec), ["right"]);
    assert_eq!(h.lease(p, "feat/a").await.active_count, 1);
    assert!(h.state.live.of(b).is_empty());

    let mut news = vec![];
    while let Ok(e) = rx.try_recv() {
        match e.event() {
            Some(ServerEvent::SessionRewound { removed, .. }) => {
                news.push(format!("gone {}", removed.len()))
            }
            Some(ServerEvent::PinsChanged { pins, .. }) => {
                news.push(format!("pins {}", pins.len()))
            }
            Some(ServerEvent::SessionEventAppended { event }) => {
                news.push(format!("new {}", event.seq))
            }
            _ => {}
        }
    }
    assert_eq!(
        news,
        [
            "gone 3".to_owned(),
            "pins 2".into(),
            format!("new {}", last_seq + 1)
        ]
    );
    let (_, d) = s.get(&format!("/blocks/{b}")).await;
    let first = &h.events(b).await[..2];
    assert_eq!(d["pins"], json!([first[0].id, first[1].id]));

    // The stopped agent still had something to say.
    let late = SessionPayload::AgentMsg {
        text: "late".into(),
        harness: CLAUDE,
    };
    h.reports(n, b, late.clone(), two).await;
    h.sched.on_event(n, live(two)).await;
    h.status_of(n, b, BlockStatus::Completed, two).await;
    assert_eq!(h.story(b).await.len(), 3);
    assert!(h.state.live.of(b).is_empty());
    assert_eq!(h.block(b).await.status, BlockStatus::Running);
    // An agent that knew both messages has to forget the second.
    let known = [one.unwrap(), two.unwrap()];
    let told = h
        .catch_up(n, b, CLAUDE, &known, &[spec.prompts[0].event_id])
        .await;
    assert_eq!(told, (1, None));

    // Only the user's own messages of this chat.
    let answer = first[1].id;
    for (event, want) in [
        (answer.to_string(), 400),
        (two.unwrap().to_string(), 404),
        ("x".into(), 400),
    ] {
        let (st, e) = s.post(&url, json!({"event_id": event, "text": null})).await;
        assert_eq!(st, want, "{e}");
    }
    let (st, _) = s.post(&url, json!({"event_id": one, "text": " "})).await;
    assert_eq!(st, 400);

    // Delete everything, then start over.
    let (st, r) = s.post(&url, json!({"event_id": one, "text": null})).await;
    assert_eq!((st, &r["status"]), (200, &json!("completed")));
    assert!(h.events(b).await.is_empty());
    assert_eq!(h.lease(p, "feat/a").await.active_count, 0);
    pick(&s, b, "codex").await;
    h.sched
        .prompt(b, "fresh".into(), vec![], None)
        .await
        .unwrap();
    assert_eq!(h.story(b).await, ["fresh"], "nobody to take over from");
    let e = &h.events(b).await[0];
    assert!(e.seq > last_seq + 1);
    let told = h.catch_up(n, b, CODEX, &[], &[e.id]).await;
    assert_eq!(told, (0, None));
}

#[tokio::test]
async fn going_back_over_another_agent_and_a_move() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let b = h.new_block(p, "main", Some(n)).await.id;
    h.answers(n, b, CLAUDE, "first").await;
    h.status(n, b, BlockStatus::Completed).await;
    pick(&s, b, "codex").await;
    h.sched.prompt(b, "two".into(), vec![], None).await.unwrap();
    let two = h.turn(b).await.unwrap();
    h.answers(n, b, CODEX, "second").await;
    h.status(n, b, BlockStatus::Completed).await;
    let to = MoveChat {
        branch: Some("feat/x".into()),
        ..Default::default()
    };
    h.sched.move_chat(b, to).await.unwrap();
    h.mock.take();

    let r = h.sched.rewind(b, back(two, Some("2"))).await.unwrap();
    assert_eq!((r.branch.as_str(), r.harness), ("feat/x", CODEX));
    // It is still somewhere else, with another agent than the one that answered.
    assert_eq!(
        h.story(b).await,
        [
            "do it",
            "claude_code: first",
            "moved",
            "2",
            "claude_code>codex"
        ]
    );
    let SessionPayload::Moved {
        from_branch,
        to_branch,
        note,
        ..
    } = last_move(&h, b).await
    else {
        unreachable!()
    };
    assert_eq!(
        (from_branch.as_str(), to_branch.as_str()),
        ("main", "feat/x")
    );
    assert!(note.is_some());
    let last = h.turn(b).await.unwrap();
    let (_, told) = h.catch_up(n, b, CODEX, &[], &[last]).await;
    assert!(told.unwrap().contains("from main to feat/x"));

    // The same message again, for the first agent: no handoff is left.
    pick(&s, b, "claude_code").await;
    h.sched.rewind(b, back(last, Some("II"))).await.unwrap();
    assert_eq!(
        h.story(b).await,
        ["do it", "claude_code: first", "moved", "II"]
    );
}

/// Also what is said anew waits until the user is done with the files on another node.
#[tokio::test]
async fn going_back_waits_for_editing_by_hand() {
    let h = harness().await;
    let s = h.serve().await;
    let (n1, n2) = (h.runner("laptop").await, h.runner("server").await);
    let (p, _) = repo_project(&h).await;
    let b = h.new_block(p, "feat/x", Some(n1)).await.id;
    h.status(n1, b, BlockStatus::Completed).await;
    let ed = Editor {
        s: &s,
        p,
        branch: "feat/x",
    };
    let id = ed.open().await;
    h.sched.move_chat(b, to_node(n2)).await.unwrap();
    h.mock.take();
    let said = h.turn(b).await.unwrap();
    let r = h.sched.rewind(b, back(said, Some("2"))).await.unwrap();
    assert_eq!(r.status, BlockStatus::QueuedForLease);
    assert!(h.mock.starts().is_empty());
    ed.close(&id).await;
    assert_eq!(texts(&h.next_start().await), ["2"]);
    assert_eq!(h.story(b).await, ["moved", "2"]);
}

#[tokio::test]
async fn taking_back_a_waiting_message_leaves_the_agent_alone() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    let first = h.turn(b).await;
    pick(&s, b, "codex").await;
    let waits = h
        .sched
        .prompt(b, "wait".into(), vec![], None)
        .await
        .unwrap()
        .id;
    h.answers(n, b, CLAUDE, "half").await;
    let chunk = LiveChunk {
        block_id: b,
        id: "x".into(),
        part: LivePart::Text,
        at: 0,
        text: "typing".into(),
        subagent: None,
    };
    let live = DaemonEvent::Live { chunk, turn: first };
    h.sched.on_event(n, live).await;
    h.mock.take();
    let r = h.sched.rewind(b, back(waits, None)).await.unwrap();
    assert_eq!(r.status, BlockStatus::Running);
    assert_eq!(h.story(b).await, ["do it", "claude_code: half"]);
    // Changed instead.
    let waits = h
        .sched
        .prompt(b, "wiat".into(), vec![], None)
        .await
        .unwrap()
        .id;
    let r = h.sched.rewind(b, back(waits, Some("wait"))).await.unwrap();
    assert_eq!(r.work.map(|w| w.turn), first);
    let story = ["do it", "claude_code: half", "wait"];
    assert_eq!(h.story(b).await, story);
    let waits = h.events(b).await.pop().unwrap().id;
    h.sched.rewind(b, back(waits, None)).await.unwrap();
    assert!(h.mock.take().is_empty());
    assert_eq!(h.state.live.of(b).len(), 1);
    h.answers(n, b, CLAUDE, "the rest").await;
    assert_eq!(
        h.story(b).await[1..],
        ["claude_code: half", "claude_code: the rest"]
    );
    h.status_of(n, b, BlockStatus::Completed, first).await;
    assert_eq!(h.block(b).await.status, BlockStatus::Completed);
    assert!(h.mock.starts().is_empty());

    // A queued chat that has nothing left to say doesn't run.
    h.sched.node_disconnected(n).await;
    let waits = h
        .sched
        .prompt(b, "later".into(), vec![], None)
        .await
        .unwrap()
        .id;
    assert_eq!(h.block(b).await.status, BlockStatus::QueuedForLease);
    let r = h.sched.rewind(b, back(waits, None)).await.unwrap();
    assert_eq!(r.status, BlockStatus::Completed);
}

#[tokio::test]
async fn pins() {
    let h = harness().await;
    let s = h.serve().await;
    let n = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/a", Some(n)).await.id;
    let other = h.new_block(p, "feat/b", Some(n)).await.id;
    h.answers(n, b, CLAUDE, "first").await;
    let ids: Vec<_> = h.events(b).await.iter().map(|e| e.id).collect();
    let url = |b: BlockId, i: usize| format!("/blocks/{b}/pins/{}", ids[i]);
    let mut rx = h.state.events.subscribe();
    let mut told = || {
        let is_pins = |e: &turnout_hub::state::ScopedEvent| {
            matches!(e.event(), Some(ServerEvent::PinsChanged { .. }))
        };
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(is_pins)
            .count()
    };
    assert_eq!(s.put(&url(b, 1)).await, (200, json!([ids[1]])));
    assert_eq!(s.put(&url(b, 0)).await, (200, json!([ids[0], ids[1]])));
    assert_eq!(told(), 2);
    assert_eq!(s.put(&url(b, 0)).await, (200, json!([ids[0], ids[1]])));
    assert_eq!(told(), 0, "nothing new");
    assert_eq!(s.put(&url(other, 0)).await.0, 404);
    assert_eq!(s.delete(&url(b, 1)).await, (200, json!([ids[0]])));
    assert_eq!(s.delete(&url(b, 1)).await, (200, json!([ids[0]])));
    assert_eq!(told(), 1);
    let (_, d) = s.get(&format!("/blocks/{b}")).await;
    assert_eq!(d["pins"], json!([ids[0]]));
}

#[tokio::test]
async fn chats_share_a_branch_and_its_files() {
    let h = harness().await;
    let n = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let blob = h.put_blob(b"draft").await;
    let a = h.new_block(p, "main", Some(n)).await;
    let mut m = manifest("main", &[("notes.md", &blob)]);
    m.base_commit = tip;
    let epoch = h.lease(p, "main").await.lease_epoch;
    h.sched.commit_cas(n, p, epoch, m).await.unwrap();
    // A new branch with those changes starts from a snapshot that no node has made.
    let to = MoveChat {
        branch: Some("feat/y".into()),
        new_from: Some("main".into()),
        with_changes: true,
        node_id: None,
        sandbox_backend_id: None,
    };
    h.mock.take();
    h.sched.move_chat(a.id, to).await.unwrap();
    let first = h.mock.starts().pop().unwrap().1;
    assert!(first.restore_snapshot.is_some());

    let b = h.new_block(p, "feat/y", Some(n)).await;
    assert_eq!(b.status, BlockStatus::Running, "no waiting for each other");
    let second = h.mock.starts().pop().unwrap().1;
    // The first chat may have changed the files since.
    assert!(second.restore_snapshot.is_none());
    assert_eq!(h.lease(p, "feat/y").await.active_count, 2);
    h.status(n, a.id, BlockStatus::Completed).await;
    assert_eq!(h.lease(p, "feat/y").await.active_count, 1);
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
}

/// Go back to `event`, saying `text` instead.
fn back(event: SessionEventId, text: Option<&str>) -> RewindRequest {
    RewindRequest {
        event_id: event,
        text: text.map(str::to_owned),
        attachments: vec![],
        restore_files: false,
        step: None,
        step_input: None,
    }
}

// ---------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------

async fn credential(srv: &Srv, body: Value) -> Value {
    let (st, c) = srv.post("/credentials", body).await;
    assert_eq!(st, 200, "{c}");
    c
}

#[tokio::test]
async fn credentials_are_sealed_and_never_returned() {
    let h = harness().await;
    let srv = h.serve().await;
    let c = credential(
        &srv,
        json!({"name": "GitHub", "tool": "gh", "policy": "ask", "computers": true,
               "sandboxes": false, "projects": null, "check": "gh auth status",
               "env": {"GH_TOKEN": "ghp_SEALEDVALUE"},
               "files": {".config/gh/hosts.yml": "github.com:\n  oauth_token: ghp_SEALEDVALUE\n"}}),
    )
    .await;
    assert_eq!(c["env"], json!(["GH_TOKEN"]));
    assert_eq!(c["files"], json!([".config/gh/hosts.yml"]));
    assert!(!c.to_string().contains("SEALEDVALUE"));
    let (_, list) = srv.get("/credentials").await;
    assert!(!list.to_string().contains("SEALEDVALUE"));
    let blob: Vec<u8> = sqlx::query_scalar("SELECT encrypted FROM credentials")
        .fetch_one(&h.state.db)
        .await
        .unwrap();
    assert!(!blob.windows(11).any(|w| w == b"SEALEDVALUE"));
    // Names must be unique, files must stay in a home directory.
    let (st, _) = srv
        .post(
            "/credentials",
            json!({"name": "github", "tool": "gh", "policy": "ask", "computers": true,
                   "sandboxes": true, "projects": null, "check": null}),
        )
        .await;
    assert_eq!(st, 409);
    let (st, _) = srv
        .post(
            "/credentials",
            json!({"name": "x", "tool": "custom", "policy": "ask", "computers": true,
                   "sandboxes": true, "projects": null, "check": null,
                   "files": {"../etc/passwd": "x"}}),
        )
        .await;
    assert_eq!(st, 400);
    // Agent logins are always handed out.
    let a = credential(
        &srv,
        json!({"name": "Claude", "tool": "claude_code", "policy": "ask", "computers": true,
               "sandboxes": true, "projects": null, "check": null,
               "env": {"ANTHROPIC_API_KEY": "sk-ant-x"}}),
    )
    .await;
    assert_eq!(a["policy"], "auto");
}

#[tokio::test]
async fn asking_for_a_credential_waits_for_the_user() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let other = h.project().await;
    credential(
        &srv,
        json!({"name": "GitHub", "tool": "gh", "policy": "ask", "computers": true,
               "sandboxes": true, "projects": null, "check": null,
               "env": {"GH_TOKEN": "ghp_ask"}}),
    )
    .await;
    credential(
        &srv,
        json!({"name": "npm", "tool": "npm", "policy": "auto", "computers": true,
               "sandboxes": true, "projects": [other], "check": null,
               "env": {"NPM_TOKEN": "npm_auto"}}),
    )
    .await;
    credential(
        &srv,
        json!({"name": "HF", "tool": "hf", "policy": "auto", "computers": true,
               "sandboxes": true, "projects": [p], "check": null,
               "env": {"HF_TOKEN": "hf_auto"}}),
    )
    .await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    h.mock.take();

    // Auto ones for the project are there from the start, the rest not.
    let req = DaemonRequest::ChatSetup {
        block_id: b.id,
        harness: HarnessKind::ClaudeCode,
    };
    let HubResponse::ChatSetup(Json(setup)) = h.sched.on_request(node, req).await.unwrap() else {
        panic!()
    };
    let names: Vec<&str> = setup.credentials.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["HF"]);
    assert_eq!(setup.credentials[0].env["HF_TOKEN"], "hf_auto");

    let HubResponse::Offers(offers) = h
        .sched
        .on_request(node, DaemonRequest::Credentials { block_id: b.id })
        .await
        .unwrap()
    else {
        panic!()
    };
    let state = |n: &str| offers.iter().find(|o| o.name == n).unwrap().state.clone();
    assert_eq!(state("GitHub"), OfferState::Ask);
    assert_eq!(state("HF"), OfferState::Given);
    assert!(matches!(state("npm"), OfferState::NotHere(_)));

    let ask = |name: &str| DaemonRequest::RequestCredential {
        block_id: b.id,
        name: name.into(),
        reason: "push the fix".into(),
    };
    assert!(h.sched.on_request(node, ask("npm")).await.is_err());
    let HubResponse::Requested(RequestOutcome::Asked(request)) =
        h.sched.on_request(node, ask("github")).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);
    // Asking again doesn't ask the user twice.
    let HubResponse::Requested(RequestOutcome::Asked(again)) =
        h.sched.on_request(node, ask("GitHub")).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(again, request);

    let (st, v) = srv
        .post(
            &format!("/blocks/{}/credential-requests/{request}", b.id),
            json!({"allow": true}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    let sent: Vec<HubRequest> = h.mock.take().into_iter().map(|(_, r)| r).collect();
    let given = sent
        .iter()
        .find_map(|r| match r {
            HubRequest::Credentials { give, answered, .. } => Some((give.clone(), *answered)),
            _ => None,
        })
        .unwrap();
    assert_eq!(given.0[0].env["GH_TOKEN"], "ghp_ask");
    assert_eq!(given.1, Some((request, true)));
    let events = db::events::conversation(&h.state.db, b.id).await.unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        SessionPayload::CredentialRes { allowed: true, .. }
    )));
    // Given now: a second request hands it out at once.
    assert!(matches!(
        h.sched.on_request(node, ask("GitHub")).await.unwrap(),
        HubResponse::Requested(RequestOutcome::Given(_))
    ));

    // Where it is, and taking it back.
    let (_, list) = srv.get("/credentials").await;
    let gh = list
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "GitHub")
        .unwrap()
        .clone();
    assert_eq!(gh["uses"][0]["state"], "given");
    let (st, _) = srv
        .post(
            &format!(
                "/credentials/{}/remove-everywhere",
                gh["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
    assert_eq!(st, 200);
    let took = h.mock.take().into_iter().any(|(n, r)| {
        n == node && matches!(r, HubRequest::Credentials { take, .. } if !take.is_empty())
    });
    assert!(took);
    let HubResponse::ChatSetup(Json(setup)) = h
        .sched
        .on_request(
            node,
            DaemonRequest::ChatSetup {
                block_id: b.id,
                harness: HarnessKind::ClaudeCode,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(!setup.credentials.iter().any(|d| d.name == "GitHub"));
}

#[tokio::test]
async fn a_credential_request_outlives_the_turn_that_waited_for_it() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    credential(
        &srv,
        json!({"name": "GitHub", "tool": "gh", "policy": "ask", "computers": true,
               "sandboxes": true, "projects": null, "check": null,
               "env": {"GH_TOKEN": "ghp_ask"}}),
    )
    .await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let ask = DaemonRequest::RequestCredential {
        block_id: b.id,
        name: "GitHub".into(),
        reason: "push the fix".into(),
    };
    let HubResponse::Requested(RequestOutcome::Asked(request)) =
        h.sched.on_request(node, ask).await.unwrap()
    else {
        panic!()
    };
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Completed);
    let notes = |events: &[SessionEvent]| -> Vec<Value> {
        events
            .iter()
            .filter_map(|e| match &e.payload {
                SessionPayload::ToolCall { raw, .. } if raw["turnout"] == "credential" => {
                    Some(raw.clone())
                }
                _ => None,
            })
            .collect()
    };
    let events = db::events::conversation(&h.state.db, b.id).await.unwrap();
    let found = notes(&events);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["request_id"], request.to_string());

    // Still answerable: it goes with the next message.
    let (st, v) = srv
        .post(
            &format!("/blocks/{}/credential-requests/{request}", b.id),
            json!({"allow": true}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn sandboxes_only_get_credentials_meant_for_them() {
    let h = harness().await;
    let srv = h.serve().await;
    let pve = h.join("pve", None, provider_caps()).await;
    let vm = h.join("vm", Some(pve), runner_caps()).await;
    let host = h.runner("laptop").await;
    let p = h.project().await;
    for (name, sandboxes) in [("Deploy", false), ("Cloudflare", true)] {
        credential(
            &srv,
            json!({"name": name, "tool": "custom", "policy": "auto", "computers": true,
                   "sandboxes": sandboxes, "projects": null, "check": null,
                   "env": {"TOKEN": "t-123456"}}),
        )
        .await;
    }
    let b = h.new_block(p, "feat/vm", Some(vm)).await;
    let elsewhere = h.new_block(p, "feat/host", Some(host)).await;
    let ask = |block_id, name: &str| DaemonRequest::RequestCredential {
        block_id,
        name: name.into(),
        reason: "deploy".into(),
    };
    assert!(h.sched.on_request(vm, ask(b.id, "Deploy")).await.is_err());
    assert!(
        h.sched
            .on_request(vm, ask(b.id, "Cloudflare"))
            .await
            .is_ok()
    );
    // Not for a chat that runs somewhere else.
    assert!(
        h.sched
            .on_request(vm, ask(elsewhere.id, "Cloudflare"))
            .await
            .is_err()
    );
    assert!(
        h.sched
            .on_request(host, ask(elsewhere.id, "Deploy"))
            .await
            .is_ok()
    );
}

// --- questions of agents -----------------------------------------------------------------

fn question(request_id: &str, answer_later: bool) -> SessionPayload {
    use turnout_protocol::questions::{ChoiceOption, FieldInput, QuestionField};
    SessionPayload::Question {
        request_id: request_id.into(),
        message: "Which database?".into(),
        fields: vec![QuestionField {
            id: "db".into(),
            title: Some("Database".into()),
            description: None,
            required: true,
            input: FieldInput::Choice {
                options: ["Postgres", "SQLite"]
                    .map(|v| ChoiceOption {
                        value: v.into(),
                        label: v.into(),
                        description: None,
                    })
                    .into(),
                multiple: false,
                default: vec![],
                other: Some("db_custom".into()),
            },
        }],
        url: None,
        answer_later,
    }
}

fn answer_with(request_id: &str, db: &str) -> turnout_protocol::api::AnswerQuestion {
    use turnout_protocol::questions::{Answer, AnswerAction, AnswerValue};
    let mut answer = Answer::closed(AnswerAction::Accept);
    answer
        .values
        .insert("db".into(), AnswerValue::Text(db.into()));
    turnout_protocol::api::AnswerQuestion {
        request_id: request_id.into(),
        answer,
    }
}

/// `(request_id, action, note)` of every answer.
async fn answers_of(h: &H, b: BlockId) -> Vec<(String, String, Option<String>)> {
    db::events::list_of_type(&h.state.db, b, SessionEventType::Answer)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            SessionPayload::Answer {
                request_id,
                answer,
                note,
            } => Some((request_id, format!("{:?}", answer.action), note)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn questions_wait_for_the_users_answer() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/q", Some(node)).await;
    h.mock.take();
    let turn = h.turn(b.id).await;
    h.reports(node, b.id, question("q1", false), turn).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);

    // A required field left empty is refused, and nothing is sent.
    assert!(h.sched.answer(b.id, answer_with("q1", " ")).await.is_err());
    assert!(h.mock.take().is_empty());

    let out = h
        .sched
        .answer(b.id, answer_with("q1", "SQLite"))
        .await
        .unwrap();
    assert_eq!(out.status, BlockStatus::Running);
    let sent = h.mock.take();
    assert!(
        matches!(
            &sent[..],
            [(n, HubRequest::AnswerQuestion { request_id, answer, .. })]
                if *n == node && request_id == "q1" && answer.0.values.len() == 1
        ),
        "{sent:?}"
    );
    assert_eq!(
        answers_of(&h, b.id).await,
        [("q1".into(), "Accept".into(), None)]
    );
    // Once only. The agent withdrawing it afterwards changes nothing.
    assert!(
        h.sched
            .answer(b.id, answer_with("q1", "Postgres"))
            .await
            .is_err()
    );
    let withdrawn = SessionPayload::Answer {
        request_id: "q1".into(),
        answer: turnout_protocol::questions::Answer::closed(
            turnout_protocol::questions::AnswerAction::Cancel,
        ),
        note: Some("withdrawn".into()),
    };
    h.reports(node, b.id, withdrawn, turn).await;
    assert_eq!(answers_of(&h, b.id).await.len(), 1);

    // Another agent hears about it.
    let (_, missed) = h.catch_up(node, b.id, HarnessKind::Codex, &[], &[]).await;
    let missed = missed.unwrap();
    assert!(
        missed.contains("Asked the user: Which database?") && missed.contains("Database: SQLite"),
        "{missed}"
    );
}

#[tokio::test]
async fn answers_reach_a_node_that_was_away_also_after_a_hub_restart() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/q", Some(node)).await;
    let turn = h.turn(b.id).await;
    h.reports(node, b.id, question("q1", false), turn).await;
    h.mock.fail.lock().unwrap().insert(node);
    h.sched
        .answer(b.id, answer_with("q1", "Postgres"))
        .await
        .unwrap();
    assert_eq!(answers_of(&h, b.id).await.len(), 1, "recorded all the same");

    // The Hub restarts; the node comes back and asks what it missed.
    let again = Scheduler::with_dispatch(h.state.clone(), h.mock.clone());
    let req = DaemonRequest::Answers {
        block_id: b.id,
        request_ids: vec!["q1".into(), "q2".into()],
    };
    let HubResponse::Answers(Json(got)) = again.on_request(node, req.clone()).await.unwrap() else {
        panic!()
    };
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "q1");
    // Only the node that has the chat may ask.
    let other = h.runner("desk").await;
    assert!(again.on_request(other, req).await.is_err());
}

#[tokio::test]
async fn questions_nobody_can_answer_are_closed() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/q", Some(node)).await;
    let turn = h.turn(b.id).await;
    h.reports(node, b.id, question("q1", false), turn).await;
    h.sched.cancel(b.id).await.unwrap();
    let closed = answers_of(&h, b.id).await;
    assert!(
        matches!(&closed[..], [(id, a, Some(_))] if id == "q1" && a == "Cancel"),
        "{closed:?}"
    );
    assert!(
        h.sched
            .answer(b.id, answer_with("q1", "SQLite"))
            .await
            .is_err()
    );

    // The turn ends while one is open; the node says nobody waits for another.
    let c = h.new_block(p, "feat/r", Some(node)).await;
    let turn = h.turn(c.id).await;
    h.reports(node, c.id, question("r1", false), turn).await;
    h.reports(node, c.id, question("r2", false), turn).await;
    *h.mock.nobody_asks.lock().unwrap() = true;
    h.sched
        .answer(c.id, answer_with("r2", "SQLite"))
        .await
        .unwrap();
    h.status(node, c.id, BlockStatus::Completed).await;
    let closed = answers_of(&h, c.id).await;
    assert_eq!(closed.len(), 2);
    assert!(
        closed
            .iter()
            .all(|(_, a, note)| a == "Cancel" && note.is_some())
    );
    assert_eq!(h.block(c.id).await.status, BlockStatus::Completed);
}

#[tokio::test]
async fn late_answers_to_ask_go_as_the_next_message() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/q", Some(node)).await;
    let turn = h.turn(b.id).await;
    h.reports(node, b.id, question("q1", true), turn).await;
    // `ask` gave up waiting, the agent ended its turn: the chat still needs the user.
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);
    h.mock.take();

    let out = h
        .sched
        .answer(b.id, answer_with("q1", "SQLite"))
        .await
        .unwrap();
    assert_eq!(out.status, BlockStatus::Running);
    let starts = h.mock.starts();
    assert_eq!(starts.len(), 1);
    let said = texts(&starts[0].1);
    assert!(
        said[0].contains("Which database?") && said[0].contains("Database: SQLite"),
        "{said:?}"
    );
    let a = answers_of(&h, b.id).await;
    assert!(
        matches!(&a[..], [(_, x, Some(_))] if x == "Accept"),
        "{a:?}"
    );

    // While it works, a message declines the next question.
    let turn = h.turn(b.id).await;
    h.reports(node, b.id, question("q2", true), turn).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);
    h.mock.take();
    h.sched
        .prompt(b.id, "Never mind, use files".into(), vec![], None)
        .await
        .unwrap();
    assert!(h.mock.take().iter().any(|(_, r)| matches!(
        r,
        HubRequest::AnswerQuestion { request_id, answer, .. }
            if request_id == "q2" && answer.0.action == turnout_protocol::questions::AnswerAction::Decline
    )));
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    assert_eq!(answers_of(&h, b.id).await.len(), 2);
}

// ---------------------------------------------------------------------------
// Artifacts
// ---------------------------------------------------------------------------

fn artifact_change(path: &str, hash: Option<&BlobHash>, base: Option<&BlobHash>) -> ArtifactChange {
    ArtifactChange {
        path: path.into(),
        hash: hash.cloned(),
        base: base.cloned(),
    }
}

impl H {
    /// A node's version of some files; their blobs are in the vault.
    async fn node_writes(
        &self,
        node: NodeId,
        p: ProjectId,
        block: Option<BlockId>,
        changes: Vec<ArtifactChange>,
    ) -> RpcResult<(i64, ArtifactFiles)> {
        let req = DaemonRequest::ArtifactsChanged {
            project_id: p,
            block_id: block,
            changes,
        };
        match self.sched.on_request(node, req).await? {
            HubResponse::Artifacts { version, files } => Ok((version, files)),
            r => panic!("{r:?}"),
        }
    }

    async fn follows(&self, node: NodeId, p: ProjectId) -> RpcResult<(i64, ArtifactFiles)> {
        let req = DaemonRequest::FollowArtifacts { project_id: p };
        match self.sched.on_request(node, req).await? {
            HubResponse::Artifacts { version, files } => Ok((version, files)),
            r => panic!("{r:?}"),
        }
    }

    async fn blob(&self, bytes: &str) -> BlobHash {
        self.state.vault.put_bytes(bytes.as_bytes()).await.unwrap()
    }

    /// The states sent to each node since the last call.
    async fn spread(&self) -> Vec<(NodeId, i64, ArtifactFiles)> {
        // They go out in the background.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        self.mock
            .take()
            .into_iter()
            .filter_map(|(n, r)| match r {
                HubRequest::ArtifactsUpdated { version, files, .. } => Some((n, version, files)),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn artifacts_the_user_writes_moves_and_deletes() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let base = format!("/projects/{p}/artifacts");
    let file = |path: &str| format!("{base}/file?path={path}");
    let mut rx = h.state.events.subscribe();

    let (st, a) = srv
        .send_bytes(
            &file("plans/login.md"),
            b"---\ntitle: Login\n---\n- [ ] form",
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(
        (a["kind"].as_str(), a["title"].as_str()),
        (Some("plan"), Some("Login"))
    );
    assert!(a["block_id"].is_null());
    let first = a["hash"].as_str().unwrap().to_owned();
    match rx.recv().await.unwrap().event() {
        Some(ServerEvent::ArtifactsChanged { version, paths, .. }) => {
            assert_eq!(
                (*version, paths.clone()),
                (1, vec!["plans/login.md".to_owned()])
            )
        }
        e => panic!("{e:?}"),
    }

    let (st, headers, body) = srv.raw(&file("plans/login.md"), true).await;
    assert_eq!(st, 200);
    assert!(body.ends_with(b"- [ ] form"));
    assert_eq!(headers["content-type"], "text/markdown; charset=utf-8");
    assert_eq!(headers["content-security-policy"], "sandbox");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    // The same as the artifact's hash, so it can be sent back as `base`.
    assert_eq!(headers["etag"], format!("\"{first}\""));
    // Never without a login.
    assert_eq!(srv.raw(&file("plans/login.md"), false).await.0, 401);

    // From what it was: fine. From something older: refused.
    let (st, a) = srv
        .send_bytes(
            &format!("{}&base={first}", file("plans/login.md")),
            b"# Login\n- [x] form",
        )
        .await;
    assert_eq!(st, 200, "{a}");
    let (st, e) = srv
        .send_bytes(&format!("{}&base={first}", file("plans/login.md")), b"mine")
        .await;
    assert_eq!((st, e["code"].as_str()), (409, Some("stale")), "{e}");
    for bad in ["../x.md", "/etc/passwd", ".git/config"] {
        assert_eq!(srv.send_bytes(&file(bad), b"x").await.0, 400, "{bad}");
    }
    // A file can't be where a folder is.
    assert_eq!(srv.send_bytes(&file("plans"), b"x").await.0, 409);

    srv.send_bytes(&file("plans/old/a.md"), b"a").await;
    let (st, l) = srv
        .post(
            &format!("{base}/move"),
            json!({"from": "plans", "to": "done/plans"}),
        )
        .await;
    assert_eq!(st, 200, "{l}");
    let paths: Vec<&str> = l["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["done/plans/login.md", "done/plans/old/a.md"]);
    assert_eq!(
        l["files"][0]["kind"], "plan",
        "the name doesn't change what it is"
    );
    let (st, _) = srv
        .post(
            &format!("{base}/move"),
            json!({"from": "done", "to": "done/x"}),
        )
        .await;
    assert_eq!(st, 400);

    assert_eq!(srv.delete(&file("done/plans")).await.0, 204);
    assert_eq!(srv.delete(&file("done")).await.0, 404);
    let (_, l) = srv.get(&base).await;
    assert_eq!(
        (l["files"].as_array().unwrap().len(), l["bytes"].as_i64()),
        (0, Some(0))
    );
    assert_eq!(l["version"], 5);
}

#[tokio::test]
async fn artifacts_from_nodes_never_overwrite_each_other() {
    let h = harness().await;
    let p = h.project().await;
    let (a, b) = (h.runner("node-a").await, h.runner("node-b").await);
    assert_eq!(h.follows(a, p).await.unwrap(), (0, ArtifactFiles::new()));
    h.follows(b, p).await.unwrap();

    // A chat on node A writes a plan, twice in one turn.
    let chat = h.new_block(p, "feat/login", Some(a)).await;
    h.mock.take();
    let one = h.blob("# Plan\n").await;
    let new = vec![artifact_change("plans/x.md", Some(&one), None)];
    let (v, files) = h.node_writes(a, p, Some(chat.id), new).await.unwrap();
    assert_eq!((v, files.get("plans/x.md")), (1, Some(&one)));
    let sent = h.spread().await;
    assert_eq!(sent.len(), 1, "not to the node that wrote it");
    assert_eq!((sent[0].0, sent[0].1), (b, 1));
    let two = h.blob("# Plan\n- [ ] one\n").await;
    let edit = vec![artifact_change("plans/x.md", Some(&two), Some(&one))];
    h.node_writes(a, p, Some(chat.id), edit).await.unwrap();
    let told: Vec<SessionPayload> = h
        .events(chat.id)
        .await
        .into_iter()
        .filter(|e| e.event_type == SessionEventType::Artifact)
        .map(|e| e.payload)
        .collect();
    assert_eq!(
        told,
        [SessionPayload::Artifact {
            path: "plans/x.md".into(),
            deleted: false
        }]
    );
    let row = db::artifacts::get(&h.state.db, p, "plans/x.md")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.block_id, row.branch.as_deref(), row.node_id),
        (Some(chat.id), Some("feat/login"), Some(a))
    );

    // Node B edited the first version meanwhile: its version goes next to it.
    let mine = h.blob("# Plan by B\n").await;
    let late = vec![artifact_change("plans/x.md", Some(&mine), Some(&one))];
    let (_, files) = h.node_writes(b, p, None, late.clone()).await.unwrap();
    assert_eq!(files.get("plans/x.md"), Some(&two));
    assert_eq!(files.get("plans/x (from node-b).md"), Some(&mine));
    // Sent again (it didn't hear the answer): nothing new.
    let (v, again) = h.node_writes(b, p, None, late).await.unwrap();
    assert_eq!((v, again), (3, files));
    // Deleting what was changed meanwhile keeps the newer version.
    let gone = vec![artifact_change("plans/x.md", None, Some(&one))];
    let (_, files) = h.node_writes(b, p, None, gone).await.unwrap();
    assert_eq!(files.get("plans/x.md"), Some(&two));
    // Never outside the folder, never without the blob.
    let lost = BlobHash::from_bytes([7; 32]);
    let bad = vec![
        artifact_change("../evil", Some(&one), None),
        artifact_change("missing.md", Some(&lost), None),
    ];
    let (v, files) = h.node_writes(b, p, None, bad).await.unwrap();
    assert_eq!((v, files.len()), (3, 2));

    // Forgotten when it disconnects.
    h.spread().await;
    h.sched.node_disconnected(b).await;
    let three = h.blob("3").await;
    let edit = vec![artifact_change("plans/x.md", Some(&three), Some(&two))];
    h.node_writes(a, p, None, edit).await.unwrap();
    assert!(h.spread().await.is_empty());
}

#[tokio::test]
async fn user_changes_reach_every_node_that_follows() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let (a, b) = (h.runner("node-a").await, h.runner("node-b").await);
    h.follows(a, p).await.unwrap();
    h.follows(b, p).await.unwrap();
    h.mock.take();
    srv.send_bytes(
        &format!("/projects/{p}/artifacts/file?path=notes.md"),
        b"hi",
    )
    .await;
    let mut to: Vec<NodeId> = h.spread().await.into_iter().map(|s| s.0).collect();
    to.sort();
    let mut both = vec![a, b];
    both.sort();
    assert_eq!(to, both);
}

#[tokio::test]
async fn sandboxes_see_only_artifacts_of_their_projects() {
    let h = harness().await;
    let p = h.project().await;
    let pve = h.join("pve", None, provider_caps()).await;
    let vm = h.join("vm", Some(pve), runner_caps()).await;
    let one = h.blob("x").await;
    assert!(h.follows(vm, p).await.is_err());
    let write = vec![artifact_change("x.md", Some(&one), None)];
    assert!(h.node_writes(vm, p, None, write.clone()).await.is_err());
    h.new_block(p, "feat/vm", Some(vm)).await;
    assert!(h.follows(vm, p).await.is_ok());
    assert!(h.node_writes(vm, p, None, write).await.is_ok());
}

#[tokio::test]
async fn view_urls_serve_files_apart_from_the_login() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let put = |path: &str| format!("/projects/{p}/artifacts/file?path={path}");
    srv.send_bytes(&put("reports/r.html"), b"<title>R</title><img src=a.png>")
        .await;
    srv.send_bytes(&put("reports/a.png"), &[0x89, b'P', b'N', b'G'])
        .await;
    srv.send_bytes(&put("r.pdf"), b"%PDF-1.4").await;
    let (st, v) = srv
        .post(&format!("/projects/{p}/artifacts/view"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    let url = v["url"].as_str().unwrap();
    assert!(v["expires_at"].as_i64().unwrap() > now_ms());
    let at = |path: &str| format!("{}/{path}", url.strip_prefix("/api/v1").unwrap());

    let (st, headers, body) = srv.raw(&at("reports/r.html"), false).await;
    assert_eq!(st, 200);
    assert!(body.starts_with(b"<title>R"));
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(csp.starts_with("sandbox allow-scripts"), "{csp}");
    assert!(!csp.contains("allow-same-origin"), "{csp}");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    // What it links to, relative to it.
    let (st, headers, _) = srv.raw(&at("reports/a.png"), false).await;
    assert_eq!(
        (st, headers["content-type"].to_str().unwrap()),
        (200, "image/png")
    );
    // Browsers show no PDF in a sandboxed document.
    let (st, headers, _) = srv.raw(&at("r.pdf"), false).await;
    assert_eq!(st, 200);
    assert!(headers.get("content-security-policy").is_none());

    let forged = url.replace(&p.to_string(), &ProjectId::new().to_string());
    let forged = format!("{}/r.pdf", forged.strip_prefix("/api/v1").unwrap());
    assert_eq!(srv.raw(&forged, false).await.0, 404);
    assert_eq!(srv.raw(&at("../r.pdf"), false).await.0, 404);
}

#[tokio::test]
async fn attachments_are_files_of_the_artifacts() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let node = h.runner("laptop").await;
    srv.send_bytes(
        &format!("/projects/{p}/artifacts/file?path=uploads/a.png"),
        b"png",
    )
    .await;
    let mut new = nb(p, "feat/x", Some(node), vec![]);
    new.attachments = vec!["uploads/missing.png".into()];
    let e = h.sched.create_block(new.clone()).await.unwrap_err();
    assert!(e.to_string().contains("uploads/missing.png"), "{e}");
    assert!(
        db::blocks::list_for_project(&h.state.db, p)
            .await
            .unwrap()
            .is_empty()
    );
    new.attachments = vec!["./uploads/a.png".into()];
    let b = h.sched.create_block(new).await.unwrap();
    let starts = h.mock.starts();
    assert_eq!(starts[0].1.prompts[0].attachments, ["uploads/a.png"]);
    h.status(node, b.id, BlockStatus::Completed).await;
    let e = h
        .sched
        .prompt(b.id, "and this".into(), vec!["nope.md".into()], None)
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("not in the project's artifacts"),
        "{e}"
    );
}

#[tokio::test]
async fn the_vault_keeps_what_artifacts_need() {
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let (_, a) = srv
        .send_bytes(
            &format!("/projects/{p}/artifacts/file?path=keep.md"),
            b"keep",
        )
        .await;
    let other = h.blob("nobody needs this").await;
    turnout_hub::gc::sweep_vault(&h.state, std::time::Duration::ZERO)
        .await
        .unwrap();
    let kept: BlobHash = a["hash"].as_str().unwrap().parse().unwrap();
    assert!(h.state.vault.contains(&kept).await);
    assert!(!h.state.vault.contains(&other).await);
    // A deleted project takes its files along.
    let (st, _) = srv.delete(&format!("/projects/{p}")).await;
    assert!((200..300).contains(&st));
    assert!(
        db::artifacts::list(&h.state.db, p)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn bring_in_rebases_own_work_merges_once_asked_and_remembers() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path();
    repo(origin).await;
    let p = import(&s, origin).await;
    let url = format!("/projects/{p}/branches/pull");
    let bare = h.state.repos.bare_path(p);

    // Ours, never pushed; Anna's on origin.
    push_commit(&h, p, "main", "main", &[("mine.txt", "mine\n")]).await;
    commit(origin, "o.txt", "1\n").await;
    s.post(&format!("/projects/{p}/sync"), json!({})).await;
    let g = h.graph(&s, p).await;
    let incoming = &lane(&g, "main")["incoming"];
    assert_eq!(incoming["commits"], 1, "{g}");
    assert_eq!(
        (&incoming["way"], &incoming["can_rebase"]),
        (&json!("rebase"), &json!(true))
    );
    let (st, r) = s.post(&url, json!({"branch": "main"})).await;
    assert_eq!((st, &r["outcome"]), (200, &json!("merged")), "{r}");
    let parents = git(&bare, &["log", "-1", "--format=%P", "main"]).await;
    let theirs = git(&bare, &["rev-parse", "refs/remotes/origin/main"]).await;
    assert_eq!(parents.trim(), theirs.trim(), "rebased, no merge commit");

    // The user picks merge: done that way, and from now on.
    push_commit(&h, p, "main", "main", &[("mine2.txt", "2\n")]).await;
    commit(origin, "o.txt", "2\n").await;
    let (_, r) = s
        .post(&url, json!({"branch": "main", "way": "merge"}))
        .await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let parents = git(&bare, &["log", "-1", "--format=%P", "main"]).await;
    assert_eq!(parents.split_whitespace().count(), 2, "a merge commit");
    push_commit(&h, p, "main", "main", &[("mine3.txt", "3\n")]).await;
    commit(origin, "o.txt", "3\n").await;
    s.post(&format!("/projects/{p}/sync"), json!({})).await;
    let g = h.graph(&s, p).await;
    assert_eq!(lane(&g, "main")["incoming"]["way"], "merge", "{g}");
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

use turnout_protocol::{
    model::CheckState,
    tasks::{Task, TaskAction, TaskSpec, TaskState},
};

fn task_nb(p: ProjectId, branch: &str, node: NodeId, review: bool, limit: u32) -> NewBlock {
    let mut req = nb(p, branch, Some(node), vec![]);
    req.prompt = Some("Build this. Login with passkeys".into());
    req.task = Some(TaskSpec {
        goal: "Login with passkeys".into(),
        review,
        limit,
    });
    req
}

fn check(state: CheckState, output: &str) -> SessionPayload {
    SessionPayload::Check {
        check_id: format!("check-{}", uuid::Uuid::now_v7()),
        command: "make test".into(),
        state,
        exit_code: (state != CheckState::Passed).then_some(1),
        duration_ms: 10,
        output: output.into(),
        commit: "abc".into(),
        snapshot: None,
    }
}

impl H {
    async fn task(&self, b: BlockId) -> Task {
        self.block(b).await.task.expect("a task")
    }

    /// Turnout moves tasks on in the background.
    async fn task_until(&self, b: BlockId, done: impl Fn(&Task) -> bool) -> Task {
        for _ in 0..1000 {
            let t = self.task(b).await;
            if done(&t) {
                return t;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{:#?}", self.task(b).await)
    }

    /// `task_action`, once Turnout is done moving the task on: it answers 409 while the
    /// handler of the round's end still holds the task, a moment after the state is saved.
    async fn task_action_when_free(&self, b: BlockId, action: TaskAction) -> Block {
        for _ in 0..1000 {
            match self.sched.task_action(b, action.clone()).await {
                Err(turnout_hub::error::ApiErr::Conflict(m)) if m.contains("just moving") => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await
                }
                r => return r.unwrap(),
            }
        }
        panic!("{b} stays busy")
    }

    async fn status_until(&self, b: BlockId, status: BlockStatus) {
        for _ in 0..1000 {
            if self.block(b).await.status == status {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{b} is {:?}, not {status:?}", self.block(b).await.status)
    }

    /// The agent was given the next round.
    async fn at_work(&self, b: BlockId) {
        let db = &self.state.db;
        for _ in 0..1000 {
            let block = self.block(b).await;
            let round = block
                .task
                .as_ref()
                .and_then(|t| t.rounds.last())
                .map(|r| r.message);
            let seq = match round {
                Some(m) => db::events::get(db, b, m).await.unwrap().map(|e| e.seq),
                None => None,
            };
            let delivered = db::blocks::delivered(db, b).await.unwrap();
            if block.status == BlockStatus::Running
                && block.work.as_ref().map(|w| w.turn) == round
                && db::leases::get_hold(db, b).await.unwrap().is_some()
                && seq.is_some_and(|s| s <= delivered)
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{b} is not at work: {:?}", self.block(b).await.status)
    }

    /// The agent's turn ends and the node reports its check.
    async fn round_ends(&self, node: NodeId, b: BlockId, checked: Option<SessionPayload>) {
        self.at_work(b).await;
        let turn = self.turn(b).await;
        self.status(node, b, BlockStatus::Completed).await;
        match checked {
            Some(c) => self.reports(node, b, c, turn).await,
            None => {
                let ev = DaemonEvent::CheckSkipped {
                    block_id: b,
                    passed: false,
                };
                self.sched.on_event(node, ev).await;
            }
        }
    }

    async fn reviewer(&self, b: BlockId, round: usize) -> Block {
        let t = self
            .task_until(b, |t| {
                t.rounds
                    .get(round - 1)
                    .is_some_and(|r| r.reviewer_block.is_some())
            })
            .await;
        self.block(t.rounds[round - 1].reviewer_block.unwrap())
            .await
    }

    async fn verdict(&self, node: NodeId, reviewer: BlockId, ok: bool, problems: &[&str]) {
        let turn = self.turn(reviewer).await;
        let v = SessionPayload::Verdict {
            ok,
            problems: problems.iter().map(|p| p.to_string()).collect(),
        };
        self.reports(node, reviewer, v, turn).await;
        self.status(node, reviewer, BlockStatus::Completed).await;
    }
}

#[tokio::test]
async fn a_task_goes_round_by_round_until_check_and_reviewer_agree() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h
        .sched
        .create_block(task_nb(p, "feat/passkeys", node, true, 3))
        .await
        .unwrap();
    let t = h.task(b.id).await;
    assert_eq!((t.round, t.state, t.limit), (1, TaskState::Working, 3));
    assert!(!t.rounds[0].automatic);
    let first = &h.events(b.id).await[0];
    assert!(
        matches!(
            &first.payload,
            SessionPayload::UserPrompt {
                step: Some(StepKind::Build),
                ..
            }
        ),
        "a task is a build step"
    );

    // Round 1: the check fails. The chat stays at work while Turnout checks.
    let turn = h.turn(b.id).await;
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    assert_eq!(h.task(b.id).await.state, TaskState::Checking);
    h.reports(
        node,
        b.id,
        check(CheckState::Failed, "FAILED: login (0.2s)"),
        turn,
    )
    .await;
    let t = h.task_until(b.id, |t| t.round == 2).await;
    h.at_work(b.id).await;
    assert_eq!(t.state, TaskState::Working);
    assert_eq!(t.rounds[0].check, Some(CheckState::Failed));
    assert!(t.rounds[1].automatic);
    let said = h.story(b.id).await;
    assert!(
        said.last()
            .unwrap()
            .starts_with("Round 2 of 3. Turnout's check `make test` failed"),
        "{said:?}"
    );
    let mut given = vec![];
    for _ in 0..1000 {
        given.extend(h.mock.starts());
        if given.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        texts(&given[1].1)[0].starts_with("Round 2 of 3"),
        "{given:?}"
    );

    // Round 2: green. Committed (nothing to commit here), then another agent reviews.
    h.round_ends(node, b.id, Some(check(CheckState::Passed, "ok")))
        .await;
    let r = h.reviewer(b.id, 2).await;
    assert!(r.reviewer, "hidden from the user's chats");
    assert_eq!(r.branch, b.branch, "on the same folder");
    assert_eq!(r.target_node_id, Some(node));
    assert_eq!(
        r.harness,
        HarnessKind::Codex,
        "another agent than the worker"
    );
    let asked = h.events(r.id).await;
    let SessionPayload::UserPrompt { text, step, .. } = &asked[0].payload else {
        panic!("{asked:?}")
    };
    assert_eq!(*step, Some(StepKind::Review));
    assert!(text.contains("Goal: Login with passkeys") && text.contains("check passed"));
    assert!(!text.contains("Build this"), "not the conversation");
    assert_eq!(h.task(b.id).await.state, TaskState::Reviewing);
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);

    // Its problems go back word for word.
    h.verdict(node, r.id, false, &["No test for a lost passkey."])
        .await;
    let t = h.task_until(b.id, |t| t.round == 3).await;
    h.at_work(b.id).await;
    assert_eq!(t.rounds[1].verdict, Some(false));
    let said = h.story(b.id).await;
    let last = said.last().unwrap();
    assert!(
        last.contains("A reviewer (Codex) found these problems:\n\n1. No test for a lost passkey."),
        "{last}"
    );

    // Round 3: unchanged since the last pass counts as passed; the reviewer agrees.
    h.at_work(b.id).await;
    h.status(node, b.id, BlockStatus::Completed).await;
    let ev = DaemonEvent::CheckSkipped {
        block_id: b.id,
        passed: true,
    };
    h.sched.on_event(node, ev).await;
    let r2 = h.reviewer(b.id, 3).await;
    assert_ne!(r2.id, r.id, "a fresh session each time");
    h.verdict(node, r2.id, true, &[]).await;
    let t = h.task_until(b.id, |t| t.state == TaskState::Done).await;
    assert_eq!(t.rounds[2].check, Some(CheckState::Passed));
    h.status_until(b.id, BlockStatus::Completed).await;
    let report = t.report.expect("a report");
    assert_eq!(report, "plans/login-with-passkeys.report.md");
    let (_, bytes) = turnout_hub::artifacts::read(&h.state, p, &report)
        .await
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        text.contains("Done in 3 rounds on branch `feat/passkeys`"),
        "{text}"
    );
    assert!(text.contains("- No test for a lost passkey."), "{text}");
}

#[tokio::test]
async fn a_task_needs_you_at_its_limit_or_when_stuck() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;

    // The limit.
    let b = h
        .sched
        .create_block(task_nb(p, "feat/a", node, false, 2))
        .await
        .unwrap();
    h.round_ends(node, b.id, Some(check(CheckState::Failed, "error: one")))
        .await;
    h.task_until(b.id, |t| t.round == 2).await;
    h.at_work(b.id).await;
    h.round_ends(node, b.id, Some(check(CheckState::Failed, "error: two")))
        .await;
    let t = h.task_until(b.id, |t| t.state == TaskState::NeedsYou).await;
    assert_eq!(
        t.why.as_deref(),
        Some("2 rounds, and the check still fails.")
    );
    assert!(t.open[0].contains("error: two"), "{:?}", t.open);
    h.status_until(b.id, BlockStatus::NeedsApproval).await;
    // A message of the user is another round.
    h.sched
        .prompt(b.id, "Try the other library".into(), vec![], None)
        .await
        .unwrap();
    let t = h.task(b.id).await;
    assert_eq!((t.round, t.limit, t.state), (3, 3, TaskState::Working));
    assert!(!t.rounds[2].automatic);

    // The same failure twice.
    let c = h
        .sched
        .create_block(task_nb(p, "feat/b", node, false, 5))
        .await
        .unwrap();
    h.round_ends(
        node,
        c.id,
        Some(check(CheckState::Failed, "FAILED x (1.2s)")),
    )
    .await;
    h.task_until(c.id, |t| t.round == 2).await;
    h.at_work(c.id).await;
    h.round_ends(
        node,
        c.id,
        Some(check(CheckState::Failed, "FAILED x (3.4s)")),
    )
    .await;
    let t = h.task_until(c.id, |t| t.state == TaskState::NeedsYou).await;
    assert_eq!(
        t.why.as_deref(),
        Some("The check failed the same way twice.")
    );
    // The task is saved as needing you a moment before the chat is: wait for both.
    h.status_until(c.id, BlockStatus::NeedsApproval).await;
    // One more round, then accepted as it is.
    let after = h.task_action_when_free(c.id, TaskAction::Continue).await;
    assert_ne!(after.status, BlockStatus::NeedsApproval);
    assert_eq!(h.task(c.id).await.round, 3);
    assert!(h.story(c.id).await.last().unwrap().contains("Still open:"));
    h.round_ends(
        node,
        c.id,
        Some(check(CheckState::Failed, "FAILED x (0.1s)")),
    )
    .await;
    h.task_until(c.id, |t| t.state == TaskState::NeedsYou).await;
    h.status_until(c.id, BlockStatus::NeedsApproval).await;
    h.task_action_when_free(c.id, TaskAction::Finish).await;
    assert_eq!(h.task(c.id).await.state, TaskState::Done);

    // The same problem of a reviewer twice.
    let d = h
        .sched
        .create_block(task_nb(p, "feat/c", node, true, 5))
        .await
        .unwrap();
    h.round_ends(node, d.id, None).await;
    let r = h.reviewer(d.id, 1).await;
    h.verdict(node, r.id, false, &["Missing docs"]).await;
    h.task_until(d.id, |t| t.round == 2).await;
    h.at_work(d.id).await;
    h.round_ends(node, d.id, None).await;
    let r = h.reviewer(d.id, 2).await;
    h.verdict(node, r.id, false, &["missing  docs."]).await;
    let t = h.task_until(d.id, |t| t.state == TaskState::NeedsYou).await;
    assert_eq!(
        t.why.as_deref(),
        Some("The reviewer found the same problem again.")
    );
    assert_eq!(t.has_check, Some(false));
    assert_eq!(t.open, ["missing  docs."]);

    // A task needs a branch of its own.
    let e = h
        .sched
        .create_block(task_nb(p, "feat/a", node, false, 2))
        .await;
    assert!(e.is_err());
}

#[tokio::test]
async fn a_task_branch_keeps_up_with_its_base_only_once_the_task_is_over() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "base\n")]).await;
    let b = h
        .sched
        .create_block(task_nb(p, "feat/passkeys", node, true, 3))
        .await
        .unwrap();
    // The node pushed the branch it made.
    git(
        &h.state.repos.bare_path(p),
        &["branch", "feat/passkeys", "main"],
    )
    .await;
    h.sched
        .follow_base(p, "feat/passkeys", Some("main"))
        .await
        .unwrap();
    push_commit(&h, p, "main", "main", &[("b.txt", "b\n")]).await;
    let repos = &h.state.repos;
    let contains = async || {
        let (main, tip) = (repos.tip(p, "main"), repos.tip(p, "feat/passkeys"));
        let (main, tip) = (main.await.unwrap().unwrap(), tip.await.unwrap().unwrap());
        repos.is_ancestor(p, &main, &tip).await.unwrap()
    };

    // The worker's turn is over and the check runs: the chat looks done, the task isn't.
    let turn = h.turn(b.id).await;
    h.status(node, b.id, BlockStatus::Completed).await;
    assert_eq!(h.task(b.id).await.state, TaskState::Checking);
    db::blocks::set_status(&h.state.db, b.id, BlockStatus::Completed, now_ms())
        .await
        .unwrap();
    h.sched.follow_bases().await.unwrap();
    assert!(!contains().await, "a task's branch waits");
    let url = format!("/projects/{p}/branches/merge");
    let (st, e) = s
        .post(&url, json!({"heads": ["main"], "base": "feat/passkeys"}))
        .await;
    assert_eq!(st, 409, "{e}");
    assert!(e["message"].as_str().unwrap().contains("The task"), "{e}");

    // Green, the round is committed and the reviewer agrees: the task is over.
    db::blocks::set_status(&h.state.db, b.id, BlockStatus::Running, now_ms())
        .await
        .unwrap();
    h.reports(node, b.id, check(CheckState::Passed, "ok"), turn)
        .await;
    let r = h.reviewer(b.id, 1).await;
    h.sched.follow_bases().await.unwrap();
    assert!(!contains().await, "nor while the reviewer works");
    h.verdict(node, r.id, true, &[]).await;
    h.task_until(b.id, |t| t.state == TaskState::Done).await;
    h.status_until(b.id, BlockStatus::Completed).await;
    h.sched.follow_bases().await.unwrap();
    assert!(contains().await, "then it keeps up");
}

#[tokio::test]
async fn a_node_that_was_offline_still_loses_a_removed_credential() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let c = credential(
        &srv,
        json!({"name": "HF", "tool": "hf", "policy": "auto", "computers": true,
               "sandboxes": true, "projects": null, "check": null,
               "env": {"HF_TOKEN": "hf_x123456"}}),
    )
    .await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let req = DaemonRequest::ChatSetup {
        block_id: b.id,
        harness: HarnessKind::ClaudeCode,
    };
    h.sched.on_request(node, req).await.unwrap();
    h.mock.take();
    h.mock.fail.lock().unwrap().insert(node);
    let (st, _) = srv
        .post(
            &format!(
                "/credentials/{}/remove-everywhere",
                c["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(
        db::credentials::removals(&h.state.db).await.unwrap().len(),
        1
    );
    // Still unreachable: kept.
    h.sched.tick().await.unwrap();
    assert_eq!(
        db::credentials::removals(&h.state.db).await.unwrap().len(),
        1
    );
    h.mock.fail.lock().unwrap().clear();
    h.mock.take();
    h.sched.tick().await.unwrap();
    assert!(
        db::credentials::removals(&h.state.db)
            .await
            .unwrap()
            .is_empty()
    );
    let took = h.mock.take().into_iter().any(|(n, r)| {
        n == node
            && matches!(r, HubRequest::Credentials { block_id, take, .. } if block_id == b.id && take.len() == 1)
    });
    assert!(took);
}

#[tokio::test]
async fn asking_again_after_the_agent_stopped_waiting_is_a_new_request() {
    let h = harness().await;
    let srv = h.serve().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    credential(
        &srv,
        json!({"name": "GitHub", "tool": "gh", "policy": "ask", "computers": true,
               "sandboxes": true, "projects": null, "check": null,
               "env": {"GH_TOKEN": "ghp_again1"}}),
    )
    .await;
    let b = h.new_block(p, "feat/x", Some(node)).await;
    let ask = || DaemonRequest::RequestCredential {
        block_id: b.id,
        name: "GitHub".into(),
        reason: "push".into(),
    };
    let HubResponse::Requested(RequestOutcome::Asked(first)) =
        h.sched.on_request(node, ask()).await.unwrap()
    else {
        panic!()
    };
    // The turn ends without an answer.
    h.status(node, b.id, BlockStatus::Completed).await;
    let (st, _) = srv
        .post(
            &format!("/blocks/{}/prompt", b.id),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 200);
    let HubResponse::Requested(RequestOutcome::Asked(second)) =
        h.sched.on_request(node, ask()).await.unwrap()
    else {
        panic!()
    };
    assert_ne!(first, second);
    assert_eq!(h.block(b.id).await.status, BlockStatus::NeedsApproval);
    let events = db::events::conversation(&h.state.db, b.id).await.unwrap();
    let asks = events
        .iter()
        .filter(|e| matches!(e.payload, SessionPayload::CredentialReq { .. }))
        .count();
    assert_eq!(asks, 2);
}

#[tokio::test]
async fn logins_are_refused_as_agent_variables() {
    let h = harness().await;
    let srv = h.serve().await;
    let (st, v) = srv
        .patch(
            "/agent-access/claude_code",
            json!({"env": {"ANTHROPIC_API_KEY": "sk-ant-x"}}),
        )
        .await;
    assert_eq!(st, 400);
    assert!(v.to_string().contains("Settings → Credentials"), "{v}");
    let (st, _) = srv
        .patch(
            "/agent-access/claude_code",
            json!({"env": {"MY_SETTING": "1"}}),
        )
        .await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn a_chat_serves_only_the_files_its_agent_showed() {
    use turnout_protocol::media::MediaSource;
    let h = harness().await;
    let srv = h.serve().await;
    let p = h.project().await;
    let n = h.runner("n").await;
    let b = h.new_block(p, "main", Some(n)).await;
    let turn = h.turn(b.id).await;
    let png = h.put_blob(b"\x89PNG\r\n\x1a\n").await;
    let page = h.put_blob(b"<script>alert(1)</script>").await;
    let other = h.put_blob(b"not shown").await;
    for (hash, mime) in [(&png, "image/png"), (&page, "text/html")] {
        let shown = SessionPayload::Media {
            hash: Some(hash.clone()),
            mime: mime.into(),
            name: "x".into(),
            bytes: None,
            source: MediaSource::Sent,
            caption: None,
            tool_call_id: None,
        };
        h.reports(n, b.id, shown, turn).await;
    }
    let get = |hash: &BlobHash| {
        srv.http
            .get(srv.url(&format!("/blocks/{}/media/{hash}", b.id)))
            .bearer_auth(STATIC_TOKEN)
            .send()
    };
    let r = get(&png).await.unwrap();
    assert_eq!(r.status(), 200);
    let header = |r: &reqwest::Response, k: &str| {
        r.headers()
            .get(k)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    assert_eq!(header(&r, "content-type"), "image/png");
    assert!(header(&r, "content-security-policy").starts_with("sandbox"));
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"\x89PNG\r\n\x1a\n");
    // A page the agent calls HTML is only a download.
    let r = get(&page).await.unwrap();
    assert_eq!(header(&r, "content-type"), "application/octet-stream");
    assert_eq!(header(&r, "content-disposition"), "attachment");
    // Nothing else of the vault, and not through another chat.
    assert_eq!(get(&other).await.unwrap().status(), 404);
    let elsewhere = h.new_block(p, "other", Some(n)).await;
    let url = srv.url(&format!("/blocks/{}/media/{png}", elsewhere.id));
    let r = srv
        .http
        .get(url)
        .bearer_auth(STATIC_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    // The vault keeps what chats showed.
    turnout_hub::gc::sweep_vault(&h.state, std::time::Duration::ZERO)
        .await
        .unwrap();
    assert!(h.state.vault.contains(&png).await);
    assert!(!h.state.vault.contains(&other).await);
}

#[tokio::test]
async fn graph_commits_per_lane() {
    let h = harness().await;
    let s = h.serve().await;
    let tmp = tempfile::tempdir().unwrap();
    repo(tmp.path()).await;
    git(tmp.path(), &["checkout", "-q", "-b", "dev"]).await;
    commit(tmp.path(), "d.txt", "d\n").await;
    commit(tmp.path(), "e.txt", "e\n").await;
    git(tmp.path(), &["checkout", "-q", "main"]).await;
    let p = import(&s, tmp.path()).await;
    let url = format!("/projects/{p}/graph/commits");
    // `dev` came from origin: its parent is the default branch.
    let (st, out) = s
        .post(
            &url,
            json!({"branches": ["dev", "main", "gone"], "limit": null}),
        )
        .await;
    assert_eq!(st, 200, "{out}");
    let lanes = out.as_array().unwrap();
    assert_eq!(lanes.len(), 2, "{out}");
    let dev = lanes.iter().find(|l| l["branch"] == "dev").unwrap();
    let subjects: Vec<_> = dev["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["subject"].as_str().unwrap())
        .collect();
    assert_eq!(subjects, ["edit e.txt", "edit d.txt"]);
    assert_eq!(dev["more"], false);
    assert!(dev["commits"][0]["at"].as_i64().unwrap() > 0);

    let (st, out) = s.post(&url, json!({"branches": ["dev"], "limit": 1})).await;
    assert_eq!(st, 200);
    assert_eq!(out[0]["commits"].as_array().unwrap().len(), 1);
    assert_eq!(out[0]["more"], true);

    // Cached commit CI is hydrated onto returned GraphCommit items without blocking on forge HTTP.
    let tip_sha = dev["commits"][0]["sha"].as_str().unwrap().to_owned();
    let ci = turnout_protocol::api::CommitCi {
        state: turnout_protocol::api::CommitCiState::Failed,
        checks: vec![turnout_protocol::api::CommitCiCheck {
            name: "build".into(),
            state: turnout_protocol::api::CommitCiState::Failed,
            result: "failure".into(),
            url: Some("https://github.com/o/r/actions/runs/1".into()),
            title: Some("Build error".into()),
            started_at: Some("2026-12-01T10:00:00Z".into()),
            finished_at: Some("2026-12-01T10:01:00Z".into()),
        }],
        updated_at: 1_700_000_000_000,
    };
    turnout_hub::db::commit_ci::upsert(
        &h.state.db,
        p,
        &tip_sha,
        Some(&ci),
        Some("etag-1"),
        ci.updated_at,
    )
    .await
    .unwrap();
    let (st, out) = s
        .post(&url, json!({"branches": ["dev"], "limit": null}))
        .await;
    assert_eq!(st, 200, "{out}");
    let hydrated = &out[0]["commits"][0];
    assert_eq!(hydrated["ci"]["state"], "failed");
    assert_eq!(hydrated["ci"]["checks"][0]["name"], "build");
    assert_eq!(
        hydrated["ci"]["checks"][0]["url"],
        "https://github.com/o/r/actions/runs/1"
    );
    assert!(out[0]["commits"][1].get("ci").is_none());
}

#[tokio::test]
async fn a_task_list_is_summarised_on_the_chat_and_not_recorded_twice() {
    use turnout_protocol::plans::{PlanEntry, PlanStatus, PlanSummary};
    let h = harness().await;
    let node = h.runner("laptop").await;
    let p = h.project().await;
    let b = h.new_block(p, "feat/plan", Some(node)).await;
    assert_eq!(h.block(b.id).await.plan, None);

    let list = |plan_id: &str, session: Option<&str>, done: usize| SessionPayload::Plan {
        plan_id: plan_id.into(),
        session_id: session.map(str::to_owned),
        entries: ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(i, c)| PlanEntry {
                content: (*c).into(),
                status: match i.cmp(&done) {
                    std::cmp::Ordering::Less => PlanStatus::Completed,
                    std::cmp::Ordering::Equal => PlanStatus::InProgress,
                    std::cmp::Ordering::Greater => PlanStatus::Pending,
                },
            })
            .collect(),
    };
    let send = |payload: SessionPayload| {
        let ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: b.id,
            seq: 0,
            event_type: SessionEventType::Plan,
            payload,
            turn: None,
            created_at: now_ms(),
        };
        h.sched.on_event(node, DaemonEvent::SessionEvent(Json(ev)))
    };
    send(list("plan", None, 1)).await;
    send(list("plan", None, 1)).await; // the same again
    let plans = || db::events::list_of_type(&h.state.db, b.id, SessionEventType::Plan);
    assert_eq!(plans().await.unwrap().len(), 1);
    assert_eq!(
        h.block(b.id).await.plan,
        Some(PlanSummary {
            done: 1,
            total: 3,
            current: Some("b".into())
        })
    );
    // A subagent's list is not the chat's.
    send(list("plan:toolu_1", None, 0)).await;
    send(list("plan", Some("child"), 0)).await;
    assert_eq!(h.block(b.id).await.plan.unwrap().done, 1);
    send(list("plan", None, 2)).await;
    assert_eq!(h.block(b.id).await.plan.unwrap().done, 2);
    assert_eq!(plans().await.unwrap().len(), 4);
    // Removed: nothing left.
    send(SessionPayload::Plan {
        plan_id: "plan".into(),
        session_id: None,
        entries: vec![],
    })
    .await;
    assert_eq!(h.block(b.id).await.plan, None);
}

// ---------------------------------------------------------------------------
// Chats that agents start (subagents, detached chats, messages between chats)
// ---------------------------------------------------------------------------

/// As the agent of `chat` calls one of Turnout's tools (on `node`, where it works).
async fn tool(
    h: &H,
    node: NodeId,
    chat: BlockId,
    name: &str,
    call: &str,
    args: Value,
) -> Result<String, RpcError> {
    let req = DaemonRequest::AgentTool {
        block_id: chat,
        tool: name.into(),
        call: call.into(),
        args: Json(args),
    };
    match h.sched.on_request(node, req).await? {
        HubResponse::Overview(s) => Ok(s),
        other => panic!("{other:?}"),
    }
}

/// The id in "Started chat <id> ...".
fn started(text: &str) -> BlockId {
    let id = text
        .split("chat ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    id.parse().unwrap()
}

async fn running_chat(h: &H, p: ProjectId, node: NodeId, branch: &str) -> Block {
    let b = h.new_block(p, branch, Some(node)).await;
    h.next_start().await;
    assert_eq!(h.block(b.id).await.status, BlockStatus::Running);
    b
}

async fn prompts_of(h: &H, id: BlockId) -> Vec<String> {
    for _ in 0..300 {
        let starts = h.mock.starts();
        if let Some((_, s)) = starts.into_iter().find(|(_, s)| s.block.id == id) {
            return s.prompts.into_iter().map(|m| m.text).collect();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{id} was not started");
}

#[tokio::test]
async fn a_subagent_works_beside_its_parent_and_reports_when_the_parent_is_idle() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;

    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "c1",
        json!({"task": "look at the parser", "title": "Parser"}),
    )
    .await
    .unwrap();
    let child = started(&said);
    let c = h.block(child).await;
    assert_eq!(c.branch, "feat/x", "the same branch and folder: {said}");
    assert_eq!(
        c.started_by.as_ref().map(|s| (s.chat, s.detached)),
        Some((parent.id, false))
    );
    assert_eq!(c.title, "Parser");
    assert_eq!(c.harness, parent.harness);
    // Its first message is the task, from the chat that started it, and not the user's.
    let starts = h.mock.starts();
    let spec = &starts.iter().find(|(_, s)| s.block.id == child).unwrap().1;
    assert_eq!(spec.prompts.len(), 1);
    assert!(
        spec.prompts[0].text.contains("look at the parser"),
        "{:?}",
        spec.prompts
    );
    assert!(spec.prompts[0].text.contains("Not from the user"));
    let seen = |e: &SessionEvent| matches!(&e.payload, SessionPayload::AgentMessage { from, to, .. } if *from == parent.id && *to == child);
    assert!(h.events(child).await.iter().any(seen));
    assert!(
        h.events(parent.id).await.iter().any(seen),
        "recorded in both"
    );

    // The same call starts no second chat.
    let again = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "c1",
        json!({"task": "look at the parser"}),
    )
    .await
    .unwrap();
    assert!(again.starts_with("Started already"), "{again}");
    assert!(!h.block(parent.id).await.family_paused);

    // It answers. The parent is at work: the report waits for the end of its turn.
    h.answers(node, child, HarnessKind::ClaudeCode, "found it: line 12")
        .await;
    h.status(node, child, BlockStatus::Completed).await;
    assert!(h.mock.starts().is_empty());
    assert!(!h.events(parent.id).await.iter().any(|e| matches!(
        &e.payload,
        SessionPayload::AgentMessage {
            kind: turnout_protocol::model::AgentMessageKind::Report,
            ..
        }
    )));

    h.status(node, parent.id, BlockStatus::Completed).await;
    let said = prompts_of(&h, parent.id).await;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("found it: line 12") && said[0].contains("Report from the chat"),
        "{said:?}"
    );
    assert_eq!(
        h.block(parent.id).await.status,
        BlockStatus::Running,
        "woken"
    );
}

#[tokio::test]
async fn wait_wakes_the_parent_once_with_everything() {
    let h = harness().await;
    h.sched
        .set_agent_wait(std::time::Duration::from_millis(100));
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let a = started(
        &tool(&h, node, parent.id, "spawn", "a", json!({"task": "A"}))
            .await
            .unwrap(),
    );
    let b = started(
        &tool(
            &h,
            node,
            parent.id,
            "spawn",
            "b",
            json!({"task": "B", "agent": "other"}),
        )
        .await
        .unwrap(),
    );
    assert_ne!(
        h.block(a).await.harness,
        h.block(b).await.harness,
        "another agent"
    );
    h.mock.take();

    let out = tool(&h, node, parent.id, "wait", "w", json!({}))
        .await
        .unwrap();
    assert!(out.contains("End your turn"), "{out}");
    h.status(node, parent.id, BlockStatus::Completed).await;
    assert_eq!(
        h.block(parent.id).await.status,
        BlockStatus::Completed,
        "waits for them"
    );

    h.answers(node, a, HarnessKind::ClaudeCode, "A is done")
        .await;
    h.status(node, a, BlockStatus::Completed).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        h.mock.starts().iter().all(|(_, s)| s.block.id != parent.id),
        "not woken for one of two"
    );
    assert_eq!(h.block(parent.id).await.status, BlockStatus::Completed);

    h.answers(node, b, HarnessKind::Codex, "B is done").await;
    h.status(node, b, BlockStatus::Completed).await;
    let said = prompts_of(&h, parent.id).await;
    assert_eq!(said.len(), 2, "one wake-up, both reports: {said:?}");
    assert!(said[0].contains("A is done") && said[1].contains("B is done"));
}

#[tokio::test]
async fn wait_hands_over_what_is_done_and_it_is_not_told_twice() {
    let h = harness().await;
    h.sched
        .set_agent_wait(std::time::Duration::from_millis(100));
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let a = started(
        &tool(&h, node, parent.id, "spawn", "a", json!({"task": "A"}))
            .await
            .unwrap(),
    );
    h.answers(node, a, HarnessKind::ClaudeCode, "A is done")
        .await;
    h.status(node, a, BlockStatus::Completed).await;
    let out = tool(
        &h,
        node,
        parent.id,
        "wait",
        "w",
        json!({"chats": [a.to_string()]}),
    )
    .await
    .unwrap();
    assert!(out.contains("A is done"), "{out}");
    h.mock.take();
    h.status(node, parent.id, BlockStatus::Completed).await;
    assert_eq!(
        h.block(parent.id).await.status,
        BlockStatus::Completed,
        "nothing is left to tell"
    );
    assert!(h.mock.starts().is_empty());
    let none = tool(&h, node, parent.id, "wait", "w2", json!({})).await;
    assert!(none.is_err() || none.unwrap().contains("no subagents"));
}

#[tokio::test]
async fn an_agent_writes_to_idle_and_working_chats_and_reads_any_chat_of_the_project() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let me = running_chat(&h, p, node, "feat/x").await;
    // The user's chats: one finished, one at work.
    let idle = h.new_block(p, "main", Some(node)).await;
    h.next_start().await;
    h.answers(
        node,
        idle.id,
        HarnessKind::ClaudeCode,
        "the docs are updated",
    )
    .await;
    h.status(node, idle.id, BlockStatus::Completed).await;
    let busy = running_chat(&h, p, node, "feat/y").await;

    let seen = tool(
        &h,
        node,
        me.id,
        "read",
        "r",
        json!({"chat": idle.id.to_string()}),
    )
    .await
    .unwrap();
    assert!(
        seen.contains("the docs are updated") && seen.contains("Started by: the user"),
        "{seen}"
    );
    let full = tool(
        &h,
        node,
        me.id,
        "read",
        "r2",
        json!({"chat": idle.id.to_string(), "full": true}),
    )
    .await
    .unwrap();
    assert!(
        full.contains("Conversation") && full.contains("do it"),
        "{full}"
    );
    let list = tool(&h, node, me.id, "chats", "l", json!({}))
        .await
        .unwrap();
    assert!(
        list.contains(&idle.id.to_string()) && list.contains(&busy.id.to_string()),
        "{list}"
    );
    assert!(!list.contains(&me.id.to_string()), "not itself");

    let out = tool(
        &h,
        node,
        me.id,
        "message",
        "m1",
        json!({"to": idle.id.to_string(), "text": "please also fix the readme"}),
    )
    .await
    .unwrap();
    assert!(out.contains("started a turn"), "{out}");
    let said = prompts_of(&h, idle.id).await;
    assert!(
        said[0].contains("please also fix the readme") && said[0].contains("Not from the user"),
        "{said:?}"
    );

    let out = tool(
        &h,
        node,
        me.id,
        "message",
        "m2",
        json!({"to": busy.id.to_string(), "text": "heads up: parser moved"}),
    )
    .await
    .unwrap();
    assert!(out.contains("queued") || out.contains("steered"), "{out}");
    if out.contains("queued") {
        h.status(node, busy.id, BlockStatus::Completed).await;
        let said = prompts_of(&h, busy.id).await;
        assert!(said[0].contains("heads up: parser moved"), "{said:?}");
    }
    // It never answers a question for the user: an unanswered one is still open.
    let bad = tool(
        &h,
        node,
        me.id,
        "message",
        "m3",
        json!({"to": "nonsense", "text": "x"}),
    )
    .await;
    assert!(bad.is_err());
    let own = tool(
        &h,
        node,
        me.id,
        "message",
        "m4",
        json!({"to": "parent", "text": "x"}),
    )
    .await;
    assert!(own.is_err(), "nobody started it");
}

#[tokio::test]
async fn a_subagent_on_a_new_branch_and_a_detached_chat() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;

    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "n",
        json!({"task": "try the other approach", "title": "Other approach", "branch": "new"}),
    )
    .await
    .unwrap();
    let child = h.block(started(&said)).await;
    assert_eq!(child.branch, "feat/x-other-approach");
    assert_eq!(child.parent_branch.as_deref(), Some("feat/x"));
    assert!(
        h.state.repos.tip(p, &child.branch).await.unwrap().is_some(),
        "a branch of Turnout's"
    );

    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "d",
        json!({"task": "a chat of its own", "detached": true, "branch": "feat/z"}),
    )
    .await
    .unwrap();
    let det = h.block(started(&said)).await;
    assert_eq!(det.branch, "feat/z");
    assert_eq!(det.started_by.as_ref().map(|s| s.detached), Some(true));
    assert!(said.contains("chat of its own"));
    // Its end is nobody's report.
    h.answers(node, det.id, HarnessKind::ClaudeCode, "done")
        .await;
    h.status(node, det.id, BlockStatus::Completed).await;
    h.status(node, parent.id, BlockStatus::Completed).await;
    assert_eq!(h.block(parent.id).await.status, BlockStatus::Completed);
    // Both are in the project's graph.
    let g = turnout_hub::branches::graph(
        &h.state,
        &db::projects::get(&h.state.db, p).await.unwrap().unwrap(),
    )
    .await
    .unwrap();
    let all: Vec<_> = g.lanes.iter().flat_map(|l| l.blocks.iter()).collect();
    assert!(all.iter().any(|b| b.id == det.id) && all.iter().any(|b| b.id == child.id));
}

#[tokio::test]
async fn stopping_a_chat_stops_what_it_started() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let child = started(
        &tool(&h, node, parent.id, "spawn", "c", json!({"task": "A"}))
            .await
            .unwrap(),
    );
    h.mock.take();
    let grand = started(
        &tool(&h, node, child, "spawn", "g", json!({"task": "B"}))
            .await
            .unwrap(),
    );
    assert_eq!(h.block(grand).await.started_by.unwrap().chat, child);
    // Only what it started.
    let other = running_chat(&h, p, node, "feat/y").await;
    let no = tool(
        &h,
        node,
        parent.id,
        "stop",
        "s0",
        json!({"chat": other.id.to_string()}),
    )
    .await;
    assert!(no.is_err());

    h.sched.cancel(parent.id).await.unwrap();
    for id in [parent.id, child, grand] {
        assert_eq!(h.block(id).await.status, BlockStatus::Stopped, "{id}");
    }
    assert_eq!(h.block(other.id).await.status, BlockStatus::Running);
    // A parent stops one of its own.
    let parent2 = running_chat(&h, p, node, "feat/q").await;
    let kid = started(
        &tool(&h, node, parent2.id, "spawn", "k", json!({"task": "A"}))
            .await
            .unwrap(),
    );
    tool(
        &h,
        node,
        parent2.id,
        "stop",
        "s",
        json!({"chat": kid.to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(h.block(kid).await.status, BlockStatus::Stopped);
    assert_eq!(h.block(parent2.id).await.status, BlockStatus::Running);
}

#[tokio::test]
async fn limits_come_from_the_settings_and_a_busy_family_pauses() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let srv = h.serve().await;
    let (st, set) = srv.get("/settings").await;
    assert_eq!(st, 200);
    assert_eq!(set["agent_limits"]["max_depth"], 3);
    assert_eq!(set["agent_limits"]["max_agent_turns"], 200);
    let (st, _) = srv
        .patch("/settings", json!({"agent_limits": {"max_depth": 1, "max_running_per_chat": 2, "max_per_family": 40, "max_agent_turns": 6}}))
        .await;
    assert_eq!(st, 200);
    let (st, _) = srv.patch("/settings", json!({"agent_limits": {"max_depth": 0, "max_running_per_chat": 2, "max_per_family": 40, "max_agent_turns": 6}})).await;
    assert_eq!(st, 400);

    let parent = running_chat(&h, p, node, "feat/x").await;
    let a = started(
        &tool(&h, node, parent.id, "spawn", "a", json!({"task": "A"}))
            .await
            .unwrap(),
    );
    tool(&h, node, parent.id, "spawn", "b", json!({"task": "B"}))
        .await
        .unwrap();
    let e = tool(&h, node, parent.id, "spawn", "c", json!({"task": "C"}))
        .await
        .unwrap_err();
    assert!(e.message.contains("2 chats working"), "{}", e.message);
    // Depth 1: what it started can't start more.
    let e = tool(&h, node, a, "spawn", "d", json!({"task": "D"}))
        .await
        .unwrap_err();
    assert!(e.message.contains("deep"), "{}", e.message);

    // Turns that agents start (two spawns so far): four messages more, then it pauses.
    let user = h.new_block(p, "main", Some(node)).await;
    h.next_start().await;
    h.status(node, user.id, BlockStatus::Completed).await;
    for i in 0..4 {
        tool(
            &h,
            node,
            parent.id,
            "message",
            &format!("m{i}"),
            json!({"to": user.id.to_string(), "text": format!("hello {i}")}),
        )
        .await
        .unwrap();
    }
    let e = tool(
        &h,
        node,
        parent.id,
        "message",
        "m9",
        json!({"to": user.id.to_string(), "text": "once more"}),
    )
    .await
    .unwrap_err();
    assert!(e.message.contains("paused"), "{}", e.message);
    for id in [parent.id, a] {
        assert!(h.block(id).await.family_paused, "every chat of the family");
    }
    assert!(!h.block(user.id).await.family_paused);

    // The user lets it go on, from any chat of the family.
    let (st, b) = srv
        .post(&format!("/blocks/{a}/family/continue"), json!({}))
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["family_paused"], false);
    assert!(!h.block(parent.id).await.family_paused);
    tool(
        &h,
        node,
        parent.id,
        "message",
        "m10",
        json!({"to": user.id.to_string(), "text": "and on"}),
    )
    .await
    .unwrap();
}

// --- one-shot and persistent subagents, and their branches ---------------------------------

/// Merges `head` into `base` in the Hub's mirror, as a push from a folder would.
async fn merge_in_hub(h: &H, p: ProjectId, head: &str, base: &str) {
    let dir = tempfile::tempdir().unwrap();
    let bare = h.state.repos.bare_path(p).display().to_string();
    let wt = dir.path().join("wt");
    git(dir.path(), &["clone", "-q", &bare, "wt"]).await;
    git(&wt, &["checkout", "-q", base]).await;
    let theirs = format!("origin/{head}");
    git(&wt, &["merge", "-q", "--no-ff", "--no-edit", &theirs]).await;
    git(&wt, &["push", "-q", "origin", base]).await;
}

async fn graph_of(h: &H, p: ProjectId) -> turnout_protocol::api::BranchGraph {
    let project = db::projects::get(&h.state.db, p).await.unwrap().unwrap();
    turnout_hub::branches::graph(&h.state, &project)
        .await
        .unwrap()
}

async fn branch_there(h: &H, p: ProjectId, branch: &str) -> bool {
    h.state.repos.tip(p, branch).await.unwrap().is_some()
}

#[tokio::test]
async fn subagents_are_one_shot_unless_persistent_and_detached_ones_always_are() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let spawn = async |call: &str, args: Value| {
        let said = tool(&h, node, parent.id, "spawn", call, args)
            .await
            .unwrap();
        (h.block(started(&said)).await, said)
    };
    let (one, said) = spawn("a", json!({"task": "A"})).await;
    assert!(said.contains("one-shot"), "{said}");
    let (kept, said) = spawn("b", json!({"task": "B", "persistent": true})).await;
    assert!(said.contains("`message` goes on with it"), "{said}");
    let (det, _) = spawn(
        "c",
        json!({"task": "C", "detached": true, "persistent": false}),
    )
    .await;
    let by = |b: &Block| b.started_by.clone().map(|s| (s.detached, s.persistent));
    assert_eq!(by(&one), Some((false, false)));
    assert_eq!(by(&kept), Some((false, true)));
    assert_eq!(
        by(&det),
        Some((true, true)),
        "detached is always persistent"
    );
    assert_eq!(
        db::agents::get(&h.state.db, one.id)
            .await
            .unwrap()
            .map(|a| a.made_branch),
        Some(None),
        "on the parent's branch: nothing to delete"
    );
    // The API says so too.
    let srv = h.serve().await;
    let (st, b) = srv.get(&format!("/blocks/{}", kept.id)).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["block"]["started_by"]["persistent"], true, "{b}");

    // Finished one-shots can't be written to by agents; persistent ones can.
    for id in [one.id, kept.id] {
        h.answers(node, id, HarnessKind::ClaudeCode, "done").await;
        h.status(node, id, BlockStatus::Completed).await;
    }
    let no = tool(
        &h,
        node,
        parent.id,
        "message",
        "m1",
        json!({"to": one.id.to_string(), "text": "one more thing"}),
    )
    .await
    .unwrap_err();
    assert!(
        no.message.contains("one-shot") && no.message.contains("spawn"),
        "{}",
        no.message
    );
    let all = tool(
        &h,
        node,
        parent.id,
        "message",
        "m2",
        json!({"to": "subagents", "text": "everyone"}),
    )
    .await
    .unwrap();
    assert!(
        all.contains("one-shot") && all.contains("started a turn"),
        "{all}"
    );
    let yes = tool(
        &h,
        node,
        parent.id,
        "message",
        "m3",
        json!({"to": kept.id.to_string(), "text": "and this"}),
    )
    .await;
    assert!(yes.is_ok(), "{yes:?}");
    // A finished one-shot says what it is.
    let list = tool(&h, node, parent.id, "chats", "l", json!({"filter": "mine"}))
        .await
        .unwrap();
    assert!(list.contains("finished (one-shot)"), "{list}");
}

#[tokio::test]
async fn a_one_shot_that_added_nothing_leaves_no_branch_behind() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "n",
        json!({"task": "look around", "title": "Look", "branch": "new"}),
    )
    .await
    .unwrap();
    let child = h.block(started(&said)).await;
    assert_eq!(child.branch, "feat/x-look");
    assert!(branch_there(&h, p, &child.branch).await);
    h.answers(node, child.id, HarnessKind::ClaudeCode, "nothing to change")
        .await;
    h.status(node, child.id, BlockStatus::Completed).await;
    h.until("the branch is deleted", async || {
        !branch_there(&h, p, &child.branch).await
    })
    .await;
    assert!(
        db::deleted::get(&h.state.db, p, &child.branch)
            .await
            .unwrap()
            .is_some()
    );
    // No "deleted" lane; the chat is still there.
    let g = graph_of(&h, p).await;
    assert!(g.lanes.iter().all(|l| l.branch != child.branch));
    assert!(g.cleaned_up.iter().any(|b| b.id == child.id));
    assert_eq!(h.block(child.id).await.status, BlockStatus::Completed);
    // The report said so.
    h.status(node, parent.id, BlockStatus::Completed).await;
    let said = prompts_of(&h, parent.id).await;
    assert!(
        said[0].contains("nothing that isn't in another branch") && said[0].contains("one-shot"),
        "{said:?}"
    );
}

#[tokio::test]
async fn a_one_shot_with_commits_of_its_own_keeps_its_branch_until_they_are_merged() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "n",
        json!({"task": "fix it", "title": "Fix", "branch": "new"}),
    )
    .await
    .unwrap();
    let child = h.block(started(&said)).await;
    push_commit(&h, p, &child.branch, "feat/x", &[("fix.txt", "fixed\n")]).await;
    h.answers(node, child.id, HarnessKind::ClaudeCode, "fixed it")
        .await;
    h.status(node, child.id, BlockStatus::Completed).await;
    h.status(node, parent.id, BlockStatus::Completed).await;
    let said = prompts_of(&h, parent.id).await;
    assert!(
        said[0].contains(&format!("Its branch {} is kept", child.branch))
            && said[0].contains("1 commit is in no other branch"),
        "told once, in the report: {said:?}"
    );
    h.sched.tick().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(branch_there(&h, p, &child.branch).await, "kept");
    let g = graph_of(&h, p).await;
    assert!(g.lanes.iter().any(|l| l.branch == child.branch));
    let notes = h.events(parent.id).await;
    let told = notes
        .iter()
        .filter(|e| matches!(&e.payload, SessionPayload::AgentMessage { text, .. } if text.contains("is kept")))
        .count();
    assert_eq!(told, 1, "only once");

    // Merged: nothing would be lost now.
    merge_in_hub(&h, p, &child.branch, "feat/x").await;
    h.until("the merged branch is deleted", async || {
        h.sched.tick().await.unwrap();
        !branch_there(&h, p, &child.branch).await
    })
    .await;
    assert!(branch_there(&h, p, "feat/x").await);
}

#[tokio::test]
async fn persistent_subagents_keep_their_branch() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    let parent = running_chat(&h, p, node, "feat/x").await;
    let said = tool(
        &h,
        node,
        parent.id,
        "spawn",
        "n",
        json!({"task": "stay", "title": "Stay", "branch": "new", "persistent": true}),
    )
    .await
    .unwrap();
    let child = h.block(started(&said)).await;
    h.answers(node, child.id, HarnessKind::ClaudeCode, "done")
        .await;
    h.status(node, child.id, BlockStatus::Completed).await;
    for _ in 0..3 {
        h.sched.tick().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(branch_there(&h, p, &child.branch).await);
    let g = graph_of(&h, p).await;
    assert!(g.lanes.iter().any(|l| l.branch == child.branch));
    assert!(g.cleaned_up.is_empty());
}

#[tokio::test]
async fn chat_that_was_working_when_its_branch_merged_stays_a_chat() {
    let h = harness().await;
    let n = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    let working = h.new_block(p, "feat/x", Some(n)).await;
    let beside = h.new_block(p, "main", Some(n)).await; // moved here: sits on main
    let merge = turnout_protocol::api::BranchMerge {
        head: "feat/x".into(),
        base: "main".into(),
        commit: tip.clone(),
        merged_at: now_ms(),
        block_id: None,
    };
    db::merges::insert(&h.state.db, p, &tip, &merge)
        .await
        .unwrap();
    h.status(n, working.id, BlockStatus::Completed).await;
    h.status(n, beside.id, BlockStatus::Completed).await;
    assert_eq!(h.block(working.id).await.status, BlockStatus::Completed);
    assert_eq!(h.block(beside.id).await.status, BlockStatus::Completed);
}

// ---- merged is not over; archiving is a choice -----------------------------------------------

#[tokio::test]
async fn a_merged_branch_goes_on_and_merges_again_with_a_curve_of_its_own() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    push_commit(&h, p, "feat", "main", &[("b.txt", "b\n")]).await;
    let chat = h.new_block(p, "feat", Some(node)).await;
    h.status(node, chat.id, BlockStatus::Completed).await;
    let url = format!("/projects/{p}/branches/merge");
    let go = json!({"heads": ["feat"], "base": "main"});

    let (_, r) = s.post(&url, go.clone()).await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    let feat = lane(&g, "feat");
    assert_eq!(feat["merged_into"]["base"], "main");
    assert_eq!(feat["merges"].as_array().unwrap().len(), 1);
    assert_eq!(feat["archived_at"], Value::Null, "merging archives nothing");

    // The chat is a chat: it takes messages and runs again.
    assert_eq!(h.block(chat.id).await.status, BlockStatus::Completed);
    h.sched
        .prompt(chat.id, "and one more".into(), vec![], None)
        .await
        .unwrap();
    h.status(node, chat.id, BlockStatus::Completed).await;

    // New commits: not merged any more (ahead again), the first merge is still on record.
    push_commit(&h, p, "feat", "main", &[("c.txt", "c\n")]).await;
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    let feat = lane(&g, "feat");
    assert_eq!(feat["merged_into"], Value::Null);
    assert_eq!(feat["merges"].as_array().unwrap().len(), 1);

    // Merged a second time: a second curve.
    let (_, r) = s.post(&url, go).await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    let feat = lane(&g, "feat");
    assert_eq!(feat["merges"].as_array().unwrap().len(), 2, "{feat}");
    assert_eq!(feat["merged_into"]["base"], "main");
    // Bringing main into feat is an update, not a merge of main.
    let (_, r) = s
        .post(&url, json!({"heads": ["main"], "base": "feat"}))
        .await;
    assert_ne!(r["outcome"], "conflicts", "{r}");
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    assert_eq!(lane(&g, "main")["merges"], json!([]));
}

fn archived(g: &Value, branch: &str) -> bool {
    !lane(g, branch)["archived_at"].is_null()
}

#[tokio::test]
async fn archiving_puts_a_branch_away_and_work_brings_it_back() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    let node = h.runner("laptop").await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    push_commit(&h, p, "feat", "main", &[("b.txt", "b\n")]).await;
    push_commit(&h, p, "other", "main", &[("o.txt", "o\n")]).await;
    let chat = h.new_block(p, "feat", Some(node)).await;
    h.status(node, chat.id, BlockStatus::Completed).await;
    let put = |branches: Value, archived: bool| {
        let s = &s;
        async move {
            s.put_json(
                &format!("/projects/{p}/branches/archive"),
                json!({"branches": branches, "archived": archived}),
            )
            .await
        }
    };
    let graph = || async { s.get(&format!("/projects/{p}/graph")).await.1 };

    // Merging with the option archives what went in; without it nothing happens to the branch.
    let url = format!("/projects/{p}/branches/merge");
    s.post(&url, json!({"heads": ["other"], "base": "main"}))
        .await;
    assert!(!archived(&graph().await, "other"));
    let (_, r) = s
        .post(
            &url,
            json!({"heads": ["feat"], "base": "main", "archive": true}),
        )
        .await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let g = graph().await;
    assert!(archived(&g, "feat"), "{}", lane(&g, "feat"));
    assert!(!archived(&g, "other"));
    // Not deleted: ref, history and chats are there.
    assert!(h.state.repos.tip(p, "feat").await.unwrap().is_some());
    assert_eq!(lane(&g, "feat")["blocks"].as_array().unwrap().len(), 1);

    // Back by hand, and away again by hand.
    assert_eq!(put(json!(["feat"]), false).await.0, 204);
    assert!(!archived(&graph().await, "feat"));
    assert_eq!(put(json!(["feat", "other"]), true).await.0, 204);
    let g = graph().await;
    assert!(archived(&g, "feat") && archived(&g, "other"));

    // A message to a chat there brings it back; so does a commit.
    h.sched
        .prompt(chat.id, "again".into(), vec![], None)
        .await
        .unwrap();
    h.status(node, chat.id, BlockStatus::Completed).await;
    let g = graph().await;
    assert!(!archived(&g, "feat") && archived(&g, "other"));
    push_commit(&h, p, "other", "main", &[("o2.txt", "o\n")]).await;
    assert!(!archived(&graph().await, "other"));

    // Refused: the default branch, a branch that doesn't exist, one with a chat at work, uncommitted
    // work; and then nothing changes for the others in the same request.
    assert_eq!(put(json!(["main"]), true).await.0, 409);
    assert_eq!(put(json!(["nope"]), true).await.0, 404);
    h.sched
        .prompt(chat.id, "work".into(), vec![], None)
        .await
        .unwrap();
    let (st, e) = put(json!(["other", "feat"]), true).await;
    assert_eq!(st, 409, "{e}");
    assert!(!archived(&graph().await, "other"), "all or nothing");
    h.status(node, chat.id, BlockStatus::Completed).await;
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
    assert_eq!(put(json!(["feat"]), true).await.0, 409);
}

#[tokio::test]
async fn the_default_branch_is_never_archived() {
    let h = harness().await;
    let s = h.serve().await;
    let p = api_project(&s).await;
    push_commit(&h, p, "main", "main", &[("a.txt", "one\n")]).await;
    // A row that archived it before it was the default branch (or by hand) counts for nothing.
    db::archive::set(&h.state.db, p, "main", None, 1)
        .await
        .unwrap();
    let (_, g) = s.get(&format!("/projects/{p}/graph")).await;
    assert!(!archived(&g, "main"));
    assert!(
        db::archive::get(&h.state.db, p, "main")
            .await
            .unwrap()
            .is_none(),
        "the stale row is gone"
    );
}

#[tokio::test]
async fn agents_archive_through_the_tool_with_the_same_rules() {
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, tip) = repo_project(&h).await;
    h.state
        .repos
        .create_branch(p, "old", &tip, false)
        .await
        .unwrap();
    let me = running_chat(&h, p, node, "feat/x").await;
    let call = |n: &'static str, branch: &'static str| {
        let h = &h;
        async move { tool(h, node, me.id, n, "c", json!({"branch": branch})).await }
    };

    assert!(
        call("archive_branch", "main").await.is_err(),
        "the default branch"
    );
    let own = call("archive_branch", "feat/x").await.unwrap_err();
    assert!(own.message.contains("working on"), "{}", own.message);
    assert!(call("archive_branch", "nope").await.is_err());
    let said = call("archive_branch", "old").await.unwrap();
    assert!(said.contains("archived"), "{said}");
    assert!(
        graph_of(&h, p)
            .await
            .lanes
            .iter()
            .any(|l| l.branch == "old" && l.archived_at.is_some())
    );
    let overview = match h
        .sched
        .on_request(node, DaemonRequest::Overview { block_id: me.id })
        .await
        .unwrap()
    {
        HubResponse::Overview(s) => s,
        other => panic!("{other:?}"),
    };
    assert!(overview.contains("old, archived"), "{overview}");
    call("unarchive_branch", "old").await.unwrap();
    assert!(
        graph_of(&h, p)
            .await
            .lanes
            .iter()
            .all(|l| l.archived_at.is_none())
    );

    // Another chat at work on it: refused. A chat in a sandbox may only touch its family's branches.
    let other = running_chat(&h, p, node, "old").await;
    assert!(
        call("archive_branch", "old")
            .await
            .unwrap_err()
            .message
            .contains("working on")
    );
    h.status(node, other.id, BlockStatus::Completed).await;
    db::blocks::set_sandbox_only(&h.state.db, me.id, true)
        .await
        .unwrap();
    assert!(
        call("archive_branch", "old").await.is_err(),
        "a sandbox's chat, someone else's branch"
    );
}

// ---------------------------------------------------------------------------
// The chat's browser
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_chats_browser_is_kept_for_its_node_only() {
    use turnout_protocol::browser::BrowserState;
    let h = harness().await;
    let srv = h.serve().await;
    let (n1, n2) = (h.runner("n1").await, h.runner("n2").await);
    let p = h.project().await;
    let b = h.new_block(p, "main", Some(n1)).await;
    let mut rx = h.state.events.subscribe();
    let state = |url: &str, taken_over| BrowserState {
        url: url.into(),
        title: "App".into(),
        taken_over,
    };
    let report = |n, s: Option<BrowserState>| {
        h.sched.on_event(
            n,
            DaemonEvent::Browser {
                block_id: b.id,
                state: s,
            },
        )
    };
    report(n1, Some(state("http://localhost:3000/", false))).await;
    report(n1, Some(state("http://localhost:3000/", false))).await; // same: no news
    report(n2, Some(state("http://evil/", false))).await; // not its chat
    let mut sent = vec![];
    while let Ok(e) = rx.try_recv() {
        if let Some(ServerEvent::BrowserChanged { state, .. }) = e.event() {
            sent.push(state.clone());
        }
    }
    assert_eq!(sent, vec![Some(state("http://localhost:3000/", false))]);
    let detail = srv.get(&format!("/blocks/{}", b.id)).await.1;
    assert_eq!(detail["browser"]["url"], "http://localhost:3000/");
    assert_eq!(detail["browser"]["taken_over"], false);

    report(n1, Some(state("http://localhost:3000/", true))).await;
    assert!(h.state.browsers.of(b.id).unwrap().taken_over);
    report(n2, None).await; // not its chat
    assert!(h.state.browsers.of(b.id).is_some());

    h.sched.node_disconnected(n1).await;
    assert!(h.state.browsers.of(b.id).is_none());
    let mut closed = false;
    while let Ok(e) = rx.try_recv() {
        closed |= matches!(
            e.event(),
            Some(ServerEvent::BrowserChanged { state: None, .. })
        );
    }
    assert!(closed);
}

// ---------------------------------------------------------------------------
// Chat titles
// ---------------------------------------------------------------------------

async fn title_of(h: &H, id: BlockId) -> (String, turnout_protocol::model::TitleSource) {
    let b = h.block(id).await;
    let source = db::blocks::title_source(&h.state.db, id).await.unwrap();
    (b.title, source.unwrap())
}

async fn titled(h: &H, id: BlockId, want: &str) {
    for _ in 0..300 {
        if h.block(id).await.title == want {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the title is still {:?}", h.block(id).await.title);
}

#[tokio::test]
async fn a_chat_is_named_by_a_helper_after_its_first_message_until_the_user_renames_it() {
    use turnout_protocol::model::TitleSource as T;
    let h = harness().await;
    let s = h.serve().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;
    *h.mock.title.lock().unwrap() = Some("\"Fix login redirect loop.\"".into());

    // The cut-down message is the placeholder; the node's one-shot names it.
    let chat = h
        .sched
        .create_block(NewBlock {
            title_source: T::Prompt,
            title: "the login page keeps redirecting me".into(),
            prompt: Some("the login page keeps redirecting me to itself, please look".into()),
            ..nb(p, "feat/login", Some(node), vec![])
        })
        .await
        .unwrap();
    titled(&h, chat.id, "Fix login redirect loop").await;
    assert_eq!(title_of(&h, chat.id).await.1, T::Helper);
    let sent = h.mock.take();
    assert!(
        sent.iter().any(|(n, r)| matches!(r,
            HubRequest::SuggestChatTitle { prompt, harness: HarnessKind::ClaudeCode, .. }
                if *n == node && prompt.contains("keeps redirecting"))),
        "{sent:?}"
    );

    // The agent's own title is better than the helper's.
    h.sched
        .on_event(
            node,
            DaemonEvent::ChatTitle {
                block_id: chat.id,
                title: "Login redirect bug".into(),
            },
        )
        .await;
    assert_eq!(
        title_of(&h, chat.id).await,
        ("Login redirect bug".to_owned(), T::Agent)
    );

    // The user's name beats everything automatic, now and later.
    let (st, b) = s
        .patch(
            &format!("/blocks/{}", chat.id),
            json!({"title": "  My name  "}),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["title"], "My name");
    assert_eq!(title_of(&h, chat.id).await, ("My name".to_owned(), T::User));
    h.sched
        .on_event(
            node,
            DaemonEvent::ChatTitle {
                block_id: chat.id,
                title: "Agent again".into(),
            },
        )
        .await;
    *h.mock.title.lock().unwrap() = Some("Helper again".into());
    h.sched.name_now(chat.id, "anything").await.unwrap();
    assert_eq!(title_of(&h, chat.id).await, ("My name".to_owned(), T::User));
    let (st, _) = s
        .patch(&format!("/blocks/{}", chat.id), json!({"title": "  "}))
        .await;
    assert_eq!(st, 400, "empty is refused");
}

#[tokio::test]
async fn a_helper_that_fails_leaves_the_placeholder_and_turnout_named_chats_keep_their_names() {
    use turnout_protocol::model::TitleSource as T;
    let h = harness().await;
    let node = h.runner("laptop").await;
    let (p, _) = repo_project(&h).await;

    // Nothing came back: the placeholder stays, and is not asked for again by the next message.
    *h.mock.title.lock().unwrap() = None;
    let chat = h
        .sched
        .create_block(NewBlock {
            title_source: T::Prompt,
            title: "placeholder".into(),
            ..nb(p, "feat/x", Some(node), vec![])
        })
        .await
        .unwrap();
    for _ in 0..100 {
        if h.mock
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(_, r)| matches!(r, HubRequest::SuggestChatTitle { .. }))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        title_of(&h, chat.id).await,
        ("placeholder".to_owned(), T::Prompt)
    );
    h.mock.take();
    h.sched
        .prompt(chat.id, "a second message".into(), vec![], None)
        .await
        .ok();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !h.mock
            .take()
            .iter()
            .any(|(_, r)| matches!(r, HubRequest::SuggestChatTitle { .. })),
        "only the first message names the chat"
    );

    // A chat another chat started, with the name it gave: neither the agent's session nor the
    // helper changes it.
    *h.mock.title.lock().unwrap() = Some("Helper".into());
    let parent = running_chat(&h, p, node, "feat/y").await;
    let child = started(
        &tool(
            &h,
            node,
            parent.id,
            "spawn",
            "a",
            json!({"task": "Look at the parser", "title": "Parser look"}),
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        title_of(&h, child).await,
        ("Parser look".to_owned(), T::Turnout)
    );
    h.sched
        .on_event(
            node,
            DaemonEvent::ChatTitle {
                block_id: child,
                title: "Something else".into(),
            },
        )
        .await;
    h.sched.name_now(child, "Look at the parser").await.unwrap();
    assert_eq!(
        title_of(&h, child).await,
        ("Parser look".to_owned(), T::Turnout)
    );
}
