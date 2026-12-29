//! Terminals (`protocol/src/terminals.rs`): shells on a branch's folder on the node that has it,
//! through the Hub's PTY socket to real nodes. No chat and no agent: a terminal needs neither.

use crate::real;

use real::{Hub, TOKEN, git, hub, node_from_block, run};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

async fn project(hub: &Hub) -> String {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap().to_owned();
    let bare = hub.state.repos.bare_path(p.parse().unwrap());
    let seed = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    std::fs::write(
        seed.join(".turnout.toml"),
        "setup_cmd = \"echo setup-ran-here\"\n",
    )
    .unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    p
}

async fn terminals(hub: &Hub, p: &str) -> Value {
    hub.get(&format!("/projects/{p}/terminals?branch=main"))
        .await
}

async fn until(hub: &Hub, p: &str, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..600 {
        last = terminals(hub, p).await;
        if ok(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("waited for {what}: {last:#}");
}

fn list(v: &Value) -> Vec<Value> {
    v["terminals"].as_array().unwrap().clone()
}

async fn open(hub: &Hub, p: &str, extra: Value) -> (u16, Value) {
    let mut body = json!({"branch": "main", "node_id": null, "move_branch": false});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    hub.call("POST", &format!("/projects/{p}/terminals"), Some(body))
        .await
}

/// A WebSocket client for binary messages (the PTY's bytes). A task reads the frames, so waiting
/// for one can give up without losing any.
struct Ws {
    tx: tokio::net::tcp::OwnedWriteHalf,
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    seen: String,
}

impl Ws {
    async fn connect(url: &str, path: &str) -> Result<Ws, String> {
        let addr = url.trim_start_matches("http://").split('/').next().unwrap();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /api/v1{path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        let status = head.lines().next().unwrap().to_owned();
        if !status.contains(" 101 ") {
            return Err(status);
        }
        let (mut r, tx) = s.into_split();
        let (frames, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let mut h = [0u8; 2];
                if r.read_exact(&mut h).await.is_err() {
                    break;
                }
                let mut len = (h[1] & 0x7f) as usize;
                if len == 126 {
                    len = r.read_u16().await.unwrap() as usize;
                } else if len == 127 {
                    len = r.read_u64().await.unwrap() as usize;
                }
                let mut body = vec![0u8; len];
                if r.read_exact(&mut body).await.is_err() || h[0] & 0x0f == 8 {
                    break;
                }
                if frames.send(body).is_err() {
                    break;
                }
            }
        });
        Ok(Ws {
            tx,
            rx,
            seen: String::new(),
        })
    }

    async fn send(&mut self, bytes: &[u8]) {
        let mut f = vec![0x82, 0x80 | bytes.len() as u8];
        f.extend([0, 0, 0, 0]); // the mask: all zeros leaves the bytes as they are
        f.extend(bytes);
        self.tx.write_all(&f).await.unwrap();
    }

    /// Whether `needle` came within `wait`; what came is in `seen`.
    async fn wait_for(&mut self, needle: &str, wait: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + wait;
        while !self.seen.contains(needle) {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(Some(b)) => self.seen.push_str(&String::from_utf8_lossy(&b)),
                Ok(None) => panic!("closed: {}", self.seen),
                Err(_) => return false,
            }
        }
        true
    }

    /// Everything so far, once `needle` is in it.
    async fn until(&mut self, needle: &str) -> String {
        if !self.wait_for(needle, Duration::from_secs(30)).await {
            panic!("no {needle:?} in {:?}", self.seen);
        }
        self.seen.clone()
    }

    /// Type `line` until `needle` comes back: a shell's own start (its rc files, a prompt that
    /// sets the terminal up) may drop what was typed before it was ready.
    async fn ask(&mut self, line: &str, needle: &str) -> String {
        for _ in 0..15 {
            self.send(line.as_bytes()).await;
            if self.wait_for(needle, Duration::from_secs(3)).await {
                return self.seen.clone();
            }
        }
        panic!("no {needle:?} after typing {line:?}: {:?}", self.seen);
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

#[test]
fn terminals_open_on_the_node_with_the_branch_and_move_with_it() {
    run(None, async {
        let hub = hub().await;
        let p = project(&hub).await;

        // No node: nothing to open it on, and the branch is nowhere.
        let (st, e) = open(&hub, &p, json!({})).await;
        assert_eq!(st, 503, "{e}");
        let v = terminals(&hub, &p).await;
        assert!(v["node_id"].is_null() && list(&v).is_empty(), "{v}");

        let _laptop = node_from_block(&hub, "laptop", 90).await;
        let (st, one) = open(&hub, &p, json!({})).await;
        assert_eq!(st, 200, "{one}");
        assert_eq!(one["number"], 1);
        let laptop_id = one["node_id"].as_str().unwrap().to_owned();
        let v = until(&hub, &p, "running", |v| {
            list(v).iter().any(|t| t["state"] == "running")
        })
        .await;
        assert_eq!(v["node_id"], laptop_id, "the branch is on its node now");
        let folder = hub.dir.path().join("laptop/code/app");
        assert!(folder.join(".turnout.toml").exists());
        let folder = folder.canonicalize().unwrap_or(folder);

        // The shell: in the folder, after its setup, with a port block of its own.
        let pty = |t: &str| format!("/terminals/{t}/pty?cols=100&rows=30");
        let mut ws = Ws::connect(&hub.url, &pty(&id(&one))).await.unwrap();
        let setup = ws.until("setup-ran-here").await;
        assert!(setup.contains("setup-ran-here"));
        let at = format!(" at {}", folder.display());
        let out = ws
            .ask("echo \"marker-$TURNOUT_PORT_RANGE_START at $PWD\"\n", &at)
            .await;
        let port: u16 = out
            .split("marker-")
            .filter_map(|s| s.split(' ').next()?.parse().ok())
            .next()
            .unwrap_or_else(|| panic!("no port in {out:?}"));
        assert_eq!(port, 20000 + 10 * 90, "{out}");

        // What listens in it is its port, and can be stopped.
        ws.ask(
            "python3 -m http.server $TURNOUT_PORT_RANGE_START --bind 127.0.0.1 >/dev/null 2>&1 & echo server-$TURNOUT_PORT_RANGE_START\n",
            "server-2",
        )
        .await;
        let v = until(&hub, &p, "its port", |v| {
            list(v).iter().any(|t| {
                t["ports"]["open"]
                    .as_array()
                    .is_some_and(|o| o.iter().any(|o| o["port"] == port))
            })
        })
        .await;
        assert_eq!(list(&v)[0]["ports"]["start"], port);
        let (st, _) = hub
            .call(
                "POST",
                &format!("/terminals/{}/ports/{port}/stop", id(&one)),
                None,
            )
            .await;
        assert_eq!(st, 200);
        until(&hub, &p, "the port stopped", |v| {
            list(v).iter().all(|t| {
                t["ports"]["open"]
                    .as_array()
                    .is_none_or(|o| o.iter().all(|o| o["port"] != port))
            })
        })
        .await;
        drop(ws);

        // A second one on the same place; attaching again replays what was there.
        let (st, two) = open(&hub, &p, json!({})).await;
        assert_eq!((st, two["number"].clone()), (200, json!(2)), "{two}");
        assert_eq!(two["node_id"], laptop_id);
        let mut again = Ws::connect(&hub.url, &pty(&id(&one))).await.unwrap();
        let replay = again.until("marker-").await;
        assert!(replay.contains("setup-ran-here"), "{replay}");
        drop(again);

        // Another node is a move, with a yes; the old terminals end with it.
        let _desktop = node_from_block(&hub, "desktop", 100).await;
        let nodes = hub.get("/nodes").await;
        let desktop_id = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "desktop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (st, e) = open(&hub, &p, json!({"node_id": desktop_id})).await;
        assert_eq!(st, 409, "{e}");
        assert_eq!(e["code"], "branch_elsewhere", "{e}");
        let (st, three) = open(
            &hub,
            &p,
            json!({"node_id": desktop_id, "move_branch": true}),
        )
        .await;
        assert_eq!(st, 200, "{three}");
        assert_eq!(
            (three["node_id"].as_str(), three["number"].clone()),
            (Some(desktop_id.as_str()), json!(1))
        );
        let v = until(&hub, &p, "the old ones gone", |v| list(v).len() == 1).await;
        assert_eq!(v["node_id"], desktop_id);
        assert_eq!(id(&list(&v)[0]), id(&three));
        let gone = Ws::connect(&hub.url, &pty(&id(&one))).await.err().unwrap();
        assert!(gone.contains("404"), "{gone}");

        // Closing ends it.
        let (st, _) = hub
            .call("DELETE", &format!("/terminals/{}", id(&three)), None)
            .await;
        assert_eq!(st, 204);
        assert!(list(&terminals(&hub, &p).await).is_empty());
    });
}
