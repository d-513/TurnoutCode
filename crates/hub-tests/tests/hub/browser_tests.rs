//! A chat's browser through the real path: a scripted agent calls `browser_*` on the tool server of
//! a real node (with a real headless Chromium), against a page the test serves on the chat's `$TURNOUT_PORT_RANGE_START`.

use crate::real;

use real::{BROWSER_BLOCK, hub, node_from_block, run};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_daemon::runner::browser;

const PAGE: &str = r#"<!doctype html><title>Shop</title>
<button onclick="document.getElementById('out').textContent = 'Clicked once'">Buy</button>
<p id="out"></p>"#;

/// PORT: say the workspace port. GO: open the page there, click Buy by its ref, take a screenshot.
const AGENT: &str = r#"
sid=none; url=""; tok=""
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
text() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}}"; }
tool() {
  curl -s -X POST "$url" -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":$1,\"method\":\"tools/call\",\"params\":{\"name\":\"$2\",\"arguments\":$3}}"
}
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"sessionCapabilities\":{\"resume\":{}},\"mcpCapabilities\":{\"http\":true}}}" ;;
  *'"method":"session/new"'*)
    sid=s$$
    url=$(printf '%s' "$line" | sed -En 's/.*"url":"([^"]*)".*/\1/p')
    tok=$(printf '%s' "$line" | sed -En 's/.*Bearer ([0-9a-f]*)".*/\1/p')
    say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"session/prompt"'*)
    case "$line" in
    *PORT*) text "port=$TURNOUT_PORT_RANGE_START" ;;
    *GO*)
      snap=$(tool 1 browser_navigate "{\"url\":\"http://127.0.0.1:$TURNOUT_PORT_RANGE_START/\"}")
      ref=$(printf '%s' "$snap" | sed -En 's/.*button \\"Buy\\"[^[]*\[(e[0-9]+)\].*/\1/p')
      if [ -z "$ref" ]; then text "no button"; else
        out=$(tool 2 browser_click "{\"ref\":\"$ref\"}")
        case "$out" in *'Clicked once'*) text "clicked" ;; *) text "click failed" ;; esac
        tool 3 browser_screenshot '{}' >/dev/null
        text "shot taken"
      fi ;;
    *) text "done" ;;
    esac
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..600 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}");
}

async fn said(hub: &real::Hub, chat: &str, what: &str) -> bool {
    let e = hub.get(&format!("/blocks/{chat}/events")).await;
    e.as_array().unwrap().iter().any(|e| {
        e["payload"]["text"]
            .as_str()
            .is_some_and(|t| t.contains(what))
    })
}

#[test]
fn an_agent_opens_the_app_clicks_and_shows_a_screenshot() {
    if browser::find(None).is_none() {
        eprintln!(
            "skipped: no browser on PATH (chrome-headless-shell, chromium, google-chrome-stable)"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let cmd = format!("sh {}", script.display());
    run(Some(&cmd), async {
        let hub = hub().await;
        // The test listens on the chat's port on this computer: a block no other test takes.
        let _laptop = node_from_block(&hub, "laptop", BROWSER_BLOCK).await;
        let p = hub.post("/projects", json!({"name": "app"})).await;
        let p = p["id"].as_str().unwrap().to_owned();
        let req = json!({
            "title": "Shop", "branch": "main", "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": null, "prompt": "PORT?", "depends_on": [],
        });
        let chat = hub.post(&format!("/projects/{p}/blocks"), req).await;
        let chat = chat["id"].as_str().unwrap().to_owned();
        until("the agent named its port", async || {
            said(&hub, &chat, "port=").await
        })
        .await;
        let e = hub.get(&format!("/blocks/{chat}/events")).await;
        let port: u16 = e
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["payload"]["text"].as_str())
            .find_map(|t| t.strip_prefix("port="))
            .and_then(|p| p.trim().parse().ok())
            .expect("a port");

        // The app, on the chat's port.
        let server = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = server.accept().await {
                tokio::spawn(async move {
                    let mut b = vec![0; 8192];
                    let _ = s.read(&mut b).await;
                    let r = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                        PAGE.len()
                    );
                    let _ = s.write_all(r.as_bytes()).await;
                });
            }
        });

        until("the chat can be written to", async || {
            let b = hub.get(&format!("/blocks/{chat}")).await;
            b["block"]["status"] == "completed"
        })
        .await;
        hub.post(&format!("/blocks/{chat}/prompt"), json!({"text": "GO"}))
            .await;
        until("the screenshot", async || {
            said(&hub, &chat, "shot taken").await
        })
        .await;
        assert!(
            said(&hub, &chat, "clicked").await,
            "the click by ref worked"
        );

        let e = hub.get(&format!("/blocks/{chat}/events")).await;
        let media: Vec<&Value> = e
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["payload"]["type"] == "media")
            .collect();
        assert_eq!(media.len(), 1, "{media:?}");
        assert_eq!(media[0]["payload"]["mime"], "image/jpeg");
        let hash = media[0]["payload"]["hash"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            hub.state.vault.contains(&hash).await,
            "the Hub has the screenshot"
        );

        let b = hub.get(&format!("/blocks/{chat}")).await;
        assert_eq!(b["browser"]["title"], "Shop", "{b}");
        assert!(
            b["browser"]["url"]
                .as_str()
                .unwrap()
                .contains(&port.to_string()),
            "{b}"
        );
    });
}
