//! A language server for a branch's folder, through the Hub's WebSocket to a real node. The server
//! is a script (`sh`, `dd`, `sed`: nothing the developer's computer might lack).

use crate::real;

use real::{TOKEN, git, hub, node, run};
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// What the daemon's own test uses (`runner/lsp/mod.rs`), as a file.
const FAKE: &str = r#"#!/bin/sh
log="$1"
send() { printf 'Content-Length: %s\r\n\r\n%s' "${#1}" "$1"; }
while IFS= read -r line; do
  n=$(printf %s "$line" | tr -dc 0-9)
  case "$line" in Content-Length:*) len=$n ;; esac
  [ "$(printf %s "$line" | tr -d '\r')" = "" ] || continue
  body=$(dd bs=1 count="$len" 2>/dev/null)
  printf '%s\n' "$body" >> "$log"
  method=$(printf %s "$body" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  id=$(printf %s "$body" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$method" in
    initialize) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"hoverProvider\":true}}}" ;;
    textDocument/hover) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"contents\":\"fake hover\"}}" ;;
    textDocument/didOpen) send "{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///x\",\"diagnostics\":[]}}" ;;
    exit) exit 0 ;;
  esac
done
"#;

/// A WebSocket client with only what this test needs: text messages of under 64 KiB.
struct Ws(TcpStream);

impl Ws {
    /// `Err`: the status line of a refusal.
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
        if status.contains(" 101 ") {
            Ok(Ws(s))
        } else {
            Err(status)
        }
    }

    async fn send(&mut self, v: Value) {
        let text = v.to_string().into_bytes();
        let mut f = vec![0x81];
        if text.len() < 126 {
            f.push(0x80 | text.len() as u8);
        } else {
            f.push(0x80 | 126);
            f.extend((text.len() as u16).to_be_bytes());
        }
        f.extend([0, 0, 0, 0]); // the mask: all zeros leaves the bytes as they are
        f.extend(text);
        self.0.write_all(&f).await.unwrap();
    }

    /// The next text message; `None` when the Hub closed.
    async fn next(&mut self) -> Option<Value> {
        let read = async {
            let mut h = [0u8; 2];
            self.0.read_exact(&mut h).await.ok()?;
            let mut len = (h[1] & 0x7f) as usize;
            if len == 126 {
                len = self.0.read_u16().await.ok()? as usize;
            } else if len == 127 {
                len = self.0.read_u64().await.ok()? as usize;
            }
            let mut body = vec![0u8; len];
            self.0.read_exact(&mut body).await.ok()?;
            (h[0] & 0x0f == 1).then(|| serde_json::from_slice(&body).unwrap())
        };
        tokio::time::timeout(Duration::from_secs(20), read)
            .await
            .expect("a message in time")
    }

    async fn until(&mut self, mut found: impl FnMut(&Value) -> bool) -> Value {
        loop {
            let m = self.next().await.expect("the stream ended");
            if found(&m) {
                return m;
            }
        }
    }
}

#[test]
fn a_language_server_runs_in_the_folder_of_the_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake-ra");
    std::fs::write(&script, FAKE).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = tmp.path().join("received.log");
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::set_var(
            "TURNOUT_LSP_CMD_RUST",
            format!("{} {}", script.display(), log.display()),
        );
        std::env::set_var("TURNOUT_LSP_CMD_GO", "turnout-test-no-such-language-server");
    }
    run(None, lsp(&log));
}

async fn lsp(log: &Path) {
    let hub = hub().await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap().to_owned();
    let bare = hub.state.repos.bare_path(p.parse().unwrap());
    let seed = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    std::fs::write(seed.join("lib.rs"), "fn main() {}\n").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    let path =
        |server: &str, branch: &str| format!("/projects/{p}/lsp?branch={branch}&server={server}");

    // No node holds the branch; a server that doesn't exist is not asked for.
    assert!(
        Ws::connect(&hub.url, &path("rust", "main"))
            .await
            .err()
            .unwrap()
            .contains("503")
    );
    assert!(
        Ws::connect(&hub.url, &path("cobol", "main"))
            .await
            .err()
            .unwrap()
            .contains("400")
    );

    // A chat brings the branch to a node.
    let _laptop = node(&hub, "laptop").await;
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "hi", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let url = format!("/blocks/{}", b["id"].as_str().unwrap());
    for _ in 0..300 {
        if hub.get(&url).await["block"]["status"] == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let folder = hub.dir.path().join("laptop/code/app-turnout/main");
    assert!(folder.join("lib.rs").exists());

    let mut a = Ws::connect(&hub.url, &path("rust", "main")).await.unwrap();
    assert_eq!(a.next().await.unwrap()["turnout"], "starting");
    let ready = a.until(|m| m["turnout"] != "starting").await;
    assert_eq!(ready["turnout"], "ready");
    assert_eq!(ready["root"], folder.to_string_lossy().as_ref());
    assert!(
        ready["command"].as_str().unwrap().contains("fake-ra"),
        "{ready}"
    );
    let uri = format!("file://{}/lib.rs", folder.display());
    a.send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    )
    .await;
    let init = a.next().await.unwrap();
    assert_eq!(
        (
            init["id"].as_i64(),
            init["result"]["capabilities"]["hoverProvider"].as_bool()
        ),
        (Some(1), Some(true))
    );
    a.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))
        .await;
    a.send(json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "rust", "version": 1, "text": "fn main() {}\n"}}})).await;
    assert_eq!(
        a.next().await.unwrap()["method"],
        "textDocument/publishDiagnostics"
    );
    a.send(json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover", "params": {"textDocument": {"uri": uri}, "position": {"line": 0, "character": 3}}})).await;
    let hover = a.next().await.unwrap();
    assert_eq!(
        (hover["id"].as_i64(), hover["result"]["contents"].as_str()),
        (Some(2), Some("fake hover"))
    );

    // A second window shares the server: it is not initialized again.
    let mut b = Ws::connect(&hub.url, &path("rust", "main")).await.unwrap();
    let ready = b.until(|m| m["turnout"] == "ready").await;
    assert_eq!(ready["root"], folder.to_string_lossy().as_ref());
    b.send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    )
    .await;
    assert_eq!(
        b.next().await.unwrap()["result"]["capabilities"]["hoverProvider"],
        true
    );
    drop(a);
    drop(b);

    // A language nobody installed a server for is said so, and the stream ends.
    let mut g = Ws::connect(&hub.url, &path("go", "main")).await.unwrap();
    let missing = g.until(|m| m["turnout"] != "starting").await;
    assert_eq!(
        (missing["turnout"].as_str(), missing["tried"][0].as_str()),
        (
            Some("missing"),
            Some("turnout-test-no-such-language-server")
        )
    );
    assert!(g.next().await.is_none());

    // A branch this node doesn't have.
    assert!(
        Ws::connect(&hub.url, &path("rust", "nope"))
            .await
            .err()
            .unwrap()
            .contains("503")
    );

    let received = std::fs::read_to_string(log).unwrap();
    assert_eq!(
        received.matches("\"method\":\"initialize\"").count(),
        1,
        "{received}"
    );
}
