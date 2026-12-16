//! Chats that agents start, through the real path: a scripted agent calls Turnout's tool server of
//! a real node, which asks a real Hub.

use crate::real;

use real::{hub, node, run};
use serde_json::{Value, json};
use std::time::Duration;

/// Reads the tool server's address and token from `session/new` and calls tools with curl. A
/// prompt with PARENT starts a subagent and waits; one with CHILD is the subagent's task; a prompt
/// that brings a report is answered with what it says.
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
    *'Report from the chat'*) text "the parent saw the report" ;;
    *CHILD*) text "child finished the job" ;;
    *PARENT*)
      out=$(tool 7 spawn '{"task":"CHILD job","title":"Helper","branch":"new"}')
      case "$out" in *'Started chat'*) text "spawned" ;; *) text "spawn failed" ;; esac ;;
    *) text "done" ;;
    esac
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}");
}

#[test]
fn a_chat_starts_a_subagent_on_a_branch_of_its_own_and_hears_from_it() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let cmd = format!("sh {}", script.display());
    run(Some(&cmd), async {
        let hub = hub().await;
        let _laptop = node(&hub, "laptop").await;
        let p = hub.post("/projects", json!({"name": "app"})).await;
        let p = p["id"].as_str().unwrap().to_owned();
        let req = json!({
            "title": "Lead", "branch": "main", "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": null, "prompt": "PARENT go", "depends_on": [],
        });
        let lead = hub.post(&format!("/projects/{p}/blocks"), req).await;
        let lead = lead["id"].as_str().unwrap().to_owned();

        let blocks = async || -> Vec<Value> {
            let g = hub.get(&format!("/projects/{p}/graph")).await;
            let lanes = g["lanes"].as_array().unwrap().clone();
            let gone = g["cleaned_up"].as_array().cloned().unwrap_or_default();
            lanes
                .iter()
                .flat_map(|l| l["blocks"].as_array().unwrap().clone())
                .chain(gone)
                .collect()
        };
        until("the subagent exists", async || blocks().await.len() == 2).await;
        let all = blocks().await;
        let sub = all.iter().find(|b| b["id"] != lead.as_str()).unwrap();
        assert_eq!(sub["started_by"]["chat"], lead.as_str());
        assert_eq!(sub["started_by"]["detached"], false);
        assert_eq!(sub["started_by"]["persistent"], false, "one-shot");
        assert_eq!(sub["branch"], "main-helper", "a branch of Turnout's own");

        // It does the job, and its answer reaches the parent, which is woken by it.
        let sub_id = sub["id"].as_str().unwrap().to_owned();
        until("the parent saw the report", async || {
            let e = hub.get(&format!("/blocks/{lead}/events")).await;
            e.as_array()
                .unwrap()
                .iter()
                .any(|e| e["payload"]["text"] == "the parent saw the report")
        })
        .await;
        let e = hub.get(&format!("/blocks/{lead}/events")).await;
        let kinds: Vec<String> = e
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["payload"]["type"] == "agent_message")
            .map(|e| e["payload"]["kind"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            kinds,
            ["message", "report"],
            "the task it wrote, the report it got"
        );
        let e = hub.get(&format!("/blocks/{sub_id}/events")).await;
        let said: Vec<&Value> = e
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["payload"]["type"] == "agent_message")
            .collect();
        assert_eq!(said[0]["payload"]["text"], "CHILD job");
        assert!(
            e.as_array()
                .unwrap()
                .iter()
                .any(|e| e["payload"]["text"] == "child finished the job")
        );

        // A one-shot that added nothing leaves no branch and no lane behind; it is still a chat.
        until("the subagent's branch is gone", async || {
            let g = hub.get(&format!("/projects/{p}/graph")).await;
            let lanes = g["lanes"].as_array().unwrap();
            let gone = g["cleaned_up"].as_array().cloned().unwrap_or_default();
            lanes.iter().all(|l| l["branch"] != "main-helper")
                && gone.iter().any(|b| b["id"] == sub_id.as_str())
        })
        .await;
        let g = hub.get(&format!("/projects/{p}/graph")).await;
        assert!(
            g["branches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|b| b != "main-helper"),
            "{g}"
        );
    });
}
