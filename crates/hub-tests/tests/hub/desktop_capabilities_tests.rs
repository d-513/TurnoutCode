//! Per-project capability defaults (`default_use_browser`, `default_desktop_mode`), per-chat
//! inheritance/overrides (`off` | `isolated` | `host`), and notifying the node holding an idle
//! chat's screen when toggled or switched between modes.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};
use turnout_cas::BlobStore;
use turnout_hub::{
    api,
    config::HubConfig,
    db,
    git::RepoStore,
    scheduler::{Dispatch, Scheduler},
    state::{AppState, DaemonHandler},
    transport::NodeRegistry,
};
use turnout_protocol::{
    desktop::{DesktopMode, DesktopState},
    ids::{BlockId, NodeId},
    model::{BlockStatus, HarnessKind, IsolationTier, NodeCapabilities, RunnerCapabilities},
    rpc::{DaemonEvent, DaemonResponse, Hello, HubRequest, RpcResult},
};

const TOKEN: &str = "cap-test-token";

#[derive(Default)]
struct RecordingDispatch {
    sent: Mutex<Vec<(NodeId, HubRequest)>>,
}

impl RecordingDispatch {
    fn take(&self) -> Vec<(NodeId, HubRequest)> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

#[async_trait]
impl Dispatch for RecordingDispatch {
    async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        self.sent.lock().unwrap().push((node_id, req));
        Ok(DaemonResponse::Ack)
    }
}

struct TestHub {
    _dir: tempfile::TempDir,
    admin_id: turnout_protocol::ids::UserId,
    state: AppState,
    sched: Arc<Scheduler>,
    dispatch: Arc<RecordingDispatch>,
    base: String,
    http: reqwest::Client,
}

impl TestHub {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cfg = HubConfig::load_from([
            "turnout-hub",
            "--hub-data-dir",
            dir.path().to_str().unwrap(),
            "--api-token",
            TOKEN,
            "--secret-key",
            "1111111111111111111111111111111111111111111111111111111111111111",
        ])
        .unwrap();
        let db = db::test_pool().await;
        let admin_id = turnout_hub::auth::ensure_bootstrap_admin(&db, &cfg)
            .await
            .unwrap()
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(256);
        let state = AppState::new(
            Arc::new(cfg),
            db,
            events,
            NodeRegistry::new("hub-cap-test".into()),
            RepoStore::new(dir.path().join("repos")),
            BlobStore::open(dir.path().join("vault")).await.unwrap(),
            turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
        );
        let dispatch = Arc::new(RecordingDispatch::default());
        let sched = Arc::new(Scheduler::with_dispatch(state.clone(), dispatch.clone()));
        let app = api::router_with(state.clone(), sched.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            _dir: dir,
            admin_id,
            state,
            sched,
            dispatch,
            base: format!("http://{addr}/api/v1"),
            http: turnout_hub::tls::http().build().unwrap(),
        }
    }

    async fn join_runner(&self, name: &str, gui: bool, host_gui: bool) -> NodeId {
        let jt = self
            .sched
            .mint_join_token_for(self.admin_id, name, None)
            .await
            .unwrap();
        let caps = NodeCapabilities {
            runner: Some(RunnerCapabilities {
                os: "linux".into(),
                arch: "x86_64".into(),
                harnesses: vec![HarnessKind::ClaudeCode],
                git_version: Some("2.47".into()),
                gui,
                host_gui,
                host_gui_backend: host_gui.then(|| "linux_wayland".into()),
            }),
            built_in: vec![],
            build: None,
        };
        let w = self
            .sched
            .node_connected(
                Hello {
                    protocol_version: 1,
                    daemon_version: "test".into(),
                    isolation_tier: IsolationTier::Host,
                    node_id: None,
                    join_token: Some(jt.token),
                    name: name.into(),
                    capabilities: caps,
                    git_name: None,
                    git_email: None,
                },
                format!("ep-{name}"),
            )
            .await
            .unwrap();
        w.node_id
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .patch(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn project_defaults_make_desktop_cua_opt_in_and_chats_inherit_modes() {
    let h = TestHub::start().await;
    let n = h.join_runner("desktop-box", true, true).await;

    // 1. Default new project: browser ON, desktop_mode OFF (opt-in).
    let (st, p) = h
        .post(
            "/projects",
            json!({"name": "web-app", "origin_url": null, "default_branch": null}),
        )
        .await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["default_use_browser"], true);
    assert_eq!(p["default_desktop_mode"], "off");
    let pid = p["id"].as_str().unwrap();

    // 2. New chat omitting `use_browser` / `desktop_mode` inherits project defaults.
    let (st, b1) = h
        .post(
            &format!("/projects/{pid}/blocks"),
            json!({
                "title": "Inherited",
                "branch": "main",
                "parent_branch": null,
                "harness": "claude_code",
                "permission_mode": null,
                "effort": null,
                "target_node_id": n,
                "prompt": "hello",
                "depends_on": []
            }),
        )
        .await;
    assert_eq!(st, 200, "{b1}");
    assert_eq!(b1["use_browser"], true);
    assert_eq!(b1["desktop_mode"], "off");

    // 3. Explicit per-chat opt-in to isolated or host overrides the project default.
    let (st, b2) = h
        .post(
            &format!("/projects/{pid}/blocks"),
            json!({
                "title": "Opt in host",
                "branch": "feat/gui",
                "parent_branch": "main",
                "harness": "claude_code",
                "permission_mode": null,
                "effort": null,
                "desktop_mode": "host",
                "target_node_id": n,
                "prompt": "open app",
                "depends_on": []
            }),
        )
        .await;
    assert_eq!(st, 200, "{b2}");
    assert_eq!(b2["use_browser"], true);
    assert_eq!(b2["desktop_mode"], "host");

    // 4. Updating project defaults via PATCH /projects/{id} changes defaults for subsequent chats.
    let (st, updated) = h
        .patch(
            &format!("/projects/{pid}"),
            json!({"default_use_browser": false, "default_desktop_mode": "isolated"}),
        )
        .await;
    assert_eq!(st, 200, "{updated}");
    assert_eq!(updated["default_use_browser"], false);
    assert_eq!(updated["default_desktop_mode"], "isolated");
    let (st, fetched) = h.get(&format!("/projects/{pid}")).await;
    assert_eq!(st, 200);
    assert_eq!(fetched["default_use_browser"], false);
    assert_eq!(fetched["default_desktop_mode"], "isolated");

    let (st, b3) = h
        .post(
            &format!("/projects/{pid}/blocks"),
            json!({
                "title": "Inherits updated",
                "branch": "feat/gui-2",
                "parent_branch": "main",
                "harness": "claude_code",
                "permission_mode": null,
                "effort": null,
                "target_node_id": n,
                "prompt": "hello",
                "depends_on": []
            }),
        )
        .await;
    assert_eq!(st, 200, "{b3}");
    assert_eq!(b3["use_browser"], false);
    assert_eq!(b3["desktop_mode"], "isolated");

    // 5. Creating a project with explicit defaults persists them immediately.
    let (st, gui_proj) = h
        .post(
            "/projects",
            json!({
                "name": "gui-app",
                "origin_url": null,
                "default_branch": null,
                "default_use_browser": false,
                "default_desktop_mode": "host"
            }),
        )
        .await;
    assert_eq!(st, 200, "{gui_proj}");
    assert_eq!(gui_proj["default_use_browser"], false);
    assert_eq!(gui_proj["default_desktop_mode"], "host");
}

#[tokio::test]
async fn switching_desktop_mode_on_idle_chat_configures_node_with_open_screen() {
    let h = TestHub::start().await;
    let n = h.join_runner("gui-box", true, true).await;
    let (_, p) = h
        .post(
            "/projects",
            json!({"name": "app", "origin_url": null, "default_branch": null, "default_desktop_mode": "isolated"}),
        )
        .await;
    let pid = p["id"].as_str().unwrap();
    let (st, b) = h
        .post(
            &format!("/projects/{pid}/blocks"),
            json!({
                "title": "GUI chat",
                "branch": "main",
                "parent_branch": null,
                "harness": "claude_code",
                "permission_mode": null,
                "effort": null,
                "target_node_id": n,
                "prompt": "launch app",
                "depends_on": []
            }),
        )
        .await;
    assert_eq!(st, 200, "{b}");
    let bid: BlockId = b["id"].as_str().unwrap().parse().unwrap();

    // Node reports an open screen, then the chat finishes its turn (hold released, screen stays open).
    h.state.desktops.set(
        bid,
        n,
        Some(DesktopState {
            mode: DesktopMode::Isolated,
            width: 1280,
            height: 800,
            scale: 1,
            windows: vec![],
            taken_over: false,
        }),
    );
    h.sched
        .on_event(
            n,
            DaemonEvent::BlockStatus {
                block_id: bid,
                status: BlockStatus::Completed,
                detail: None,
                turn: None,
            },
        )
        .await;
    h.dispatch.take();

    // Switch isolated -> host: node receives ConfigureBlock(desktop_mode: Host) so it closes Sway.
    let (st, patched) = h
        .patch(&format!("/blocks/{bid}"), json!({"desktop_mode": "host"}))
        .await;
    assert_eq!(st, 200, "{patched}");
    assert_eq!(patched["desktop_mode"], "host");
    let sent = h.dispatch.take();
    assert!(
        sent.iter().any(|(node, req)| *node == n
            && matches!(
                req,
                HubRequest::ConfigureBlock {
                    block_id,
                    desktop_mode: DesktopMode::Host,
                    ..
                } if *block_id == bid
            )),
        "expected ConfigureBlock(desktop_mode: Host) to node {n}, got {sent:?}"
    );

    // Switch host -> off: node receives ConfigureBlock(desktop_mode: Off).
    let (st, patched) = h
        .patch(&format!("/blocks/{bid}"), json!({"desktop_mode": "off"}))
        .await;
    assert_eq!(st, 200, "{patched}");
    assert_eq!(patched["desktop_mode"], "off");
    let sent = h.dispatch.take();
    assert!(
        sent.iter().any(|(node, req)| *node == n
            && matches!(
                req,
                HubRequest::ConfigureBlock {
                    block_id,
                    desktop_mode: DesktopMode::Off,
                    ..
                } if *block_id == bid
            )),
        "expected ConfigureBlock(desktop_mode: Off) to node {n}, got {sent:?}"
    );
}
