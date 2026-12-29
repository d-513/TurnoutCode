//! Integration tests for the Hub MCP Server (`/mcp`) and MCP OAuth 2.1 Authorization Server:
//! * Discovery metadata (RFC 9728 + RFC 8414)
//! * Dynamic Client Registration (RFC 7591) with strict redirect URI validation
//! * 401 `WWW-Authenticate: Bearer resource_metadata="..."`
//! * Full PKCE S256 OAuth flow, wrong verifier rejection, code single-use, refresh rotation
//! * MCP Streamable HTTP (`initialize`, `notifications/initialized`, `ping`, `tools/list`,
//!   `tools/call`, `resources/list`, `resources/read`, `DELETE /mcp`)
//! * Read-only `mcp:read` scope enforcement & personal API token (`tu_...`) support
//! * Strict per-user isolation across projects, chats, artifacts, resources, sessions & grants
//! * Token revocation via Settings grants API & RFC 7009 `/oauth/revoke`

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest;
use serde_json::{Value, json};
use turnout_hub::{
    api,
    auth::ensure_bootstrap_admin,
    config::HubConfig,
    db,
    git::RepoStore,
    scheduler::{Dispatch, Scheduler},
    state::AppState,
    transport::NodeRegistry,
};
use turnout_protocol::{
    ids::NodeId,
    rpc::{DaemonResponse, HubRequest, RpcResult},
};

const ADMIN_PW: &str = "admin-password-123";
const STATIC_TOKEN: &str = "tok_mcp_static_admin";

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
    addr: SocketAddr,
    http: reqwest::Client,
    no_redirect: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl TestHub {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = HubConfig::for_test(dir.path().to_path_buf());
        cfg.admin_password = ADMIN_PW.into();
        cfg.api_token = Some(STATIC_TOKEN.into());
        cfg.validate_auth().unwrap();

        let db = db::test_pool().await;
        ensure_bootstrap_admin(&db, &cfg).await.unwrap();
        let (events, _) = tokio::sync::broadcast::channel(1024);
        let state = AppState::new(
            Arc::new(cfg),
            db,
            events,
            NodeRegistry::new("hub-mcp-test".into()),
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
        let app = api::router_with(state, sched);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = turnout_hub::tls::http().build().unwrap();
        let no_redirect = turnout_hub::tls::http()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            addr,
            http,
            no_redirect,
            _dir: dir,
        }
    }

    fn root(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn api(&self, path: &str) -> String {
        format!("http://{}/api/v1{path}", self.addr)
    }

    async fn login(&self, username: &str, password: &str) -> String {
        let resp = self
            .http
            .post(self.api("/auth/login"))
            .json(&json!({ "username": username, "password": password }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body: Value = resp.json().await.unwrap();
        body["token"].as_str().unwrap().to_owned()
    }

    async fn create_user(&self, admin_token: &str, username: &str, password: &str) {
        let resp = self
            .http
            .post(self.api("/users"))
            .bearer_auth(admin_token)
            .json(&json!({
                "username": username,
                "password": password,
                "role": "user",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
    }

    async fn register_client(&self, name: &str, redirect_uri: &str) -> Value {
        let resp = self
            .http
            .post(self.api("/oauth/register"))
            .json(&json!({
                "client_name": name,
                "client_uri": "https://example.com/mcp-client",
                "redirect_uris": [redirect_uri],
                "token_endpoint_auth_method": "none",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 201);
        resp.json().await.unwrap()
    }

    /// Complete full PKCE S256 authorization for `user_session_token` and return token response JSON.
    async fn authorize_user(
        &self,
        user_session_token: &str,
        client_id: &str,
        redirect_uri: &str,
        scope: &str,
    ) -> Value {
        let verifier = "turnout-pkce-verifier-with-plenty-of-entropy-0123456789abcdef";
        let challenge = pkce_s256(verifier);

        let dec = self
            .http
            .post(self.api("/oauth/authorize/decision"))
            .bearer_auth(user_session_token)
            .json(&json!({
                "approved": true,
                "client_id": client_id,
                "redirect_uri": redirect_uri,
                "scope": scope,
                "state": "xyz-state",
                "code_challenge": challenge,
                "code_challenge_method": "S256",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(dec.status().as_u16(), 200);
        let dec_body: Value = dec.json().await.unwrap();
        let redirect_to = dec_body["redirect_to"].as_str().unwrap();
        let parsed = reqwest::Url::parse(redirect_to).unwrap();
        let code = parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .expect("code param");
        let state = parsed
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .expect("state param");
        assert_eq!(state, "xyz-state");

        let tok_resp = self
            .http
            .post(self.api("/oauth/token"))
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", redirect_uri),
                ("client_id", client_id),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .unwrap();
        assert_eq!(tok_resp.status().as_u16(), 200);
        tok_resp.json().await.unwrap()
    }

    async fn mcp_post(
        &self,
        bearer: &str,
        session_id: Option<&str>,
        payload: Value,
    ) -> (u16, Option<String>, Value) {
        let mut req = self
            .http
            .post(self.root("/mcp"))
            .bearer_auth(bearer)
            .header("Accept", "application/json, text/event-stream")
            .json(&payload);
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let sid = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = resp.json().await.unwrap_or(Value::Null);
        (status, sid, body)
    }

    async fn mcp_tool(
        &self,
        bearer: &str,
        session_id: Option<&str>,
        name: &str,
        arguments: Value,
    ) -> (bool, Value) {
        let (status, _, body) = self
            .mcp_post(
                bearer,
                session_id,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments },
                }),
            )
            .await;
        assert_eq!(status, 200, "unexpected HTTP status for {name}: {body}");
        assert!(
            body.get("error").is_none(),
            "JSON-RPC error for {name}: {body}"
        );
        let is_error = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
        (is_error, parsed)
    }
}

fn pkce_s256(verifier: &str) -> String {
    let sum = digest::digest(&digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(sum.as_ref())
}

#[tokio::test]
async fn oauth_discovery_dcr_and_unauthenticated_www_authenticate() {
    let hub = TestHub::start().await;
    let origin = format!("http://{}", hub.addr);

    // 1. RFC 9728 Protected Resource Metadata (both root and /mcp suffix).
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let resp = hub.http.get(hub.root(path)).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let doc: Value = resp.json().await.unwrap();
        assert_eq!(doc["resource"], format!("{origin}/mcp"));
        assert_eq!(doc["authorization_servers"], json!([origin]));
        assert_eq!(doc["bearer_methods_supported"], json!(["header"]));
    }

    // 2. RFC 8414 Authorization Server Metadata.
    let as_resp = hub
        .http
        .get(hub.root("/.well-known/oauth-authorization-server"))
        .send()
        .await
        .unwrap();
    assert_eq!(as_resp.status().as_u16(), 200);
    let as_doc: Value = as_resp.json().await.unwrap();
    assert_eq!(as_doc["issuer"], origin);
    assert_eq!(
        as_doc["authorization_endpoint"],
        format!("{origin}/api/v1/oauth/authorize")
    );
    assert_eq!(
        as_doc["token_endpoint"],
        format!("{origin}/api/v1/oauth/token")
    );
    assert_eq!(
        as_doc["registration_endpoint"],
        format!("{origin}/api/v1/oauth/register")
    );
    assert_eq!(
        as_doc["revocation_endpoint"],
        format!("{origin}/api/v1/oauth/revoke")
    );
    assert_eq!(as_doc["code_challenge_methods_supported"], json!(["S256"]));

    // 3. Unauthenticated /mcp returns 401 with WWW-Authenticate resource_metadata header.
    let unauth = hub
        .http
        .post(hub.root("/mcp"))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);
    let www = unauth
        .headers()
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .expect("WWW-Authenticate header");
    assert!(
        www.contains(&format!(
            r#"resource_metadata="{origin}/.well-known/oauth-protected-resource""#
        )),
        "unexpected WWW-Authenticate: {www}"
    );

    // 4. DCR strict redirect URI validation.
    for bad_uri in [
        "http://evil.example.com/callback",
        "https://good.example.com/cb#fragment",
        "https://user:pass@good.example.com/cb",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "cursor://callback",
    ] {
        let r = hub
            .http
            .post(hub.api("/oauth/register"))
            .json(&json!({
                "client_name": "Bad Client",
                "redirect_uris": [bad_uri],
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status().as_u16(),
            400,
            "expected 400 for redirect_uri {bad_uri}"
        );
    }

    // Valid loopback + HTTPS redirect URIs register cleanly.
    let reg = hub
        .http
        .post(hub.api("/oauth/register"))
        .json(&json!({
            "client_name": "Claude Code",
            "redirect_uris": [
                "http://127.0.0.1:43210/callback",
                "http://localhost:8080/cb",
                "http://[::1]:5555/cb",
                "https://claude.ai/api/mcp/auth_callback",
            ],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status().as_u16(), 201);
    let reg_body: Value = reg.json().await.unwrap();
    assert!(reg_body["client_id"].as_str().unwrap().starts_with("tc_"));
}

#[tokio::test]
async fn oauth_pkce_flow_wrong_verifier_replay_refresh_rotation_and_revocation() {
    let hub = TestHub::start().await;
    let admin_session = hub.login("admin", ADMIN_PW).await;
    let redirect = "http://127.0.0.1:49999/oauth/cb";
    let client = hub.register_client("Cursor MCP", redirect).await;
    let client_id = client["client_id"].as_str().unwrap();

    let verifier = "super-secret-pkce-code-verifier-of-valid-length-0123456789";
    let challenge = pkce_s256(verifier);

    // 1. GET /api/v1/oauth/authorize redirects to SPA consent screen (#/oauth/authorize).
    let auth_resp = hub
        .no_redirect
        .get(hub.api("/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("scope", "mcp:full"),
            ("state", "st-1"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(auth_resp.status().as_u16(), 302);
    let loc = auth_resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(loc.starts_with("/#/oauth/authorize?"), "location: {loc}");

    // Unregistered redirect_uri must return 400 directly (never redirect).
    let bad_redir = hub
        .no_redirect
        .get(hub.api("/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", "https://attacker.example/steal"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_redir.status().as_u16(), 400);

    // 2. Consent info endpoint returns client name and scopes.
    let info_resp = hub
        .http
        .get(hub.api("/oauth/authorize/info"))
        .bearer_auth(&admin_session)
        .query(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("scope", "mcp:full"),
            ("state", "st-1"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(info_resp.status().as_u16(), 200);
    let info: Value = info_resp.json().await.unwrap();
    assert_eq!(info["client_name"], "Cursor MCP");
    assert_eq!(info["scopes"][0]["name"], "mcp:full");

    // 3. Explicit denial returns error=access_denied redirect.
    let deny_resp = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": false,
            "client_id": client_id,
            "redirect_uri": redirect,
            "scope": "mcp:full",
            "state": "st-deny",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(deny_resp.status().as_u16(), 200);
    let deny_body: Value = deny_resp.json().await.unwrap();
    assert!(
        deny_body["redirect_to"]
            .as_str()
            .unwrap()
            .contains("error=access_denied")
    );

    // 4. Explicit approval issues single-use authorization code.
    let approve_resp = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": true,
            "client_id": client_id,
            "redirect_uri": redirect,
            "scope": "mcp:full",
            "state": "st-ok",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(approve_resp.status().as_u16(), 200);
    let approve_body: Value = approve_resp.json().await.unwrap();
    let parsed = reqwest::Url::parse(approve_body["redirect_to"].as_str().unwrap()).unwrap();
    let code = parsed
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();

    // 5. Wrong PKCE code_verifier is rejected.
    let bad_pkce = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", client_id),
            (
                "code_verifier",
                "wrong-verifier-that-does-not-match-challenge-000000000000",
            ),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_pkce.status().as_u16(), 400);
    let bad_pkce_body: Value = bad_pkce.json().await.unwrap();
    assert_eq!(bad_pkce_body["error"], "invalid_grant");

    // 6. Correct PKCE verifier exchanges for access + refresh token.
    let tok_resp = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(tok_resp.status().as_u16(), 200);
    assert_eq!(
        tok_resp
            .headers()
            .get("cache-control")
            .unwrap()
            .to_str()
            .unwrap(),
        "no-store"
    );
    let tok1: Value = tok_resp.json().await.unwrap();
    let access1 = tok1["access_token"].as_str().unwrap().to_owned();
    let refresh1 = tok1["refresh_token"].as_str().unwrap().to_owned();
    assert!(access1.starts_with("toa_"));
    assert!(refresh1.starts_with("tor_"));

    // 7. Replaying the same authorization code is rejected.
    let replay = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status().as_u16(), 400);

    // 8. Refresh token rotation issues new access + refresh tokens and invalidates old ones.
    let ref_resp = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh1.as_str()),
            ("client_id", client_id),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(ref_resp.status().as_u16(), 200);
    let tok2: Value = ref_resp.json().await.unwrap();
    let access2 = tok2["access_token"].as_str().unwrap().to_owned();
    let refresh2 = tok2["refresh_token"].as_str().unwrap().to_owned();
    assert_ne!(access1, access2);
    assert_ne!(refresh1, refresh2);

    // Reusing rotated refresh1 fails.
    let reuse_ref = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh1.as_str()),
            ("client_id", client_id),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(reuse_ref.status().as_u16(), 400);

    // Old access1 is rejected on /mcp, while access2 succeeds.
    let (s1, _, _) = hub
        .mcp_post(
            &access1,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(s1, 401);
    let (s2, _, b2) = hub
        .mcp_post(
            &access2,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(s2, 200);
    assert_eq!(b2["result"], json!({}));

    // 9. Settings grants list & revocation.
    let grants_resp = hub
        .http
        .get(hub.api("/oauth/grants"))
        .bearer_auth(&admin_session)
        .send()
        .await
        .unwrap();
    assert_eq!(grants_resp.status().as_u16(), 200);
    let grants: Vec<Value> = grants_resp.json().await.unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0]["client_name"], "Cursor MCP");
    let grant_id = grants[0]["id"].as_str().unwrap();

    let del_resp = hub
        .http
        .delete(hub.api(&format!("/oauth/grants/{grant_id}")))
        .bearer_auth(&admin_session)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status().as_u16(), 204);

    // Revoked access2 and refresh2 both fail immediately.
    let (s3, _, _) = hub
        .mcp_post(
            &access2,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(s3, 401);
    let ref_after_revoke = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh2.as_str()),
            ("client_id", client_id),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(ref_after_revoke.status().as_u16(), 400);

    // 10. RFC 7009 /oauth/revoke endpoint also revokes active tokens.
    let tok3 = hub
        .authorize_user(&admin_session, client_id, redirect, "mcp:full")
        .await;
    let access3 = tok3["access_token"].as_str().unwrap();
    let rev = hub
        .http
        .post(hub.api("/oauth/revoke"))
        .form(&[("token", access3), ("client_id", client_id)])
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status().as_u16(), 200);
    let (s4, _, _) = hub
        .mcp_post(
            access3,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(s4, 401);
}

#[tokio::test]
async fn mcp_protocol_tools_resources_scopes_and_per_user_isolation() {
    let hub = TestHub::start().await;
    let admin_session = hub.login("admin", ADMIN_PW).await;
    hub.create_user(&admin_session, "alice", "alice-pw-1234")
        .await;
    hub.create_user(&admin_session, "bob", "bob-pw-12345").await;
    let alice_session = hub.login("alice", "alice-pw-1234").await;
    let bob_session = hub.login("bob", "bob-pw-12345").await;

    let redirect = "http://localhost:41111/cb";
    let client = hub.register_client("Antigravity External", redirect).await;
    let client_id = client["client_id"].as_str().unwrap();

    let alice_tok = hub
        .authorize_user(&alice_session, client_id, redirect, "mcp:full")
        .await["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let alice_readonly_tok = hub
        .authorize_user(&alice_session, client_id, redirect, "mcp:read")
        .await["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob_tok = hub
        .authorize_user(&bob_session, client_id, redirect, "mcp:full")
        .await["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Initialize + notifications/initialized + tools/list.
    let (status, sid, init_body) = hub
        .mcp_post(
            &alice_tok,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test-client", "version": "1.0" },
                }
            }),
        )
        .await;
    assert_eq!(status, 200);
    let alice_sid = sid.expect("Mcp-Session-Id header");
    assert_eq!(init_body["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init_body["result"]["serverInfo"]["name"], "turnout-hub");

    // Notification returns 202 Accepted.
    let notif = hub
        .http
        .post(hub.root("/mcp"))
        .bearer_auth(&alice_tok)
        .header("Mcp-Session-Id", &alice_sid)
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status().as_u16(), 202);

    // tools/list advertises the full toolset.
    let (s, _, list_body) = hub
        .mcp_post(
            &alice_tok,
            Some(&alice_sid),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
    assert_eq!(s, 200);
    let tool_names: Vec<&str> = list_body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "list_projects",
        "create_project",
        "list_branches",
        "create_branch",
        "get_code_tree",
        "read_file",
        "get_diff",
        "commit_changes",
        "push_branch",
        "merge_preview",
        "merge_branches",
        "list_chats",
        "create_chat",
        "send_message",
        "stop_chat",
        "rename_chat",
        "list_nodes",
        "list_sandbox_backends",
        "list_artifacts",
        "write_artifact",
        "read_artifact",
        "list_apps",
        "codegraph_query",
    ] {
        assert!(tool_names.contains(&expected), "missing tool {expected}");
    }

    // 2. Alice exercises core tools through MCP.
    let (is_err, proj) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "create_project",
            json!({ "name": "Alice App", "default_branch": "main" }),
        )
        .await;
    assert!(!is_err, "create_project failed: {proj}");
    let pid = proj["id"].as_str().unwrap().to_owned();

    let (is_err, lane) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "create_branch",
            json!({ "project_id": pid, "name": "feat/mcp", "from": "main" }),
        )
        .await;
    assert!(!is_err, "create_branch failed: {lane}");
    assert_eq!(lane["branch"], "feat/mcp");

    let (is_err, chat) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "create_chat",
            json!({
                "project_id": pid,
                "title": "Build OAuth",
                "branch": "feat/mcp",
                "prompt": "Implement feature",
            }),
        )
        .await;
    assert!(!is_err, "create_chat failed: {chat}");
    let chat_id = chat["id"].as_str().unwrap().to_owned();

    let (is_err, renamed) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "rename_chat",
            json!({ "chat_id": chat_id, "title": "Build MCP OAuth", "pinned": true }),
        )
        .await;
    assert!(!is_err, "rename_chat failed: {renamed}");
    assert_eq!(renamed["title"], "Build MCP OAuth");
    assert!(renamed["pinned_at"].as_i64().is_some());

    let (is_err, art) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "write_artifact",
            json!({ "project_id": pid, "path": "notes/plan.md", "content": "# Secret Alice Plan\n" }),
        )
        .await;
    assert!(!is_err, "write_artifact failed: {art}");

    let (is_err, art_read) = hub
        .mcp_tool(
            &alice_tok,
            Some(&alice_sid),
            "read_artifact",
            json!({ "project_id": pid, "path": "notes/plan.md" }),
        )
        .await;
    assert!(!is_err, "read_artifact failed: {art_read}");
    assert_eq!(art_read["text"], "# Secret Alice Plan\n");

    // 3. mcp:read scope permits reads and blocks writes.
    let (is_err, listed) = hub
        .mcp_tool(&alice_readonly_tok, None, "list_projects", json!({}))
        .await;
    assert!(!is_err);
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let (is_err, denied) = hub
        .mcp_tool(
            &alice_readonly_tok,
            None,
            "create_project",
            json!({ "name": "Should Fail" }),
        )
        .await;
    assert!(is_err, "expected mcp:read to block write: {denied}");
    assert!(denied.as_str().unwrap().contains("mcp:full"));

    // 4. Strict per-user isolation: Bob cannot see or touch any of Alice's data.
    let (is_err, bob_projects) = hub
        .mcp_tool(&bob_tok, None, "list_projects", json!({}))
        .await;
    assert!(!is_err);
    assert_eq!(bob_projects.as_array().unwrap().len(), 0);

    let (is_err, _) = hub
        .mcp_tool(&bob_tok, None, "get_project", json!({ "project_id": pid }))
        .await;
    assert!(is_err, "Bob must not access Alice's project");

    let (is_err, _) = hub
        .mcp_tool(&bob_tok, None, "get_chat", json!({ "chat_id": chat_id }))
        .await;
    assert!(is_err, "Bob must not access Alice's chat");

    let (is_err, _) = hub
        .mcp_tool(
            &bob_tok,
            None,
            "send_message",
            json!({ "chat_id": chat_id, "text": "hijack" }),
        )
        .await;
    assert!(is_err, "Bob must not message Alice's chat");

    let (is_err, _) = hub
        .mcp_tool(
            &bob_tok,
            None,
            "read_artifact",
            json!({ "project_id": pid, "path": "notes/plan.md" }),
        )
        .await;
    assert!(is_err, "Bob must not read Alice's artifact");

    // Bob cannot hijack Alice's MCP session ID.
    let (hijack_status, _, _) = hub
        .mcp_post(
            &bob_tok,
            Some(&alice_sid),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }),
        )
        .await;
    assert_eq!(hijack_status, 404);

    // Bob cannot read Alice's project resource.
    let (_, _, res_body) = hub
        .mcp_post(
            &bob_tok,
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "resources/read",
                "params": { "uri": format!("turnout://projects/{pid}") },
            }),
        )
        .await;
    assert!(res_body.get("error").is_some());

    // Alice can read her own project resource.
    let (_, _, alice_res) = hub
        .mcp_post(
            &alice_tok,
            Some(&alice_sid),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "resources/read",
                "params": { "uri": format!("turnout://projects/{pid}") },
            }),
        )
        .await;
    assert!(alice_res.get("error").is_none());
    assert!(
        alice_res["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Alice App")
    );

    // Bob cannot revoke Alice's OAuth grants.
    let alice_grants: Vec<Value> = hub
        .http
        .get(hub.api("/oauth/grants"))
        .bearer_auth(&alice_session)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let alice_grant_id = alice_grants[0]["id"].as_str().unwrap();
    let bob_revoke = hub
        .http
        .delete(hub.api(&format!("/oauth/grants/{alice_grant_id}")))
        .bearer_auth(&bob_session)
        .send()
        .await
        .unwrap();
    assert_eq!(bob_revoke.status().as_u16(), 404);

    // 5. Personal API Bearer token (`tu_...`) also works on /mcp.
    let pat_resp: Value = hub
        .http
        .post(hub.api("/auth/tokens"))
        .bearer_auth(&alice_session)
        .json(&json!({ "label": "MCP Script" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pat = pat_resp["token"].as_str().unwrap();
    let (is_err, pat_projects) = hub.mcp_tool(pat, None, "list_projects", json!({})).await;
    assert!(!is_err);
    assert_eq!(pat_projects.as_array().unwrap().len(), 1);

    // 6. DELETE /mcp terminates the session cleanly.
    let del_sess = hub
        .http
        .delete(hub.root("/mcp"))
        .bearer_auth(&alice_tok)
        .header("Mcp-Session-Id", &alice_sid)
        .send()
        .await
        .unwrap();
    assert_eq!(del_sess.status().as_u16(), 204);

    let (after_del, _, _) = hub
        .mcp_post(
            &alice_tok,
            Some(&alice_sid),
            json!({ "jsonrpc": "2.0", "id": 12, "method": "ping" }),
        )
        .await;
    assert_eq!(after_del, 404);
}

#[tokio::test]
async fn oauth_scope_ceiling_rfc8707_resource_and_confidential_revocation() {
    let hub = TestHub::start().await;
    let admin_session = hub.login("admin", ADMIN_PW).await;
    let origin = format!("http://{}", hub.addr);
    let redirect = "http://127.0.0.1:48888/cb";

    // 1. Register a read-only client (`scope: "mcp:read"`): ceiling enforced at authorize/info/decision.
    let ro_reg: Value = hub
        .http
        .post(hub.api("/oauth/register"))
        .json(&json!({
            "client_name": "ReadOnly Client",
            "redirect_uris": [redirect],
            "token_endpoint_auth_method": "none",
            "scope": "mcp:read",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ro_id = ro_reg["client_id"].as_str().unwrap();

    let verifier = "scope-ceiling-pkce-verifier-with-plenty-of-entropy-0123456789";
    let challenge = pkce_s256(verifier);

    // Requesting mcp:full on a mcp:read client redirects with error=invalid_scope.
    let escalate_redir = hub
        .no_redirect
        .get(hub.api("/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", ro_id),
            ("redirect_uri", redirect),
            ("scope", "mcp:full"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(escalate_redir.status().as_u16(), 302);
    assert!(
        escalate_redir
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("error=invalid_scope")
    );

    // Decision endpoint also rejects scope escalation with 400.
    let escalate_dec = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": true,
            "client_id": ro_id,
            "redirect_uri": redirect,
            "scope": "mcp:full",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(escalate_dec.status().as_u16(), 400);

    // Omitting `scope` defaults to client's registered ceiling (`mcp:read`), NOT `mcp:full`.
    let info_default: Value = hub
        .http
        .get(hub.api("/oauth/authorize/info"))
        .bearer_auth(&admin_session)
        .query(&[
            ("response_type", "code"),
            ("client_id", ro_id),
            ("redirect_uri", redirect),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info_default["scopes"].as_array().unwrap().len(), 1);
    assert_eq!(info_default["scopes"][0]["name"], "mcp:read");

    // 2. RFC 8707 `resource` indicator validation & binding.
    let foreign_res = hub
        .no_redirect
        .get(hub.api("/oauth/authorize"))
        .query(&[
            ("response_type", "code"),
            ("client_id", ro_id),
            ("redirect_uri", redirect),
            ("resource", "https://evil.example.com/mcp"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_res.status().as_u16(), 302);
    assert!(
        foreign_res
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("error=invalid_target")
    );

    let foreign_dec = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": true,
            "client_id": ro_id,
            "redirect_uri": redirect,
            "resource": "https://evil.example.com/mcp",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_dec.status().as_u16(), 400);

    // Valid Hub MCP resource binds to the code; mismatched resource at token exchange fails.
    let mcp_resource = format!("{origin}/mcp");
    let res_dec: Value = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": true,
            "client_id": ro_id,
            "redirect_uri": redirect,
            "resource": mcp_resource,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let res_code = reqwest::Url::parse(res_dec["redirect_to"].as_str().unwrap())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();

    let wrong_res_tok = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", res_code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", ro_id),
            ("code_verifier", verifier),
            ("resource", origin.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_res_tok.status().as_u16(), 400);
    assert_eq!(
        wrong_res_tok.json::<Value>().await.unwrap()["error"],
        "invalid_target"
    );

    // Matching resource succeeds and carries the client's `mcp:read` scope.
    let ok_res_tok = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", res_code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", ro_id),
            ("code_verifier", verifier),
            ("resource", format!("{mcp_resource}/").as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(ok_res_tok.status().as_u16(), 200);
    let ok_tok_body: Value = ok_res_tok.json().await.unwrap();
    assert_eq!(ok_tok_body["scope"], "mcp:read");

    // 3. Confidential client revocation cannot be bypassed by omitting client_id or spoofing another client.
    let conf_reg: Value = hub
        .http
        .post(hub.api("/oauth/register"))
        .json(&json!({
            "client_name": "Confidential Server",
            "redirect_uris": [redirect],
            "token_endpoint_auth_method": "client_secret_post",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let conf_id = conf_reg["client_id"].as_str().unwrap();
    let conf_secret = conf_reg["client_secret"].as_str().unwrap();

    let conf_dec: Value = hub
        .http
        .post(hub.api("/oauth/authorize/decision"))
        .bearer_auth(&admin_session)
        .json(&json!({
            "approved": true,
            "client_id": conf_id,
            "redirect_uri": redirect,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let conf_code = reqwest::Url::parse(conf_dec["redirect_to"].as_str().unwrap())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let conf_tok: Value = hub
        .http
        .post(hub.api("/oauth/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", conf_code.as_str()),
            ("redirect_uri", redirect),
            ("client_id", conf_id),
            ("client_secret", conf_secret),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let conf_access = conf_tok["access_token"].as_str().unwrap();

    // Unauthenticated revocation without client_id is rejected (401) and token stays valid.
    let unauth_rev = hub
        .http
        .post(hub.api("/oauth/revoke"))
        .form(&[("token", conf_access)])
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_rev.status().as_u16(), 401);

    // Cross-client revocation by ro_id is rejected (401) and token stays valid.
    let cross_rev = hub
        .http
        .post(hub.api("/oauth/revoke"))
        .form(&[("token", conf_access), ("client_id", ro_id)])
        .send()
        .await
        .unwrap();
    assert_eq!(cross_rev.status().as_u16(), 401);

    // Token still works on /mcp.
    let (still_ok, _, _) = hub
        .mcp_post(
            conf_access,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(still_ok, 200);

    // Properly authenticated confidential client revokes its own token (200) -> 401 on /mcp.
    let auth_rev = hub
        .http
        .post(hub.api("/oauth/revoke"))
        .form(&[
            ("token", conf_access),
            ("client_id", conf_id),
            ("client_secret", conf_secret),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(auth_rev.status().as_u16(), 200);
    let (after_rev, _, _) = hub
        .mcp_post(
            conf_access,
            None,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        )
        .await;
    assert_eq!(after_rev, 401);
}
