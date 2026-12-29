//! Integration tests for `GET /api/v1/usage`:
//! * First-matching-node selection per harness (stops querying other nodes once found).
//! * Finds harnesses present only on later nodes without querying nodes that lack them.
//! * Falls through `NotSignedIn` on one node to an `Ok` node.
//! * Prefers host nodes over sandboxes and enforces strict per-user isolation.
//! * Per-user short cache with `?refresh=1` bypass.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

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
    ids::{NodeId, UserId},
    model::{HarnessKind, IsolationTier, Node, NodeCapabilities, NodeStatus, RunnerCapabilities},
    now_ms,
    rpc::{DaemonResponse, HubRequest, RpcResult},
    usage::{HarnessUsage, UsageResponse, UsageStatus, UsageWindow},
    users::UserRole,
};

const STATIC_TOKEN: &str = "tok_usage_test_admin";

type Responder = Box<dyn Fn(NodeId, HarnessKind) -> HarnessUsage + Send + Sync + 'static>;

struct UsageDispatch {
    calls: Mutex<Vec<(NodeId, HarnessKind)>>,
    responder: Responder,
}

impl UsageDispatch {
    fn new(
        responder: impl Fn(NodeId, HarnessKind) -> HarnessUsage + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        }
    }

    fn take_calls(&self) -> Vec<(NodeId, HarnessKind)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl Dispatch for UsageDispatch {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        match req {
            HubRequest::GetHarnessUsage { harness } => {
                self.calls.lock().unwrap().push((node_id, harness));
                Ok(DaemonResponse::HarnessUsage((self.responder)(
                    node_id, harness,
                )))
            }
            _ => Ok(DaemonResponse::Ack),
        }
    }
}

struct UsageHub {
    state: AppState,
    dispatch: Arc<UsageDispatch>,
    addr: SocketAddr,
    http: reqwest::Client,
    admin_id: UserId,
    _dir: tempfile::TempDir,
}

impl UsageHub {
    async fn start(
        responder: impl Fn(NodeId, HarnessKind) -> HarnessUsage + Send + Sync + 'static,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = HubConfig::for_test(dir.path().to_path_buf());
        cfg.admin_password = "usage-test-password".into();
        cfg.api_token = Some(STATIC_TOKEN.into());
        cfg.validate_auth().unwrap();

        let db = db::test_pool().await;
        let admin_id = ensure_bootstrap_admin(&db, &cfg)
            .await
            .unwrap()
            .unwrap_or_else(UserId::new);
        let (events, _) = tokio::sync::broadcast::channel(128);
        let state = AppState::new(
            Arc::new(cfg),
            db,
            events,
            NodeRegistry::new("hub-usage-test".into()),
            RepoStore::new(dir.path().join("repos")),
            turnout_cas::BlobStore::open(dir.path().join("vault"))
                .await
                .unwrap(),
            turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
        );
        let dispatch = Arc::new(UsageDispatch::new(responder));
        let sched = Arc::new(Scheduler::with_dispatch(state.clone(), dispatch.clone()));
        let app = api::router_with(state.clone(), sched);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = turnout_hub::tls::http().build().unwrap();
        Self {
            state,
            dispatch,
            addr,
            http,
            admin_id,
            _dir: dir,
        }
    }

    async fn add_node(
        &self,
        owner: UserId,
        name: &str,
        tier: IsolationTier,
        status: NodeStatus,
        harnesses: Vec<HarnessKind>,
    ) -> NodeId {
        let id = NodeId::new();
        let node = Node {
            id,
            parent_node_id: None,
            name: name.into(),
            endpoint_id: Some(format!("ep-{id}")),
            isolation_tier: tier,
            capabilities: NodeCapabilities {
                runner: Some(RunnerCapabilities {
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    harnesses,
                    git_version: None,
                    gui: false,
                    host_gui: false,
                    host_gui_backend: None,
                }),
                built_in: vec![],
                build: None,
            },
            sandbox_backend: None,
            provider_instance: None,
            project_id: None,
            status,
            last_seen_at: now_ms(),
        };
        db::nodes::upsert(&self.state.db, Some(owner), &node)
            .await
            .unwrap();
        id
    }

    async fn get_usage(&self, refresh: bool) -> UsageResponse {
        let url = if refresh {
            format!("http://{}/api/v1/usage?refresh=1", self.addr)
        } else {
            format!("http://{}/api/v1/usage", self.addr)
        };
        let resp = self
            .http
            .get(url)
            .bearer_auth(STATIC_TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        resp.json::<UsageResponse>().await.unwrap()
    }
}

fn ok_usage(harness: HarnessKind, pct: f64, plan: &str) -> HarnessUsage {
    HarnessUsage {
        harness,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan: Some(plan.into()),
        account: None,
        windows: vec![UsageWindow {
            label: "5-hour window".into(),
            group: None,
            used_percent: Some(pct),
            used: None,
            limit: None,
            unit: None,
            unlimited: false,
            resets_at: None,
            detail: None,
        }],
        credits: None,
        local_stats: None,
        extra: vec![],
        error: None,
        fetched_at: now_ms(),
    }
}

#[tokio::test]
async fn stops_at_first_matching_node_per_harness() {
    let answers: Arc<Mutex<HashMap<(NodeId, HarnessKind), HarnessUsage>>> = Default::default();
    let answers_ref = answers.clone();
    let hub = UsageHub::start(move |node_id, harness| {
        answers_ref
            .lock()
            .unwrap()
            .get(&(node_id, harness))
            .cloned()
            .unwrap_or_else(|| HarnessUsage::not_installed(harness))
    })
    .await;

    // node-alpha has Claude + Codex; node-beta also has Claude + Copilot.
    let node_a = hub
        .add_node(
            hub.admin_id,
            "alpha",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode, HarnessKind::Codex],
        )
        .await;
    let node_b = hub
        .add_node(
            hub.admin_id,
            "beta",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode, HarnessKind::Copilot],
        )
        .await;

    {
        let mut map = answers.lock().unwrap();
        map.insert(
            (node_a, HarnessKind::ClaudeCode),
            ok_usage(HarnessKind::ClaudeCode, 25.0, "Claude Max"),
        );
        map.insert(
            (node_a, HarnessKind::Codex),
            ok_usage(HarnessKind::Codex, 40.0, "ChatGPT Pro"),
        );
        map.insert(
            (node_b, HarnessKind::ClaudeCode),
            ok_usage(HarnessKind::ClaudeCode, 99.0, "Claude Pro"),
        );
        map.insert(
            (node_b, HarnessKind::Copilot),
            ok_usage(HarnessKind::Copilot, 12.0, "Copilot Pro"),
        );
    }

    let resp = hub.get_usage(false).await;
    assert_eq!(resp.online_nodes, 2);
    assert!(!resp.cached);

    let by_kind: HashMap<HarnessKind, &HarnessUsage> =
        resp.harnesses.iter().map(|h| (h.harness, h)).collect();

    // Claude answered by alpha, NOT beta.
    assert_eq!(by_kind[&HarnessKind::ClaudeCode].status, UsageStatus::Ok);
    assert_eq!(by_kind[&HarnessKind::ClaudeCode].node_id, Some(node_a));
    assert_eq!(
        by_kind[&HarnessKind::ClaudeCode].windows[0].used_percent,
        Some(25.0)
    );

    // Codex answered by alpha.
    assert_eq!(by_kind[&HarnessKind::Codex].status, UsageStatus::Ok);
    assert_eq!(by_kind[&HarnessKind::Codex].node_id, Some(node_a));

    // Copilot found on beta even though alpha doesn't have it!
    assert_eq!(by_kind[&HarnessKind::Copilot].status, UsageStatus::Ok);
    assert_eq!(by_kind[&HarnessKind::Copilot].node_id, Some(node_b));

    let calls = hub.dispatch.take_calls();
    // Crucial: beta was NEVER queried for ClaudeCode because alpha already answered!
    assert!(calls.contains(&(node_a, HarnessKind::ClaudeCode)));
    assert!(!calls.contains(&(node_b, HarnessKind::ClaudeCode)));
    // Crucial: alpha was NEVER queried for Copilot because beta advertised it!
    assert!(calls.contains(&(node_b, HarnessKind::Copilot)));
    assert!(!calls.contains(&(node_a, HarnessKind::Copilot)));

    // Second request hits per-user cache (zero new RPCs).
    let cached = hub.get_usage(false).await;
    assert!(cached.cached);
    assert!(hub.dispatch.take_calls().is_empty());

    // `?refresh=1` bypasses cache and re-queries.
    let refreshed = hub.get_usage(true).await;
    assert!(!refreshed.cached);
    assert!(!hub.dispatch.take_calls().is_empty());
}

#[tokio::test]
async fn prefers_host_over_sandbox_and_falls_through_not_signed_in() {
    let answers: Arc<Mutex<HashMap<(NodeId, HarnessKind), HarnessUsage>>> = Default::default();
    let answers_ref = answers.clone();
    let hub = UsageHub::start(move |node_id, harness| {
        answers_ref
            .lock()
            .unwrap()
            .get(&(node_id, harness))
            .cloned()
            .unwrap_or_else(|| HarnessUsage::not_installed(harness))
    })
    .await;

    // Sandbox with Claude, plus two hosts: alpha (NotSignedIn), beta (Ok).
    let sb = hub
        .add_node(
            hub.admin_id,
            "aaa-sandbox",
            IsolationTier::Sandboxed,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode],
        )
        .await;
    let host_a = hub
        .add_node(
            hub.admin_id,
            "host-a",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode],
        )
        .await;
    let host_b = hub
        .add_node(
            hub.admin_id,
            "host-b",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode],
        )
        .await;

    // Another user's node with Antigravity: must NEVER be queried by admin.
    let other_user = UserId::new();
    db::users::insert(
        &hub.state.db,
        &db::users::UserRow {
            id: other_user,
            username: "other".into(),
            display_name: None,
            email: None,
            git_name: None,
            git_email: None,
            dotfiles_repo: None,
            password_hash: None,
            role: UserRole::User,
            disabled_at: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        },
    )
    .await
    .unwrap();
    let other_node = hub
        .add_node(
            other_user,
            "other-laptop",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::Antigravity],
        )
        .await;

    {
        let mut map = answers.lock().unwrap();
        map.insert(
            (host_a, HarnessKind::ClaudeCode),
            HarnessUsage::not_signed_in(HarnessKind::ClaudeCode, "not signed in"),
        );
        map.insert(
            (host_b, HarnessKind::ClaudeCode),
            ok_usage(HarnessKind::ClaudeCode, 18.0, "Claude Pro"),
        );
        map.insert(
            (sb, HarnessKind::ClaudeCode),
            ok_usage(HarnessKind::ClaudeCode, 99.0, "Sandbox"),
        );
        map.insert(
            (other_node, HarnessKind::Antigravity),
            ok_usage(HarnessKind::Antigravity, 50.0, "Other user"),
        );
    }

    let resp = hub.get_usage(true).await;
    assert_eq!(resp.online_nodes, 3);
    let claude = resp
        .harnesses
        .iter()
        .find(|h| h.harness == HarnessKind::ClaudeCode)
        .unwrap();
    assert_eq!(claude.status, UsageStatus::Ok);
    assert_eq!(claude.node_id, Some(host_b));

    let agy = resp
        .harnesses
        .iter()
        .find(|h| h.harness == HarnessKind::Antigravity)
        .unwrap();
    assert_eq!(agy.status, UsageStatus::NotInstalled);

    let calls = hub.dispatch.take_calls();
    // Sandbox was never queried for Claude because host-b answered first!
    assert!(!calls.contains(&(sb, HarnessKind::ClaudeCode)));
    // Other user's node was never queried for anything!
    assert!(!calls.iter().any(|(n, _)| *n == other_node));
}
