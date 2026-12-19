//! Sandbox backends: the Hub drives a fake Incus over a Unix socket and over TCP, directly and
//! through a real node that forwards the bytes; nodes refuse targets nobody configured; secrets
//! never come back from the API.

use crate::real::{self, Hub, run};
use axum::{Json, Router, extract::State, http::Uri, routing::any};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_hub::db;
use turnout_protocol::{ids::NodeId, rpc::StreamHeader};

/// Every request the fake saw: `METHOD path?query` and the body.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(String, String)>>>);

impl Seen {
    fn all(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().clone()
    }
    fn lines(&self) -> Vec<String> {
        self.all().into_iter().map(|(l, _)| l).collect()
    }
}

fn op() -> Json<Value> {
    Json(json!({"type": "async", "status_code": 100, "operation": "/1.0/operations/op1"}))
}

/// A fake Incus API: enough of it to probe, create, exec, push files and delete.
fn fake_incus(seen: Seen) -> Router {
    async fn record(
        State(seen): State<Seen>,
        method: axum::http::Method,
        uri: Uri,
        body: String,
    ) -> Json<Value> {
        let line = format!(
            "{method} {}",
            uri.path_and_query().map_or("", |p| p.as_str())
        );
        seen.0.lock().unwrap().push((line, body));
        let path = uri.path();
        if path == "/1.0" {
            return Json(json!({"type": "sync", "metadata": {
                "auth": "trusted", "environment": {"driver": "lxc | qemu"}}}));
        }
        if path.starts_with("/1.0/operations/") {
            return Json(json!({"type": "sync", "metadata": {
                "status": "Success", "err": "", "metadata": {"return": 0, "output": {}}}}));
        }
        if path.ends_with("/files") {
            return Json(json!({"type": "sync", "metadata": {}}));
        }
        if path.ends_with("/state") && method == axum::http::Method::GET {
            return Json(json!({"type": "sync", "metadata": {"status": "Running"}}));
        }
        op()
    }
    Router::new()
        .route("/{*rest}", any(record))
        .with_state(seen)
}

struct Fake {
    seen: Seen,
    socket: String,
    tcp: String,
    _dir: tempfile::TempDir,
}

async fn fake() -> Fake {
    let seen = Seen::default();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("incus.sock");
    let unix = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = fake_incus(seen.clone());
    tokio::spawn({
        let app = app.clone();
        async move { axum::serve(unix, app).await.unwrap() }
    });
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    Fake {
        seen,
        socket: socket.display().to_string(),
        tcp: addr.to_string(),
        _dir: dir,
    }
}

async fn node_id(hub: &Hub, name: &str) -> NodeId {
    db::nodes::list(&hub.state.db)
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.name == name)
        .unwrap()
        .id
}

async fn backend(hub: &Hub, body: Value) -> Value {
    let b = hub.post("/sandbox-backends", body).await;
    assert_eq!(b["family"], "connected");
    b
}

fn ok(b: &Value) {
    assert_eq!(b["status"], "ok", "{b}");
    assert_eq!(
        b["capabilities"],
        json!({"containers": true, "vms": true}),
        "{b}"
    );
}

#[test]
fn incus_direct_and_through_a_node() {
    run(None, async {
        let hub = real::hub().await;
        let f = fake().await;
        let _route = real::node(&hub, "route").await;
        let route = node_id(&hub, "route").await;

        // Direct: the Hub's own socket, and TCP.
        let b = backend(
            &hub,
            json!({"name": "local", "kind": "incus", "route": {"kind": "direct"},
                   "settings": {"socket": f.socket}}),
        )
        .await;
        ok(&b);
        let b = backend(
            &hub,
            json!({"name": "tcp", "kind": "incus", "route": {"kind": "direct"},
                   "settings": {"url": format!("http://{}", f.tcp)}}),
        )
        .await;
        ok(&b);

        // Through the node, to its socket and to TCP.
        let via_sock = backend(
            &hub,
            json!({"name": "via socket", "kind": "incus",
                   "route": {"kind": "via_node", "node_id": route, "target": f.socket},
                   "settings": {"hub_url": "http://10.1.2.3:7878"}}),
        )
        .await;
        ok(&via_sock);
        let b = backend(
            &hub,
            json!({"name": "via tcp", "kind": "incus",
                   "route": {"kind": "via_node", "node_id": route, "target": f.tcp},
                   "settings": {"url": format!("http://{}", f.tcp)}}),
        )
        .await;
        ok(&b);
        let test = hub
            .post(
                &format!("/sandbox-backends/{}/test", b["id"].as_str().unwrap()),
                json!(null),
            )
            .await;
        assert_eq!(test["ok"], true, "{test}");

        // A sandbox through the node: created, set up with its join token, destroyed.
        let id = via_sock["id"].as_str().unwrap();
        let before = f.seen.all().len();
        let child = hub
            .post(
                &format!("/sandbox-backends/{id}/provision"),
                json!({"name": "box one"}),
            )
            .await;
        assert_eq!(child["isolation_tier"], "sandboxed");
        assert_eq!(child["sandbox_backend"], id);
        assert_eq!(child["parent_node_id"], Value::Null);
        let instance = child["provider_instance"].as_str().unwrap().to_owned();
        assert!(instance.starts_with("tc-box-one-"), "{instance}");
        let reqs = f.seen.all()[before..].to_vec();
        assert_eq!(reqs[0].0, "GET /1.0", "probed first");
        assert!(reqs[1].0.starts_with("POST /1.0/instances"), "{reqs:?}");
        assert!(reqs[1].1.contains("\"type\":\"container\""));
        let env = reqs
            .iter()
            .find(|(l, _)| l.contains("/files?path=%2Fetc%2Fturnout%2Fturnoutd.env"))
            .expect("env file pushed");
        assert!(env.1.contains("TURNOUT_JOIN_TOKEN=tj_"), "{}", env.1);
        assert!(env.1.contains("TURNOUT_HUB_URL=http://10.1.2.3:7878"));
        assert!(
            reqs.iter()
                .any(|(_, b)| b.contains("sh /etc/turnout/bootstrap.sh")),
            "bootstrap ran: {reqs:?}"
        );

        // Not while it has sandboxes; a sandbox is never a route.
        let (st, e) = hub
            .call("DELETE", &format!("/sandbox-backends/{id}"), None)
            .await;
        assert_eq!(st, 409, "{e}");
        let (st, _) = hub
            .call(
                "POST",
                "/sandbox-backends",
                Some(json!({"name": "x", "kind": "incus",
                    "route": {"kind": "via_node", "node_id": child["id"], "target": f.socket},
                    "settings": {}})),
            )
            .await;
        assert_eq!(st, 400);

        let child_id = child["id"].as_str().unwrap();
        hub.post(&format!("/nodes/{child_id}/destroy"), json!(null))
            .await;
        assert!(
            f.seen
                .lines()
                .iter()
                .any(|l| l == &format!("DELETE /1.0/instances/{instance}"))
        );
        let (st, _) = hub
            .call("DELETE", &format!("/sandbox-backends/{id}"), None)
            .await;
        assert_eq!(st, 200);

        // A route that goes offline says so.
        _route.stop(&hub).await;
        let list = hub.get("/sandbox-backends").await;
        let b = list
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "via tcp")
            .unwrap()
            .clone();
        let test = hub
            .post(
                &format!("/sandbox-backends/{}/test", b["id"].as_str().unwrap()),
                json!(null),
            )
            .await;
        assert_eq!(test["ok"], false);
        let list = hub.get("/sandbox-backends").await;
        let b = list
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "via tcp")
            .unwrap()
            .clone();
        assert_eq!(b["status"], "route_offline", "{b}");
    });
}

/// Read what a forward stream gives back (nothing, when the node refuses).
async fn through(hub: &Hub, node: NodeId, target: &str) -> Vec<u8> {
    let header = StreamHeader::Forward {
        target: target.into(),
    };
    let (mut send, mut recv) = hub.state.nodes.open_stream(node, header).await.unwrap();
    let _ = AsyncWriteExt::write_all(
        &mut send,
        b"GET /1.0 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    // No half-close: the server would drop the connection before it answers.
    let mut out = Vec::new();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        AsyncReadExt::read_to_end(&mut recv, &mut out),
    )
    .await;
    out
}

#[test]
fn nodes_forward_only_to_configured_targets() {
    run(None, async {
        let hub = real::hub().await;
        let f = fake().await;
        let _route = real::node(&hub, "route").await;
        let route = node_id(&hub, "route").await;

        // Nothing configured: refused, and the target never sees a connection.
        assert!(through(&hub, route, &f.socket).await.is_empty());
        assert!(through(&hub, route, &f.tcp).await.is_empty());
        assert!(f.seen.all().is_empty());

        let b = backend(
            &hub,
            json!({"name": "via", "kind": "incus",
                   "route": {"kind": "via_node", "node_id": route, "target": f.socket},
                   "settings": {}}),
        )
        .await;
        let got = through(&hub, route, &f.socket).await;
        assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 200"));
        // Only that target.
        assert!(through(&hub, route, &f.tcp).await.is_empty());

        // Removed again: refused again.
        let (st, _) = hub
            .call(
                "DELETE",
                &format!("/sandbox-backends/{}", b["id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(st, 200);
        let n = f.seen.all().len();
        assert!(through(&hub, route, &f.socket).await.is_empty());
        assert_eq!(f.seen.all().len(), n);
    });
}

#[test]
fn secrets_never_come_back() {
    run(None, async {
        let hub = real::hub().await;
        const SECRET: &str = "5ec2e7-never-shown";
        let created = backend(
            &hub,
            json!({"name": "pve", "kind": "proxmox", "route": {"kind": "direct"},
                   "settings": {"url": "https://127.0.0.1:1", "token_id": "root@pam!t",
                                "node": "pve", "template": "9000"},
                   "secrets": {"token_secret": SECRET}}),
        )
        .await;
        assert_eq!(created["secrets_set"], json!(["token_secret"]));
        assert_eq!(created["status"], "unreachable", "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        let (st, _) = hub
            .call(
                "POST",
                "/sandbox-backends",
                Some(
                    json!({"name": "x", "kind": "proxmox", "route": {"kind": "direct"},
                    "settings": {}, "secrets": {"password": "x"}}),
                ),
            )
            .await;
        assert_eq!(st, 400, "unknown secret names are refused");
        let (st, _) = hub
            .call(
                "POST",
                "/sandbox-backends",
                Some(
                    json!({"name": "x", "kind": "firecracker", "route": {"kind": "direct"},
                    "settings": {}}),
                ),
            )
            .await;
        assert_eq!(st, 400, "built-in backends aren't configured on the Hub");

        let (_, patched) = hub
            .call(
                "PATCH",
                &format!("/sandbox-backends/{id}"),
                Some(json!({"name": "pve 2"})),
            )
            .await;
        assert_eq!(patched["secrets_set"], json!(["token_secret"]));
        let list = hub.get("/sandbox-backends").await;
        for v in [&created, &patched, &list] {
            assert!(!v.to_string().contains(SECRET), "{v}");
        }
        let row = db::sandboxes::get(&hub.state.db, &id)
            .await
            .unwrap()
            .unwrap();
        assert!(!String::from_utf8_lossy(row.sealed_secrets.as_deref().unwrap()).contains(SECRET));

        // Removing it.
        let (_, patched) = hub
            .call(
                "PATCH",
                &format!("/sandbox-backends/{id}"),
                Some(json!({"secrets": {"token_secret": null}})),
            )
            .await;
        assert_eq!(patched["secrets_set"], json!([]));
        assert_eq!(patched["status"], "misconfigured", "{patched}");

        // The guest download wants an unused join token, not a login.
        let http = turnout_hub::tls::http().build().unwrap();
        let url = format!("{}/guest/turnoutd?arch=x86_64", hub.url);
        let st = http
            .get(&url)
            .bearer_auth(real::TOKEN)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(st, 401);
        let jt = hub.sched_join_token("box").await;
        let url = format!("{}/guest/turnoutd?arch=riscv64", hub.url);
        let st = http
            .get(&url)
            .bearer_auth(&jt)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(st, 404);
    });
}
