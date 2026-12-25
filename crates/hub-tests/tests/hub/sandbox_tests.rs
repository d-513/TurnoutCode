//! Sandbox backends:
//! * Incus (direct + via node, Fedora bootc VM default + containers, start/stop/destroy)
//! * Connected Docker / Podman Engine API (direct + via node, shared Fedora bootc base)
//! * Project-scoped sandboxes (1 per project auto-provisioned, reused, 2nd sandbox auto-named)
//! * Global `hub_guest_url` setting + per-backend `hub_url` + built-in backend overrides
//! * Security: nodes forward only to configured targets, secrets never come back, Proxmox is gone.

use crate::real::{self, Hub, run};
use axum::{Json, Router, extract::State, http::Uri, routing::any};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_hub::db;
use turnout_protocol::{ids::NodeId, model::NodeStatus, rpc::StreamHeader};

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

/// A fake Incus API: enough of it to probe, create, start, stop, exec, push files and delete.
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

/// A fake Docker / Podman Engine HTTP API.
fn fake_docker(seen: Seen) -> Router {
    async fn record(
        State(seen): State<Seen>,
        method: axum::http::Method,
        uri: Uri,
        body: String,
    ) -> (axum::http::StatusCode, String) {
        let line = format!(
            "{method} {}",
            uri.path_and_query().map_or("", |p| p.as_str())
        );
        seen.0.lock().unwrap().push((line, body));
        let path = uri.path();
        if path == "/_ping" {
            return (axum::http::StatusCode::OK, "OK".into());
        }
        if path == "/info" {
            return (
                axum::http::StatusCode::OK,
                json!({"ServerVersion": "podman 5.8.11", "host": {"security": {"rootless": true}}})
                    .to_string(),
            );
        }
        if path.starts_with("/images/") && path.ends_with("/json") {
            return (
                axum::http::StatusCode::OK,
                json!({"Id": "sha256:abc"}).to_string(),
            );
        }
        if path == "/containers/create" {
            return (
                axum::http::StatusCode::CREATED,
                json!({"Id": "ctr-123"}).to_string(),
            );
        }
        if path.starts_with("/containers/") && path.ends_with("/json") {
            return (
                axum::http::StatusCode::OK,
                json!({
                    "State": {"Status": "running"},
                    "Config": {"Labels": {"dev.turnout.sandbox": "1"}}
                })
                .to_string(),
            );
        }
        (axum::http::StatusCode::NO_CONTENT, String::new())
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

async fn start_fake(router: fn(Seen) -> Router, sock_name: &str) -> Fake {
    let seen = Seen::default();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join(sock_name);
    let unix = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = router(seen.clone());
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

async fn fake() -> Fake {
    start_fake(fake_incus, "incus.sock").await
}

async fn fake_oci() -> Fake {
    start_fake(fake_docker, "podman.sock").await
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

        // Opinionated default on Incus: Fedora bootc virtual-machine (`turnout-sandbox`).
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
        assert!(
            reqs[1].1.contains("\"type\":\"virtual-machine\""),
            "opinionated VM default: {}",
            reqs[1].1
        );
        assert!(
            reqs[1].1.contains("\"alias\":\"turnout-sandbox\""),
            "Fedora bootc alias: {}",
            reqs[1].1
        );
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

        // Stop & start lifecycle on a sandbox node.
        let child_id = child["id"].as_str().unwrap();
        let stopped = hub
            .post(&format!("/nodes/{child_id}/stop"), json!(null))
            .await;
        assert_eq!(stopped["status"], "offline");
        let started = hub
            .post(&format!("/nodes/{child_id}/start"), json!(null))
            .await;
        assert_eq!(started["status"], "provisioning");
        assert!(f.seen.all().iter().any(|(l, b)| l
            == &format!("PUT /1.0/instances/{instance}/state")
            && b.contains("\"action\":\"start\"")));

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

#[test]
fn connected_docker_podman_direct_and_via_node() {
    run(None, async {
        let hub = real::hub().await;
        let f = fake_oci().await;
        let _route = real::node(&hub, "route").await;
        let route = node_id(&hub, "route").await;

        let local = backend(
            &hub,
            json!({"name": "podman-local", "kind": "oci", "route": {"kind": "direct"},
                   "settings": {"socket": f.socket, "cpus": 3, "mem_mib": 6144}}),
        )
        .await;
        assert_eq!(local["status"], "ok", "{local}");
        assert_eq!(
            local["capabilities"],
            json!({"containers": true, "vms": false})
        );

        let via = backend(
            &hub,
            json!({"name": "podman-via", "kind": "oci",
                   "route": {"kind": "via_node", "node_id": route, "target": f.socket},
                   "settings": {"hub_url": "http://10.9.8.7:7878"}}),
        )
        .await;
        assert_eq!(via["status"], "ok", "{via}");

        // Direct local OCI accepts loopback hub_http_addr and rewrites to host.containers.internal.
        let id = local["id"].as_str().unwrap();
        let before = f.seen.all().len();
        let child = hub
            .post(
                &format!("/sandbox-backends/{id}/provision"),
                json!({"name": "ctr one"}),
            )
            .await;
        let instance = child["provider_instance"].as_str().unwrap().to_owned();
        assert!(instance.starts_with("tc-ctr-one-"), "{instance}");
        let reqs = f.seen.all()[before..].to_vec();
        let created = reqs
            .iter()
            .find(|(l, _)| l.starts_with("POST /containers/create"))
            .expect("container created");
        assert!(
            created.1.contains("localhost/turnout-sandbox:latest"),
            "shared Fedora bootc base: {}",
            created.1
        );
        assert!(
            created.1.contains("host.containers.internal"),
            "loopback rewritten for local Podman: {}",
            created.1
        );
        assert!(
            created.1.contains("\"NanoCpus\":3000000000"),
            "{}",
            created.1
        );

        // Stop, start, destroy.
        let child_id = child["id"].as_str().unwrap();
        hub.post(&format!("/nodes/{child_id}/stop"), json!(null))
            .await;
        hub.post(&format!("/nodes/{child_id}/start"), json!(null))
            .await;
        hub.post(&format!("/nodes/{child_id}/destroy"), json!(null))
            .await;
        assert!(
            f.seen
                .lines()
                .iter()
                .any(|l| l.starts_with(&format!("DELETE /containers/{instance}?force=true")))
        );
    });
}

#[test]
fn project_scoped_sandboxes_and_auto_provisioning() {
    run(None, async {
        let hub = real::hub().await;
        let f = fake().await;
        let incus = backend(
            &hub,
            json!({"name": "lab-incus", "kind": "incus", "route": {"kind": "direct"},
                   "settings": {"socket": f.socket, "hub_url": "http://10.0.0.1:7878"}}),
        )
        .await;
        let bid = incus["id"].as_str().unwrap().to_owned();

        let p1 = hub.post("/projects", json!({"name": "Alpha App"})).await;
        let p2 = hub.post("/projects", json!({"name": "Beta Service"})).await;
        let p1_id = p1["id"].as_str().unwrap();
        let p2_id = p2["id"].as_str().unwrap();

        // Starting a chat on Alpha App with `sandbox_backend_id` auto-provisions 1 VM for Alpha.
        let b1 = hub
            .post(
                &format!("/projects/{p1_id}/blocks"),
                json!({
                    "title": "First task",
                    "branch": "main",
                    "harness": "claude_code",
                    "sandbox_backend_id": bid,
                    "prompt": "hi",
                    "depends_on": []
                }),
            )
            .await;
        let s1_id = b1["target_node_id"]
            .as_str()
            .expect("resolved target_node_id")
            .to_owned();
        let nodes = hub.get("/nodes").await;
        let s1 = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == s1_id)
            .expect("auto-provisioned sandbox node");
        assert_eq!(s1["name"], "alpha-app");
        assert_eq!(s1["project_id"], p1_id);
        assert_eq!(s1["sandbox_backend"], bid);

        // Wait briefly for the background create to finish recording provider_instance.
        for _ in 0..40 {
            let n = db::nodes::get(&hub.state.db, s1_id.parse().unwrap())
                .await
                .unwrap()
                .unwrap();
            if n.provider_instance.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // Starting a second chat on Alpha App with the same `sandbox_backend_id` reuses `alpha-app`.
        let b2 = hub
            .post(
                &format!("/projects/{p1_id}/blocks"),
                json!({
                    "title": "Second task",
                    "branch": "feat/two",
                    "harness": "claude_code",
                    "sandbox_backend_id": bid,
                    "prompt": "hi again",
                    "depends_on": []
                }),
            )
            .await;
        assert_eq!(
            b2["target_node_id"].as_str(),
            Some(s1_id.as_str()),
            "reuses the project's existing sandbox"
        );

        // Creating a second VM explicitly for Alpha App auto-names it `alpha-app-2`.
        let s2 = hub
            .post(
                &format!("/sandbox-backends/{bid}/provision"),
                json!({"project_id": p1_id}),
            )
            .await;
        assert_eq!(s2["name"], "alpha-app-2");
        assert_eq!(s2["project_id"], p1_id);

        // Beta Service gets its own distinct sandbox `beta-service`.
        let b3 = hub
            .post(
                &format!("/projects/{p2_id}/blocks"),
                json!({
                    "title": "Beta task",
                    "branch": "main",
                    "harness": "claude_code",
                    "sandbox_backend_id": bid,
                    "prompt": "go",
                    "depends_on": []
                }),
            )
            .await;
        let s3_id = b3["target_node_id"].as_str().unwrap().to_owned();
        assert_ne!(s3_id, s1_id);
        let nodes = hub.get("/nodes").await;
        let s3 = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == s3_id)
            .unwrap();
        assert_eq!(s3["name"], "beta-service");
        assert_eq!(s3["project_id"], p2_id);
    });
}

#[test]
fn global_guest_hub_url_and_built_in_overrides() {
    run(None, async {
        let hub = real::hub().await;
        let f = fake().await;

        // Without global or per-backend hub_url on a loopback Hub, Incus provisioning refuses with
        // an actionable message.
        let incus = backend(
            &hub,
            json!({"name": "no-url", "kind": "incus", "route": {"kind": "direct"},
                   "settings": {"socket": f.socket}}),
        )
        .await;
        let bid = incus["id"].as_str().unwrap();
        let (st, err) = hub
            .call(
                "POST",
                &format!("/sandbox-backends/{bid}/provision"),
                Some(json!({"name": "box"})),
            )
            .await;
        assert_eq!(st, 409, "needs guest hub url: {err}");

        // Set global `hub_guest_url` in Hub settings -> now Incus succeeds using it!
        let (st, settings) = hub
            .call(
                "PATCH",
                "/settings",
                Some(json!({"hub_guest_url": "http://10.42.0.1:7878/"})),
            )
            .await;
        assert_eq!(st, 200, "{settings}");
        assert_eq!(settings["hub_guest_url"], "http://10.42.0.1:7878");

        let before = f.seen.all().len();
        let child = hub
            .post(
                &format!("/sandbox-backends/{bid}/provision"),
                json!({"name": "box"}),
            )
            .await;
        assert!(child["provider_instance"].is_string());
        let env = f.seen.all()[before..]
            .iter()
            .find(|(l, _)| l.contains("turnoutd.env"))
            .unwrap()
            .clone();
        assert!(env.1.contains("TURNOUT_HUB_URL=http://10.42.0.1:7878"));

        // Invalid guest URL is rejected; null clears it back to unset.
        let (st, _) = hub
            .call(
                "PATCH",
                "/settings",
                Some(json!({"hub_guest_url": "not-a-url"})),
            )
            .await;
        assert_eq!(st, 400);
        let (st, settings) = hub
            .call("PATCH", "/settings", Some(json!({"hub_guest_url": null})))
            .await;
        assert_eq!(st, 200);
        assert_eq!(settings["hub_guest_url"], Value::Null);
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
fn secrets_never_come_back_and_proxmox_is_gone() {
    run(None, async {
        let hub = real::hub().await;
        // Proxmox is completely removed.
        let (st, _) = hub
            .call(
                "POST",
                "/sandbox-backends",
                Some(
                    json!({"name": "pve", "kind": "proxmox", "route": {"kind": "direct"},
                    "settings": {}}),
                ),
            )
            .await;
        assert_eq!(st, 400, "proxmox must be rejected");

        const SECRET_CERT: &str =
            "-----BEGIN CERTIFICATE-----\nFAKECERT\n-----END CERTIFICATE-----";
        const SECRET_KEY: &str =
            "-----BEGIN PRIVATE KEY-----\n5ec2e7-never-shown\n-----END PRIVATE KEY-----";
        let created = backend(
            &hub,
            json!({"name": "incus-tls", "kind": "incus", "route": {"kind": "direct"},
                   "settings": {"url": "https://127.0.0.1:1"},
                   "secrets": {"client_cert": SECRET_CERT, "client_key": SECRET_KEY}}),
        )
        .await;
        assert_eq!(created["secrets_set"], json!(["client_cert", "client_key"]));
        let id = created["id"].as_str().unwrap().to_owned();
        let (st, _) = hub
            .call(
                "POST",
                "/sandbox-backends",
                Some(
                    json!({"name": "x", "kind": "incus", "route": {"kind": "direct"},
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
        assert_eq!(st, 400, "firecracker is built-in only");

        let (_, patched) = hub
            .call(
                "PATCH",
                &format!("/sandbox-backends/{id}"),
                Some(json!({"name": "incus-tls 2"})),
            )
            .await;
        assert_eq!(patched["secrets_set"], json!(["client_cert", "client_key"]));
        let list = hub.get("/sandbox-backends").await;
        for v in [&created, &patched, &list] {
            assert!(!v.to_string().contains("5ec2e7-never-shown"), "{v}");
        }
        let row = db::sandboxes::get(&hub.state.db, &id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !String::from_utf8_lossy(row.sealed_secrets.as_deref().unwrap())
                .contains("5ec2e7-never-shown")
        );

        // Removing secrets makes HTTPS Incus misconfigured.
        let (_, patched) = hub
            .call(
                "PATCH",
                &format!("/sandbox-backends/{id}"),
                Some(json!({"secrets": {"client_cert": null, "client_key": null}})),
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

#[test]
fn sandbox_git_author_and_idle_auto_stop() {
    run(None, async {
        let hub = real::hub().await;
        let f = start_fake(fake_docker, "podman.sock").await;

        // Configure sandbox Git author and a 15-minute idle auto-stop policy.
        let (st, s) = hub
            .call(
                "PATCH",
                "/settings",
                Some(json!({
                    "hub_guest_url": "http://10.0.0.1:7878",
                    "sandbox_git_name": "Ada Lovelace",
                    "sandbox_git_email": "ada@example.com",
                    "sandbox_idle_stop_mins": 15,
                })),
            )
            .await;
        assert_eq!(st, 200, "{s}");
        assert_eq!(s["sandbox_git_name"], "Ada Lovelace");
        assert_eq!(s["sandbox_git_email"], "ada@example.com");
        assert_eq!(s["sandbox_idle_stop_mins"], 15);

        let b = backend(
            &hub,
            json!({
                "name": "Local Podman",
                "kind": "oci",
                "route": {"kind": "direct"},
                "settings": {"socket": f.socket},
            }),
        )
        .await;
        let bid = b["id"].as_str().unwrap().to_owned();

        let (st, node) = hub
            .call(
                "POST",
                &format!("/sandbox-backends/{bid}/provision"),
                Some(json!({"name": "idle-box"})),
            )
            .await;
        assert_eq!(st, 200, "{node}");
        let nid: NodeId = node["id"].as_str().unwrap().parse().unwrap();

        // Provisioned container bootstrap must contain the Hub Settings Git identity.
        let create_body = f
            .seen
            .all()
            .into_iter()
            .find(|(line, _)| line.starts_with("POST /containers/create"))
            .unwrap()
            .1;
        assert!(
            create_body.contains("Ada Lovelace") && create_body.contains("ada@example.com"),
            "configured Git identity must be injected into guest bootstrap: {create_body}"
        );

        // Simulate the sandbox coming online.
        let t0 = turnout_protocol::now_ms();
        db::nodes::set_status(&hub.state.db, nid, NodeStatus::Online, t0)
            .await
            .unwrap();

        // First tick records first-idle timestamp (doesn't stop immediately).
        assert!(hub.sched.stop_idle_sandboxes(t0).await.unwrap().is_empty());
        // Before 15 minutes have elapsed, still running.
        assert!(
            hub.sched
                .stop_idle_sandboxes(t0 + 10 * 60_000)
                .await
                .unwrap()
                .is_empty()
        );
        // Once 15 minutes have elapsed with no active chats/terminals/apps, auto-stopped!
        let stopped = hub
            .sched
            .stop_idle_sandboxes(t0 + 16 * 60_000)
            .await
            .unwrap();
        assert_eq!(stopped, vec![nid]);
        assert!(
            f.seen
                .lines()
                .iter()
                .any(|line| line.starts_with("POST /containers/") && line.contains("/stop")),
            "expected container stop call"
        );
        let row = db::nodes::get(&hub.state.db, nid).await.unwrap().unwrap();
        assert_eq!(row.status, NodeStatus::Offline);
    });
}
