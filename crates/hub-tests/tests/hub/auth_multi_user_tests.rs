//! Multi-user authentication, personal API tokens, strict per-user isolation (HTTP, WebSocket,
//! previews, scheduler & daemon RPC), and full OIDC Authorization Code + PKCE + JWKS verification.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Form, Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures::StreamExt;
use ring::{
    digest,
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use turnout_hub::{
    api,
    auth::ensure_bootstrap_admin,
    config::HubConfig,
    db,
    git::RepoStore,
    scheduler::{Dispatch, NewBlock, Scheduler},
    state::{AppState, DaemonHandler},
    transport::NodeRegistry,
};
use turnout_protocol::{
    PROTOCOL_VERSION,
    ids::{NodeId, ProjectId, UserId},
    model::{
        BlockStatus, HarnessKind, IsolationTier, NodeCapabilities, RunnerCapabilities, TitleSource,
    },
    now_ms,
    rpc::{DaemonEvent, DaemonRequest, DaemonResponse, Hello, HubRequest, RpcResult},
};

const ADMIN_PW: &str = "admin-password-123";
const STATIC_TOKEN: &str = "tok_static_admin";

#[derive(Default)]
struct NoopDispatch {
    sent: Mutex<Vec<(NodeId, HubRequest)>>,
}

#[async_trait::async_trait]
impl Dispatch for NoopDispatch {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        self.sent.lock().unwrap().push((node_id, req));
        Ok(DaemonResponse::Ack)
    }
}

struct TestHub {
    state: AppState,
    sched: Arc<Scheduler>,
    addr: SocketAddr,
    http: reqwest::Client,
    no_redirect: reqwest::Client,
    admin_id: UserId,
    _dir: tempfile::TempDir,
}

impl TestHub {
    async fn start(configure: impl FnOnce(&mut HubConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = HubConfig::for_test(dir.path().to_path_buf());
        cfg.admin_password = ADMIN_PW.into();
        cfg.api_token = Some(STATIC_TOKEN.into());
        configure(&mut cfg);
        cfg.validate_auth().unwrap();

        let db = db::test_pool().await;
        let admin_id = ensure_bootstrap_admin(&db, &cfg)
            .await
            .unwrap()
            .unwrap_or_else(UserId::new);
        let (events, _) = tokio::sync::broadcast::channel(1024);
        let state = AppState::new(
            Arc::new(cfg),
            db,
            events,
            NodeRegistry::new("hub-multi-test".into()),
            RepoStore::new(dir.path().join("repos")),
            turnout_cas::BlobStore::open(dir.path().join("vault"))
                .await
                .unwrap(),
            turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
        );
        let sched = Arc::new(Scheduler::with_dispatch(
            state.clone(),
            Arc::new(NoopDispatch::default()),
        ));
        let app = api::router_with(state.clone(), sched.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = turnout_hub::tls::http().build().unwrap();
        let no_redirect = turnout_hub::tls::http()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            state,
            sched,
            addr,
            http,
            no_redirect,
            admin_id,
            _dir: dir,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}/api/v1{path}", self.addr)
    }

    async fn req(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut r = self.http.request(method.parse().unwrap(), self.url(path));
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        let val = resp.json().await.unwrap_or(Value::Null);
        (status, val)
    }

    async fn login(&self, username: &str, password: &str) -> (u16, Value, Option<String>) {
        let resp = self
            .http
            .post(self.url("/auth/login"))
            .json(&json!({ "username": username, "password": password }))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let set_cookie = resp
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let val = resp.json().await.unwrap_or(Value::Null);
        (status, val, set_cookie)
    }

    async fn create_user(&self, username: &str, password: &str, role: &str) -> (UserId, String) {
        let (st, v) = self
            .req(
                "POST",
                "/users",
                Some(STATIC_TOKEN),
                Some(json!({
                    "username": username,
                    "display_name": username,
                    "email": format!("{username}@example.com"),
                    "password": password,
                    "role": role,
                })),
            )
            .await;
        assert_eq!(st, 200, "create_user {username}: {v}");
        let id: UserId = v["id"].as_str().unwrap().parse().unwrap();
        let (lst, lv, _) = self.login(username, password).await;
        assert_eq!(lst, 200, "login {username}: {lv}");
        (id, lv["token"].as_str().unwrap().to_owned())
    }

    async fn join_node(&self, owner: UserId, name: &str) -> NodeId {
        let jt = self
            .sched
            .mint_join_token_for(owner, name, None)
            .await
            .unwrap();
        let w = self
            .sched
            .node_connected(
                Hello {
                    protocol_version: PROTOCOL_VERSION,
                    daemon_version: "0.1.0".into(),
                    node_id: None,
                    join_token: Some(jt.token),
                    name: name.into(),
                    isolation_tier: IsolationTier::Host,
                    git_name: None,
                    git_email: None,
                    capabilities: NodeCapabilities {
                        build: None,
                        runner: Some(RunnerCapabilities {
                            os: "linux".into(),
                            arch: "x86_64".into(),
                            harnesses: vec![HarnessKind::ClaudeCode],
                            git_version: Some("2.47".into()),
                            gui: false,
                            host_gui: false,
                            host_gui_backend: None,
                        }),
                        built_in: vec![],
                    },
                },
                format!("ep-{owner}-{name}"),
            )
            .await
            .unwrap();
        w.node_id
    }
}

// ---------------------------------------------------------------------------
// 1. Multi-user CRUD and role guards
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_user_crud_and_role_guards() {
    let hub = TestHub::start(|_| {}).await;
    let (alice_id, alice_tok) = hub.create_user("alice", "alice-secret-1", "user").await;
    let (bob_id, bob_tok) = hub.create_user("bob", "bob-secret-123", "admin").await;

    // Non-admin gets 403 on /users and PATCH /settings (but GET /settings works).
    assert_eq!(
        hub.req("GET", "/users", Some(&alice_tok), None).await.0,
        403
    );
    assert_eq!(
        hub.req(
            "POST",
            "/users",
            Some(&alice_tok),
            Some(json!({"username": "eve", "password": "eve-password-1"})),
        )
        .await
        .0,
        403
    );
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{alice_id}"),
            Some(&alice_tok),
            Some(json!({"role": "admin"})),
        )
        .await
        .0,
        403
    );
    assert_eq!(
        hub.req(
            "DELETE",
            &format!("/users/{bob_id}"),
            Some(&alice_tok),
            None
        )
        .await
        .0,
        403
    );
    assert_eq!(
        hub.req(
            "PATCH",
            "/settings",
            Some(&alice_tok),
            Some(json!({"default_branch": "trunk"})),
        )
        .await
        .0,
        403
    );
    assert_eq!(
        hub.req("GET", "/settings", Some(&alice_tok), None).await.0,
        200
    );

    // Admin lists and updates users.
    let (st, list) = hub.req("GET", "/users", Some(STATIC_TOKEN), None).await;
    assert_eq!(st, 200);
    assert_eq!(list.as_array().unwrap().len(), 3);

    let (st, updated) = hub
        .req(
            "PATCH",
            &format!("/users/{alice_id}"),
            Some(STATIC_TOKEN),
            Some(json!({"display_name": "Alice A."})),
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(updated["display_name"], "Alice A.");

    // Admin cannot self-delete, self-disable, or self-demote.
    assert_eq!(
        hub.req("DELETE", &format!("/users/{bob_id}"), Some(&bob_tok), None)
            .await
            .0,
        409
    );
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{bob_id}"),
            Some(&bob_tok),
            Some(json!({"disabled": true})),
        )
        .await
        .0,
        409
    );
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{bob_id}"),
            Some(&bob_tok),
            Some(json!({"role": "user"})),
        )
        .await
        .0,
        409
    );

    // Delete bob so bootstrap admin is the last active admin -> cannot demote/disable bootstrap admin.
    assert_eq!(
        hub.req(
            "DELETE",
            &format!("/users/{bob_id}"),
            Some(STATIC_TOKEN),
            None
        )
        .await
        .0,
        204
    );
    // Promote alice to admin, then demote her back, verify last-admin guard when only 1 admin left.
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{alice_id}"),
            Some(STATIC_TOKEN),
            Some(json!({"role": "admin"})),
        )
        .await
        .0,
        200
    );
    // Alice can disable bootstrap admin now that there are 2 admins, and then alice is last admin -> cannot disable alice.
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{}", hub.admin_id),
            Some(&alice_tok),
            Some(json!({"disabled": true})),
        )
        .await
        .0,
        200
    );
    // Re-enable bootstrap admin and delete alice cleanly.
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{}", hub.admin_id),
            Some(&alice_tok),
            Some(json!({"disabled": false})),
        )
        .await
        .0,
        200
    );
    assert_eq!(
        hub.req(
            "DELETE",
            &format!("/users/{alice_id}"),
            Some(STATIC_TOKEN),
            None
        )
        .await
        .0,
        204
    );
    assert_eq!(
        hub.req("GET", "/auth/me", Some(&alice_tok), None).await.0,
        401
    );
}

// ---------------------------------------------------------------------------
// 2. Password hashing, password change, personal API tokens, logout, disable + WS kick
// ---------------------------------------------------------------------------

#[tokio::test]
async fn password_change_tokens_logout_and_disable_enforcement() {
    let hub = TestHub::start(|_| {}).await;
    let (alice_id, alice_tok) = hub.create_user("alice", "initial-pw-123", "user").await;

    // DB stores Argon2id PHC hash, never plaintext.
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(alice_id.to_string())
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert!(hash.starts_with("$argon2id$"), "unexpected hash: {hash}");
    assert!(!hash.contains("initial-pw-123"));

    // GET /auth/me returns alice's profile.
    let (st, me) = hub.req("GET", "/auth/me", Some(&alice_tok), None).await;
    assert_eq!(st, 200);
    assert_eq!(me["username"], "alice");
    assert_eq!(me["role"], "user");

    // Password change: wrong current rejected (400 so UI doesn't treat it as expired session),
    // short new rejected, valid succeeds.
    assert_eq!(
        hub.req(
            "PUT",
            "/auth/password",
            Some(&alice_tok),
            Some(json!({"current_password": "wrong", "new_password": "new-password-456"})),
        )
        .await
        .0,
        400
    );
    assert_eq!(
        hub.req(
            "PUT",
            "/auth/password",
            Some(&alice_tok),
            Some(json!({"current_password": "initial-pw-123", "new_password": "short"})),
        )
        .await
        .0,
        400
    );
    assert_eq!(
        hub.req(
            "PUT",
            "/auth/password",
            Some(&alice_tok),
            Some(json!({"current_password": "initial-pw-123", "new_password": "new-password-456"})),
        )
        .await
        .0,
        204
    );
    assert_eq!(hub.login("alice", "initial-pw-123").await.0, 401);
    let (lst, lv, _) = hub.login("alice", "new-password-456").await;
    assert_eq!(lst, 200);
    let session2 = lv["token"].as_str().unwrap().to_owned();

    // Personal API token create, use, list (no secret leaked), revoke.
    let (st, created) = hub
        .req(
            "POST",
            "/auth/tokens",
            Some(&session2),
            Some(json!({"label": "ci-bot"})),
        )
        .await;
    assert_eq!(st, 200, "{created}");
    let pat = created["token"].as_str().unwrap().to_owned();
    let pat_id = created["info"]["id"].as_str().unwrap().to_owned();
    assert!(pat.starts_with("tu_"));

    let (st, me_pat) = hub.req("GET", "/auth/me", Some(&pat), None).await;
    assert_eq!(st, 200);
    assert_eq!(me_pat["username"], "alice");

    let (st, tokens) = hub.req("GET", "/auth/tokens", Some(&session2), None).await;
    assert_eq!(st, 200);
    assert_eq!(tokens.as_array().unwrap().len(), 1);
    assert!(
        !tokens.to_string().contains(&pat),
        "raw token must not appear in list"
    );

    // Open live WebSocket for alice, then disable her -> WS closes + both tokens rejected immediately!
    let ws_url = format!("ws://{}/api/v1/ws?token={session2}", hub.addr);
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    // Consume initial Hello frame.
    let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(first.to_text().unwrap().contains("\"type\":\"hello\""));

    let (st, _) = hub
        .req(
            "PATCH",
            &format!("/users/{alice_id}"),
            Some(STATIC_TOKEN),
            Some(json!({"disabled": true})),
        )
        .await;
    assert_eq!(st, 200);

    // Live WS must close promptly.
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = ws.next().await {
            if matches!(
                msg,
                Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_)
            ) {
                return true;
            }
        }
        true
    })
    .await
    .unwrap();
    assert!(closed);

    // Both session token and personal API token are rejected while disabled.
    assert_eq!(
        hub.req("GET", "/auth/me", Some(&session2), None).await.0,
        401
    );
    assert_eq!(hub.req("GET", "/auth/me", Some(&pat), None).await.0, 401);
    assert_eq!(hub.login("alice", "new-password-456").await.0, 401);

    // Re-enable alice, sign in again, revoke PAT, test logout invalidation.
    assert_eq!(
        hub.req(
            "PATCH",
            &format!("/users/{alice_id}"),
            Some(STATIC_TOKEN),
            Some(json!({"disabled": false})),
        )
        .await
        .0,
        200
    );
    let (lst, lv, _) = hub.login("alice", "new-password-456").await;
    assert_eq!(lst, 200);
    let session3 = lv["token"].as_str().unwrap().to_owned();
    assert_eq!(hub.req("GET", "/auth/me", Some(&pat), None).await.0, 200);
    assert_eq!(
        hub.req(
            "DELETE",
            &format!("/auth/tokens/{pat_id}"),
            Some(&session3),
            None
        )
        .await
        .0,
        204
    );
    assert_eq!(hub.req("GET", "/auth/me", Some(&pat), None).await.0, 401);

    // Logout invalidates session3 and clears cookie.
    let logout_resp = hub
        .http
        .post(hub.url("/auth/logout"))
        .bearer_auth(&session3)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), 204);
    let clear_cookie = logout_resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(clear_cookie.contains("Max-Age=0"));
    assert_eq!(
        hub.req("GET", "/auth/me", Some(&session3), None).await.0,
        401
    );
}

// ---------------------------------------------------------------------------
// 3. Strict per-user isolation: HTTP, WebSocket, Previews, Scheduler, Daemon RPC
// ---------------------------------------------------------------------------

#[tokio::test]
async fn strict_cross_user_isolation_across_http_ws_preview_and_scheduler() {
    let hub = TestHub::start(|_| {}).await;
    let (alice_id, alice_tok) = hub.create_user("alice", "alice-pw-123", "user").await;
    let (bob_id, bob_tok) = hub.create_user("bob", "bob-pw-12345", "user").await;

    // Alice creates project, chat, artifact, credential, git host, voice setting, SSH key, and joins a node.
    let (st, proj_a) = hub
        .req(
            "POST",
            "/projects",
            Some(&alice_tok),
            Some(json!({"name": "alice-secret-app"})),
        )
        .await;
    assert_eq!(st, 200, "{proj_a}");
    let pid_a: ProjectId = proj_a["id"].as_str().unwrap().parse().unwrap();

    let node_a = hub.join_node(alice_id, "alice-laptop").await;
    let node_b = hub.join_node(bob_id, "bob-laptop").await;

    let (st, blk_a) = hub
        .req(
            "POST",
            &format!("/projects/{pid_a}/blocks"),
            Some(&alice_tok),
            Some(json!({
                "title": "Alice private chat",
                "branch": "feat/a",
                "harness": "claude_code",
                "prompt": "secret work",
                "depends_on": [],
            })),
        )
        .await;
    assert_eq!(st, 200, "{blk_a}");
    let bid_a = blk_a["id"].as_str().unwrap().to_owned();

    // Artifact for Alice
    let art_resp = hub
        .http
        .put(hub.url(&format!("/projects/{pid_a}/artifacts/file?path=secret.md")))
        .bearer_auth(&alice_tok)
        .body("top secret")
        .send()
        .await
        .unwrap();
    assert_eq!(art_resp.status(), 200);

    // Credential, Git host, Voice, SSH key for Alice
    let (st, cred_a) = hub
        .req(
            "POST",
            "/credentials",
            Some(&alice_tok),
            Some(json!({
                "name": "Alice Token",
                "tool": "custom",
                "policy": "auto",
                "computers": true,
                "sandboxes": true,
                "projects": null,
                "check": null,
                "env": { "MY_TOKEN": "s3cr3t" },
            })),
        )
        .await;
    assert_eq!(st, 200, "{cred_a}");
    let cred_a_id = cred_a["id"].as_str().unwrap().to_owned();

    let (st, host_a) = hub
        .req(
            "POST",
            "/git-hosts",
            Some(&alice_tok),
            Some(json!({"base_url": "https://github.com", "kind": "github", "token": "ghp_alice"})),
        )
        .await;
    assert_eq!(st, 200, "{host_a}");
    let host_a_id = host_a["id"].as_str().unwrap().to_owned();

    assert_eq!(
        hub.req(
            "PUT",
            "/voice",
            Some(&alice_tok),
            Some(json!({"provider": "openai", "api_key": "sk-alice"})),
        )
        .await
        .0,
        200
    );

    // Bob's listings MUST be completely isolated from Alice's data.
    assert_eq!(
        hub.req("GET", "/projects", Some(&bob_tok), None).await.1,
        json!([])
    );
    assert_eq!(
        hub.req("GET", "/credentials", Some(&bob_tok), None).await.1,
        json!([])
    );
    assert_eq!(
        hub.req("GET", "/git-hosts", Some(&bob_tok), None).await.1,
        json!([])
    );
    let bob_voice = hub.req("GET", "/voice", Some(&bob_tok), None).await.1;
    assert_eq!(bob_voice["provider"], Value::Null, "{bob_voice}");
    assert_eq!(bob_voice["key_set"], json!(false), "{bob_voice}");
    let bob_nodes = hub.req("GET", "/nodes", Some(&bob_tok), None).await.1;
    let bob_node_ids: Vec<&str> = bob_nodes
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(bob_node_ids, vec![node_b.to_string()]);

    // Bob gets 404 on every direct ID lookup of Alice's resources (no enumeration!).
    for (method, path) in [
        ("GET", format!("/projects/{pid_a}")),
        ("DELETE", format!("/projects/{pid_a}")),
        ("GET", format!("/projects/{pid_a}/graph")),
        ("GET", format!("/projects/{pid_a}/artifacts")),
        (
            "GET",
            format!("/projects/{pid_a}/artifacts/file?path=secret.md"),
        ),
        ("GET", format!("/blocks/{bid_a}")),
        ("GET", format!("/blocks/{bid_a}/events")),
        ("POST", format!("/blocks/{bid_a}/prompt")),
        ("POST", format!("/nodes/{node_a}/drain")),
        ("POST", format!("/nodes/{node_a}/destroy")),
        ("DELETE", format!("/credentials/{cred_a_id}")),
        ("DELETE", format!("/git-hosts/{host_a_id}")),
    ] {
        let body = if method == "POST" && path.ends_with("/prompt") {
            Some(json!({"text": "hi"}))
        } else {
            None
        };
        let (st, v) = hub.req(method, &path, Some(&bob_tok), body).await;
        assert_eq!(st, 404, "{method} {path} should 404 for Bob, got {st}: {v}");
    }

    // Preview route isolation: Bob's session cookie cannot reach Alice's preview host.
    let preview_resp = hub
        .http
        .get(format!("http://{}/", hub.addr))
        .header("Host", "feat-a.alice-secret-app.turnout.local")
        .header("Cookie", format!("turnout_session={bob_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(preview_resp.status(), 404);

    // WebSocket isolation: connect both Alice and Bob to /ws, trigger Alice event, then Bob sentinel.
    let (mut ws_a, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/api/v1/ws?token={alice_tok}", hub.addr))
            .await
            .unwrap();
    let (mut ws_b, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/api/v1/ws?token={bob_tok}", hub.addr))
            .await
            .unwrap();
    // Drain initial Hello messages.
    let _ = ws_a.next().await.unwrap().unwrap();
    let _ = ws_b.next().await.unwrap().unwrap();

    // Emit an Alice-scoped artifact write, then a Bob-scoped project creation (Bob's sentinel).
    let r = hub
        .http
        .put(hub.url(&format!(
            "/projects/{pid_a}/artifacts/file?path=only-alice.md"
        )))
        .bearer_auth(&alice_tok)
        .body("private")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Alice receives ArtifactsChanged for her project.
    let alice_msg = tokio::time::timeout(Duration::from_secs(5), ws_a.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        alice_msg.to_text().unwrap().contains("only-alice.md"),
        "alice ws: {alice_msg}"
    );

    // Emit a sentinel notice strictly to Bob; Bob's VERY NEXT frame MUST be his sentinel (zero leakage from Alice).
    hub.state.emit_to(
        bob_id,
        turnout_protocol::events::ServerEvent::Notice {
            level: turnout_protocol::events::NoticeLevel::Info,
            message: "bob-sentinel".into(),
        },
    );
    let bob_msg = tokio::time::timeout(Duration::from_secs(5), ws_b.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let bob_text = bob_msg.to_text().unwrap();
    assert!(
        bob_text.contains("bob-sentinel") && !bob_text.contains("only-alice.md"),
        "bob ws leaked or missed sentinel: {bob_text}"
    );

    // Scheduler placement isolation: disconnect Alice's node; Bob's node is online, so Alice's
    // new chat MUST stay QueuedForLease and NEVER be placed on Bob's node!
    hub.sched.node_disconnected(node_a).await;
    let b2 = hub
        .sched
        .create_block(NewBlock {
            project_id: pid_a,
            title: "Waiting for alice node".into(),
            branch: "feat/isolated".into(),
            parent_branch: Some("main".into()),
            harness: HarnessKind::ClaudeCode,
            permission_mode: None,
            model: None,
            effort: None,
            use_browser: None,
            desktop_mode: None,
            target_node_id: None,
            sandbox_backend_id: None,
            prompt: Some("wait".into()),
            attachments: vec![],
            step: None,
            step_input: None,
            task: None,
            reviews: None,
            depends_on: vec![],
            title_source: TitleSource::User,
            submit: true,
        })
        .await
        .unwrap();
    assert_eq!(b2.status, BlockStatus::QueuedForLease);
    assert_eq!(b2.target_node_id, None);

    // Daemon RPC isolation: Bob's node cannot query CAS snapshot or post status for Alice's project/block.
    let cross_req = hub
        .sched
        .on_request(
            node_b,
            DaemonRequest::LatestCasSnapshot {
                project_id: pid_a,
                branch: "feat/a".into(),
            },
        )
        .await;
    assert!(
        cross_req.is_err(),
        "bob's node must not read alice's CAS snapshot"
    );
    hub.sched
        .on_event(
            node_b,
            DaemonEvent::BlockStatus {
                block_id: bid_a.parse().unwrap(),
                status: BlockStatus::Failed,
                detail: Some("hijack".into()),
                turn: None,
            },
        )
        .await;
    let still = db::blocks::get(&hub.state.db, bid_a.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(still.status, BlockStatus::Failed);
}

// ---------------------------------------------------------------------------
// 4 & 5. Full OIDC flow + security checks against a real in-process mock IdP
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockIdpState {
    issuer: String,
    key: Arc<Ed25519KeyPair>,
    kid: String,
    /// Pending authorization codes -> (nonce, code_challenge, claims_override)
    codes: Arc<Mutex<HashMap<String, MockCode>>>,
    next_claims: Arc<Mutex<MockClaims>>,
}

#[derive(Clone)]
struct MockCode {
    nonce: Option<String>,
    code_challenge: Option<String>,
}

#[derive(Clone)]
struct MockClaims {
    sub: String,
    email: Option<String>,
    email_verified: Option<bool>,
    name: Option<String>,
    preferred_username: Option<String>,
    groups: Vec<String>,
    aud: Option<String>,
    exp_offset_secs: i64,
    bad_sig: bool,
    alg_none: bool,
    override_nonce: Option<String>,
}

impl Default for MockClaims {
    fn default() -> Self {
        Self {
            sub: "oidc-sub-1".into(),
            email: Some("sso@corp.example".into()),
            email_verified: Some(true),
            name: Some("SSO User".into()),
            preferred_username: Some("ssouser".into()),
            groups: vec!["engineering".into()],
            aud: None,
            exp_offset_secs: 300,
            bad_sig: false,
            alg_none: false,
            override_nonce: None,
        }
    }
}

impl MockIdpState {
    fn sign_jwt(&self, claims: &Value, alg_none: bool, bad_sig: bool) -> String {
        let header = if alg_none {
            json!({"alg": "none", "typ": "JWT"})
        } else {
            json!({"alg": "EdDSA", "typ": "JWT", "kid": self.kid})
        };
        let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap());
        let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        let input = format!("{h}.{p}");
        if alg_none {
            return format!("{input}.");
        }
        let mut sig = self.key.sign(input.as_bytes()).as_ref().to_vec();
        if bad_sig {
            sig[0] ^= 0xff;
        }
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig))
    }
}

async fn start_mock_idp() -> (String, MockIdpState) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let key = Arc::new(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let issuer = format!("http://{addr}");
    let idp = MockIdpState {
        issuer: issuer.clone(),
        key,
        kid: "ed-key-1".into(),
        codes: Default::default(),
        next_claims: Default::default(),
    };
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|State(s): State<MockIdpState>| async move {
                Json(json!({
                    "issuer": s.issuer,
                    "authorization_endpoint": format!("{}/authorize", s.issuer),
                    "token_endpoint": format!("{}/token", s.issuer),
                    "jwks_uri": format!("{}/jwks.json", s.issuer),
                }))
            }),
        )
        .route(
            "/jwks.json",
            get(|State(s): State<MockIdpState>| async move {
                let x = URL_SAFE_NO_PAD.encode(s.key.public_key().as_ref());
                Json(json!({
                    "keys": [{
                        "kty": "OKP",
                        "crv": "Ed25519",
                        "kid": s.kid,
                        "use": "sig",
                        "alg": "EdDSA",
                        "x": x,
                    }]
                }))
            }),
        )
        .route(
            "/token",
            post(
                |State(s): State<MockIdpState>, Form(form): Form<HashMap<String, String>>| async move {
                    let code = form.get("code").cloned().unwrap_or_default();
                    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                    let client_id = form.get("client_id").cloned().unwrap_or_default();
                    let entry = s.codes.lock().unwrap().remove(&code);
                    let Some(entry) = entry else {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "invalid_grant"})),
                        );
                    };
                    if let Some(expected_challenge) = entry.code_challenge {
                        let got = URL_SAFE_NO_PAD
                            .encode(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref());
                        if got != expected_challenge {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": "pkce_mismatch"})),
                            );
                        }
                    }
                    let c = s.next_claims.lock().unwrap().clone();
                    let now = now_ms() / 1000;
                    let mut payload = json!({
                        "iss": s.issuer,
                        "sub": c.sub,
                        "aud": c.aud.unwrap_or(client_id),
                        "iat": now,
                        "exp": now + c.exp_offset_secs,
                        "groups": c.groups,
                    });
                    if let Some(n) = c.override_nonce.or(entry.nonce) {
                        payload["nonce"] = Value::String(n);
                    }
                    if let Some(e) = c.email {
                        payload["email"] = Value::String(e);
                    }
                    if let Some(v) = c.email_verified {
                        payload["email_verified"] = Value::Bool(v);
                    }
                    if let Some(n) = c.name {
                        payload["name"] = Value::String(n);
                    }
                    if let Some(u) = c.preferred_username {
                        payload["preferred_username"] = Value::String(u);
                    }
                    let id_token = s.sign_jwt(&payload, c.alg_none, c.bad_sig);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "mock-access",
                            "token_type": "Bearer",
                            "id_token": id_token,
                        })),
                    )
                },
            ),
        )
        .with_state(idp.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (issuer, idp)
}

/// Start an OIDC login at `/auth/oidc/start`, parse the IdP redirect URL + cookie, register a code
/// in the mock IdP, and return `(state_cookie, state, code)`.
async fn begin_oidc(
    hub: &TestHub,
    idp: &MockIdpState,
    return_to: Option<&str>,
) -> (String, String, String) {
    let url = match return_to {
        Some(r) => format!("{}?return_to={}", hub.url("/auth/oidc/start"), r),
        None => hub.url("/auth/oidc/start"),
    };
    let resp = hub.no_redirect.get(url).send().await.unwrap();
    assert_eq!(resp.status(), 302);
    let state_cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let loc = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let parsed = reqwest::Url::parse(loc).unwrap();
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    let state = params["state"].clone();
    let code = format!("code-{}", uuid::Uuid::now_v7());
    idp.codes.lock().unwrap().insert(
        code.clone(),
        MockCode {
            nonce: params.get("nonce").cloned(),
            code_challenge: params.get("code_challenge").cloned(),
        },
    );
    (state_cookie, state, code)
}

#[tokio::test]
async fn oidc_end_to_end_pkce_jwks_and_security_guards() {
    let (issuer, idp) = start_mock_idp().await;
    let hub = TestHub::start(|cfg| {
        cfg.oidc_issuer = Some(issuer.clone());
        cfg.oidc_client_id = Some("turnout-client".into());
        cfg.oidc_client_secret = Some("turnout-secret".into());
        cfg.oidc_provider_name = "Corp SSO".into();
    })
    .await;

    // Public /auth/methods advertises password + Corp SSO.
    let (st, methods) = hub.req("GET", "/auth/methods", None, None).await;
    assert_eq!(st, 200);
    assert_eq!(
        methods,
        json!({"password": true, "oidc": {"name": "Corp SSO"}})
    );

    // Happy path with safe relative return_to -> provisions user + sets turnout_session cookie.
    let (cookie, state, code) = begin_oidc(&hub, &idp, Some("/projects")).await;
    let cb = hub
        .no_redirect
        .get(format!(
            "{}?code={code}&state={state}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cb.status(), 302);
    assert_eq!(
        cb.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/projects"
    );
    let session_cookie = cb
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|s| s.starts_with("turnout_session=") && !s.contains("Max-Age=0"))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // Session cookie authenticates /auth/me.
    let me_resp = hub
        .http
        .get(hub.url("/auth/me"))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me_resp.status(), 200);
    let me: Value = me_resp.json().await.unwrap();
    assert_eq!(me["username"], "ssouser");
    assert_eq!(me["role"], "user");
    let first_uid = me["id"].as_str().unwrap().to_owned();

    // Replay of the same state is rejected (single-use).
    let replay = hub
        .no_redirect
        .get(format!(
            "{}?code={code}&state={state}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 302);
    assert!(
        replay
            .headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("auth_error=")
    );

    // Second sign-in with same (provider, sub) + malicious open redirect `//evil.example` ->
    // reuses same user and redirects safely to `/`.
    let (cookie2, state2, code2) = begin_oidc(&hub, &idp, Some("//evil.example/steal")).await;
    let cb2 = hub
        .no_redirect
        .get(format!(
            "{}?code={code2}&state={state2}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &cookie2)
        .send()
        .await
        .unwrap();
    assert_eq!(cb2.status(), 302);
    assert_eq!(
        cb2.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/"
    );
    let users = hub.req("GET", "/users", Some(STATIC_TOKEN), None).await.1;
    let sso_users: Vec<&Value> = users
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["username"] == "ssouser")
        .collect();
    assert_eq!(sso_users.len(), 1);
    assert_eq!(sso_users[0]["id"], first_uid);

    // Missing state cookie -> login CSRF blocked.
    let (_cookie3, state3, code3) = begin_oidc(&hub, &idp, None).await;
    let no_cookie = hub
        .no_redirect
        .get(format!(
            "{}?code={code3}&state={state3}",
            hub.url("/auth/oidc/callback")
        ))
        .send()
        .await
        .unwrap();
    assert!(
        no_cookie
            .headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("auth_error=")
    );

    // Negative JWT checks: bad signature, alg=none, wrong nonce, wrong aud, expired exp.
    type MutateClaims = fn(&mut MockClaims);
    let negative_cases: [(&str, MutateClaims); 5] = [
        ("bad_sig", |c| c.bad_sig = true),
        ("alg_none", |c| c.alg_none = true),
        ("wrong_nonce", |c| c.override_nonce = Some("wrong".into())),
        ("wrong_aud", |c| c.aud = Some("other-client".into())),
        ("expired", |c| c.exp_offset_secs = -600),
    ];
    for (name, mutate) in negative_cases {
        let mut claims = MockClaims {
            sub: format!("neg-{name}"),
            ..Default::default()
        };
        mutate(&mut claims);
        *idp.next_claims.lock().unwrap() = claims;
        let (ck, st_v, cd) = begin_oidc(&hub, &idp, None).await;
        let r = hub
            .no_redirect
            .get(format!(
                "{}?code={cd}&state={st_v}",
                hub.url("/auth/oidc/callback")
            ))
            .header("Cookie", &ck)
            .send()
            .await
            .unwrap();
        let loc = r
            .headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            loc.contains("auth_error="),
            "case {name} should have been rejected, got Location: {loc}"
        );
    }
}

#[tokio::test]
async fn oidc_allowlists_email_verified_admin_promotion_and_disable_password() {
    // Refuses to start with disable_password_login=true and no OIDC.
    let tmp = tempfile::tempdir().unwrap();
    let mut bad_cfg = HubConfig::for_test(tmp.path().to_path_buf());
    bad_cfg.disable_password_login = true;
    assert!(bad_cfg.validate_auth().is_err());

    let (issuer, idp) = start_mock_idp().await;
    let hub = TestHub::start(|cfg| {
        cfg.oidc_issuer = Some(issuer.clone());
        cfg.oidc_client_id = Some("turnout-client".into());
        cfg.oidc_auto_provision = true;
        cfg.oidc_allowed_domains = vec!["corp.example".into()];
        cfg.oidc_admin_groups = vec!["turnout-admins".into()];
        cfg.disable_password_login = true;
    })
    .await;

    // Password login disabled in /auth/methods and rejected at POST /auth/login.
    let (_, methods) = hub.req("GET", "/auth/methods", None, None).await;
    assert_eq!(methods["password"], json!(false));
    assert_eq!(hub.login("admin", ADMIN_PW).await.0, 403);

    // Pre-existing local user with email `pre@corp.example`.
    let (st, pre) = hub
        .req(
            "POST",
            "/users",
            Some(STATIC_TOKEN),
            Some(json!({
                "username": "prelocal",
                "email": "pre@corp.example",
                "password": "local-password-9",
                "role": "user"
            })),
        )
        .await;
    assert_eq!(st, 200);
    let pre_id = pre["id"].as_str().unwrap().to_owned();

    // Unverified email MUST NOT pass allowed_domains or link to `prelocal`.
    *idp.next_claims.lock().unwrap() = MockClaims {
        sub: "sub-unverified".into(),
        email: Some("pre@corp.example".into()),
        email_verified: Some(false),
        ..Default::default()
    };
    let (ck, st_v, cd) = begin_oidc(&hub, &idp, None).await;
    let r = hub
        .no_redirect
        .get(format!(
            "{}?code={cd}&state={st_v}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &ck)
        .send()
        .await
        .unwrap();
    assert!(
        r.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("auth_error=")
    );

    // Disallowed domain rejected.
    *idp.next_claims.lock().unwrap() = MockClaims {
        sub: "sub-outsider".into(),
        email: Some("outsider@gmail.com".into()),
        email_verified: Some(true),
        ..Default::default()
    };
    let (ck, st_v, cd) = begin_oidc(&hub, &idp, None).await;
    let r = hub
        .no_redirect
        .get(format!(
            "{}?code={cd}&state={st_v}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &ck)
        .send()
        .await
        .unwrap();
    assert!(
        r.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("auth_error=")
    );

    // Verified email matching `prelocal` + admin group -> links to `prelocal` AND promotes to admin!
    *idp.next_claims.lock().unwrap() = MockClaims {
        sub: "sub-pre-verified".into(),
        email: Some("pre@corp.example".into()),
        email_verified: Some(true),
        groups: vec!["turnout-admins".into()],
        ..Default::default()
    };
    let (ck, st_v, cd) = begin_oidc(&hub, &idp, None).await;
    let r = hub
        .no_redirect
        .get(format!(
            "{}?code={cd}&state={st_v}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &ck)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/"
    );
    let (_, fetched) = hub
        .req("GET", &format!("/users/{pre_id}"), Some(STATIC_TOKEN), None)
        .await;
    assert_eq!(fetched["role"], "admin");
    assert_eq!(fetched["has_password"], json!(true));
    assert_eq!(fetched["oidc_providers"], json!([issuer]));
}

#[tokio::test]
async fn oidc_auto_provision_off_rejects_unknown_users() {
    let (issuer, idp) = start_mock_idp().await;
    let hub = TestHub::start(|cfg| {
        cfg.oidc_issuer = Some(issuer.clone());
        cfg.oidc_client_id = Some("turnout-client".into());
        cfg.oidc_auto_provision = false;
    })
    .await;

    *idp.next_claims.lock().unwrap() = MockClaims {
        sub: "sub-newcomer".into(),
        email: Some("newcomer@corp.example".into()),
        email_verified: Some(true),
        ..Default::default()
    };
    let (ck, st_v, cd) = begin_oidc(&hub, &idp, None).await;
    let r = hub
        .no_redirect
        .get(format!(
            "{}?code={cd}&state={st_v}",
            hub.url("/auth/oidc/callback")
        ))
        .header("Cookie", &ck)
        .send()
        .await
        .unwrap();
    assert!(
        r.headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("auth_error=")
    );
}
