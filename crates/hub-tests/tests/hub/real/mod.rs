//! A Hub and nodes with real runners, connected by real iroh connections (loopback, no relays).

use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use turnout_daemon::{
    config::DaemonConfig, hub_client, local_cache::LocalCache, node::Node as Daemon, runner::Runner,
};
use turnout_hub::{
    api,
    config::HubConfig,
    dashboards::{self, Dashboards},
    db,
    git::RepoStore,
    scheduler::Scheduler,
    state::AppState,
    transport::{self, NodeRegistry},
};
use turnout_protocol::{
    PROTOCOL_VERSION,
    ids::BlockId,
    model::{HarnessKind, IsolationTier, NodeCapabilities, RunnerCapabilities},
    rpc::{ALPN, Hello},
};

pub const TOKEN: &str = "test-token";

async fn endpoint(alpns: Vec<Vec<u8>>) -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(alpns)
        .bind()
        .await
        .unwrap()
}

pub struct Hub {
    pub state: AppState,
    pub sched: Arc<Scheduler>,
    endpoint: iroh::Endpoint,
    pub url: String,
    http: reqwest::Client,
    pub dir: tempfile::TempDir,
}

pub async fn hub() -> Hub {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(vec![ALPN.to_vec()]).await;
    let config = HubConfig {
        hub_config: None,
        hub_http_addr: "127.0.0.1:0".into(),
        hub_data_dir: dir.path().to_path_buf(),
        database_url: Some("sqlite::memory:".into()),
        admin_user: "admin".into(),
        admin_password: "pw".into(),
        api_token: Some(TOKEN.into()),
        secret_key: "ab".repeat(32),
        github_token: None,
        origin_poll_secs: 45,
        web_dist: None,
        preview_domain: "turnout.local".into(),
        cors_origins: vec![],
        hub_iroh_port: 0,
        hub_iroh_advertise_addrs: vec![],
        hub_guest_url: None,
        guest_daemon_dir: None,
    };
    let state = AppState {
        config: Arc::new(config),
        db: db::test_pool().await,
        events: tokio::sync::broadcast::channel(1024).0,
        nodes: NodeRegistry::new(endpoint.id().to_string()),
        repos: RepoStore::new(dir.path().join("repos")),
        vault: turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        branches: Default::default(),
        live: Default::default(),
        browsers: Default::default(),
        desktops: Default::default(),
        ports: Default::default(),
        apps: Default::default(),
        terminals: Default::default(),
        // This program is no helper: backends run in it.
        dashboards: Dashboards::with(
            dir.path().join("dashboards"),
            Arc::new(dashboards::engine::Engine::InProcess),
            Arc::new(dashboards::net::SystemNet),
            Default::default(),
        ),
        codegraph: turnout_hub::codegraph::CodeGraph::new(dir.path().join("codegraph")),
    };
    let sched = Arc::new(Scheduler::new(state.clone()));
    tokio::spawn(transport::serve(
        state.clone(),
        endpoint.clone(),
        sched.clone(),
    ));
    let app = api::router_with(state.clone(), sched.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Hub {
        state,
        sched,
        endpoint,
        url,
        http: turnout_hub::tls::http().build().unwrap(),
        dir,
    }
}

impl Hub {
    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let method = method.parse().unwrap();
        let mut req = self.http.request(method, format!("{}{path}", self.url));
        req = req.bearer_auth(TOKEN);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap_or(Value::Null))
    }
    /// The user writes a file of the artifacts.
    pub async fn put_artifact(&self, p: &str, path: &str, text: &str) {
        let p = p.parse().unwrap();
        let put = self.sched.put_artifact(p, path, None, text.as_bytes());
        put.await.unwrap();
    }
    /// Where nodes reach the Hub.
    pub fn addr(&self) -> iroh::EndpointAddr {
        self.endpoint.addr()
    }
    /// A fresh one-time join token.
    pub async fn sched_join_token(&self, name: &str) -> String {
        self.sched.mint_join_token(name, None).await.unwrap().token
    }
    pub async fn get(&self, path: &str) -> Value {
        let (st, v) = self.call("GET", path, None).await;
        assert_eq!(st, 200, "{path}: {v}");
        v
    }
    pub async fn post(&self, path: &str, body: Value) -> Value {
        let (st, v) = self.call("POST", path, Some(body)).await;
        assert_eq!(st, 200, "{path}: {v}");
        v
    }
}

/// `turnoutd` without its discovery and reconnecting. The same name is the same node. Its folders are
/// in `<hub.dir>/<name>/code`.
pub struct Node {
    stop: CancellationToken,
    /// Ends only the connection: the runner goes on, as when the network goes away.
    link_stop: CancellationToken,
    session: tokio::task::JoinHandle<()>,
    link: hub_client::HubLink,
    daemon: Arc<Daemon>,
    hello: Hello,
    endpoint: iroh::Endpoint,
    hub_addr: iroh::EndpointAddr,
}

impl Node {
    pub async fn stop(self, hub: &Hub) {
        self.stop.cancel();
        self.drop_link(hub).await;
        self.endpoint.close().await;
    }

    /// No post to a dashboard waits for an answer any more.
    pub async fn posts_answered(&self) {
        let cache = self.link.cache();
        while !cache.next_posts().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The connection breaks; the node goes on working without the Hub.
    pub async fn drop_link(&self, hub: &Hub) {
        if self.session.is_finished() {
            return;
        }
        let before = hub.state.nodes.online_nodes().await.len();
        self.link_stop.cancel();
        for _ in 0..200 {
            if self.session.is_finished() && hub.state.nodes.online_nodes().await.len() < before {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still online");
    }

    /// Connected again after [`Self::drop_link`].
    pub async fn relink(&mut self) {
        self.link_stop = self.stop.child_token();
        self.hello.node_id = self.link.cache().node_id().await.unwrap();
        self.hello.join_token = None;
        self.session = connect(self).await;
    }
}

/// A session of `node` with the Hub, once it is welcomed.
async fn connect(node: &Node) -> tokio::task::JoinHandle<()> {
    let conn = node
        .endpoint
        .connect(node.hub_addr.clone(), ALPN)
        .await
        .unwrap();
    let mut online = node.link.watch_online();
    let (send, recv) = conn.open_bi().await.unwrap();
    let (link, daemon, hello, stop) = (
        node.link.clone(),
        node.daemon.clone(),
        node.hello.clone(),
        node.link_stop.clone(),
    );
    let session = tokio::spawn(async move {
        let beat = Duration::from_secs(15);
        let c = Some(conn.clone());
        hub_client::run_session(&link, daemon, hello, recv, send, c, beat, stop)
            .await
            .unwrap();
        conn.close(0u32.into(), b"bye");
    });
    let up = online.wait_for(|up| *up);
    // Generous: a computer busy building takes a while, and a node that is never welcomed fails
    // either way.
    tokio::time::timeout(Duration::from_secs(60), up)
        .await
        .expect("not welcomed")
        .unwrap();
    session
}

pub async fn node(hub: &Hub, name: &str) -> Node {
    node_with(hub, name, None, 0).await
}

/// Port blocks of nodes whose chats listen on this computer: tests run at once, in processes of
/// their own, and each fresh node gives its first chat the pool's first block. So such a test
/// starts its node's chats at a block nobody else takes first (block n = port 20000 + 10n):
/// daemon `ports` tests 10 and 60, daemon `netns` test 30, [`NETNS_BLOCK`], [`BROWSER_BLOCK`], `apps_tests` 70 and 80,
/// `terminals_tests` 90 and 100.
pub const NETNS_BLOCK: usize = 40;
pub const BROWSER_BLOCK: usize = 50;

/// A node whose chats get port blocks from block `first` on (see [`BROWSER_BLOCK`]).
pub async fn node_from_block(hub: &Hub, name: &str, first: usize) -> Node {
    node_with(hub, name, None, first).await
}

/// A node whose chats get a network of their own (`isolate_network`), with `helper` as the
/// network helper's command line (this test binary can't be `turnoutd`).
pub async fn isolated_node(hub: &Hub, name: &str, helper: Vec<String>) -> Node {
    node_with(hub, name, Some(helper), NETNS_BLOCK).await
}

async fn node_with(
    hub: &Hub,
    name: &str,
    net_helper: Option<Vec<String>>,
    first_block: usize,
) -> Node {
    let home = hub.dir.path().join(name).join("home");
    let mut cfg = DaemonConfig::for_home(&home);
    cfg.code_root = hub.dir.path().join(name).join("code");
    cfg.cas_debounce_ms = 50;
    cfg.isolate_network = net_helper.is_some();
    tokio::fs::create_dir_all(&home).await.unwrap();
    let cache = LocalCache::open(&cfg.local_cache_path()).await.unwrap();
    for start in turnout_protocol::ports::starts().take(first_block) {
        cache.hold_port_block(BlockId::new(), start).await.unwrap();
    }
    let link = hub_client::HubLink::new(cache.clone());
    let stop = CancellationToken::new();
    let runner = Runner::start(&cfg, link.clone(), cache.clone(), stop.clone())
        .await
        .unwrap();
    if let Some(helper) = net_helper {
        let mut setup = runner.ports.net_setup().expect("set by the runner");
        setup.helper = helper;
        runner.ports.set_net_setup(setup);
    }
    let secret = turnout_daemon::identity::load_or_create(&cfg.node_key_path())
        .await
        .unwrap();
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(secret)
        .bind()
        .await
        .unwrap();
    let capabilities = NodeCapabilities {
        build: None,
        runner: Some(RunnerCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            harnesses: vec![HarnessKind::Codex],
            git_version: None,
            gui: false,
        }),
        built_in: vec![],
    };
    let node_id = cache.node_id().await.unwrap();
    let join_token = match node_id {
        Some(_) => None,
        None => {
            let t = hub.sched.mint_join_token(name, None).await;
            Some(t.unwrap().token)
        }
    };
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        daemon_version: "test".into(),
        node_id,
        join_token,
        name: name.into(),
        isolation_tier: IsolationTier::Host,
        capabilities: capabilities.clone(),
    };
    let daemon = Arc::new(Daemon {
        link: link.clone(),
        cache,
        runner: Some(runner),
        executors: vec![],
        forward: turnout_daemon::executor::forward::ForwardTargets::new(false),
        endpoint_id: endpoint.id().to_string(),
        name: name.into(),
        capabilities,
        host: turnout_daemon::capabilities::host_info(),
    });
    let mut node = Node {
        link_stop: stop.child_token(),
        stop,
        session: tokio::spawn(async {}),
        link,
        daemon,
        hello,
        endpoint,
        hub_addr: hub.endpoint.addr(),
    };
    node.session = connect(&node).await;
    node
}

pub async fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {err}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// What answers a session that is not a chat's: the title one-shot.
const WRAPPER: &str = r#"
if [ -z "$TURNOUT_CHAT_ID" ]; then
  while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
    case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"oneshot"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"oneshot","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"A title"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
    esac
  done
  exit 0
fi
"#;

/// Run `test` with `agent` as the command of Codex; `None`: an agent that never starts, so a chat only
/// brings the branch to the node. The caller must be the only test of its process.
pub fn run(agent: Option<&str>, test: impl Future<Output = ()>) {
    // The one-shot that names a chat (no `TURNOUT_CHAT_ID`) gets a stub that answers, so it never
    // shows up in what a scripted agent logs about its chat.
    let wrapper;
    let agent = match agent {
        Some(a) => {
            let dir = tempfile::tempdir().unwrap().keep();
            let path = dir.join("wrapper.sh");
            std::fs::write(&path, format!("{WRAPPER}\nexec {a}\n")).unwrap();
            wrapper = format!("sh {}", path.display());
            wrapper.as_str()
        }
        None => "false",
    };
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::set_var("TURNOUT_HARNESS_CMD_CODEX", agent);
        // Commits on the "node" must not be signed with the developer's key.
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
    }
    tokio::runtime::Runtime::new().unwrap().block_on(test);
}
