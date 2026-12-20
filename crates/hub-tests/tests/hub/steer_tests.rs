//! Send now: a waiting message goes into the running turn, with a real runner and a scripted agent.

use crate::real;

use real::{hub, node, run};
use serde_json::{Value, json};
use std::time::Duration;

/// `$2` = "steers": it advertises `_meta.steering` and a prompt that says SLOW goes on until it is
/// steered (the steering is logged and then answered `injected`); else until the file `<log>.go` is there.
/// Every prompt and steering request is logged.
const AGENT: &str = r#"
log=$1; steers=$2; sid=none; slow=""
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
text() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}}"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    if [ "$steers" = steers ]; then
      say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{},\"_meta\":{\"steering\":{\"supported\":true}}}"
    else
      say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}"
    fi ;;
  *'"method":"session/new"'*) sid=s$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"_session/steering"'*)
    printf 'STEER %s\n' "$line" >> "$log"
    say "\"id\":$id,\"result\":{\"outcome\":\"injected\"}"
    if [ -n "$slow" ]; then
      text "after the steer"
      say "\"id\":$slow,\"result\":{\"stopReason\":\"end_turn\"}"
      slow=""
    fi ;;
  *'"method":"session/prompt"'*)
    printf 'PROMPT %s\n' "$line" >> "$log"
    case "$line" in
    *SLOW*) text "working"
      if [ "$steers" = steers ]; then slow=$id; else while [ ! -e "$log.go" ]; do sleep 0.05; done; say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}"; fi ;;
    *) text "done"; say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
    esac ;;
  esac
done
"#;

fn agent(steers: bool) -> (tempfile::TempDir, String, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("log");
    let how = if steers { "steers" } else { "waits" };
    let cmd = format!("sh {} {} {how}", script.display(), log.display());
    (dir, cmd, log)
}

#[test]
fn a_waiting_message_goes_into_the_running_turn() {
    let (_dir, cmd, log) = agent(true);
    run(Some(&cmd), steered(log));
}

#[test]
fn an_agent_that_cannot_steer_gets_it_when_the_turn_ends() {
    let (_dir, cmd, log) = agent(false);
    run(Some(&cmd), cannot(log));
}

async fn chat(hub: &real::Hub) -> String {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap();
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "SLOW", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    b["id"].as_str().unwrap().to_owned()
}

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}");
}

async fn events(hub: &real::Hub, b: &str) -> Vec<Value> {
    let e = hub.get(&format!("/blocks/{b}/events")).await;
    e.as_array().unwrap().clone()
}

fn log_lines(log: &std::path::Path, kind: &str) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines()
        .filter(|l| l.starts_with(kind))
        .map(str::to_owned)
        .collect()
}

async fn steered(log: std::path::PathBuf) {
    let hub = hub().await;
    let laptop = node(&hub, "laptop").await;
    let b = chat(&hub).await;
    until("the agent says it can take messages", async || {
        let d = hub.get(&format!("/blocks/{b}")).await;
        d["block"]["work"]["can_steer"] == true
    })
    .await;

    let second = hub
        .post(
            &format!("/blocks/{b}/prompt"),
            json!({"text": "use sqlite"}),
        )
        .await;
    let second = second["id"].as_str().unwrap().to_owned();
    // It waits, as it always did.
    assert!(log_lines(&log, "STEER").is_empty());

    let r = hub
        .post(&format!("/blocks/{b}/messages/{second}/steer"), json!({}))
        .await;
    assert_eq!(r["delivered"], true, "{r}");
    let d = hub.get(&format!("/blocks/{b}")).await;
    assert_eq!(
        d["block"]["work"]["turn"],
        second.as_str(),
        "it is what the agent is on"
    );
    let steers = log_lines(&log, "STEER");
    assert_eq!(steers.len(), 1);
    assert!(
        steers[0].contains("use sqlite") && steers[0].contains("promptRequired"),
        "{steers:?}"
    );

    until("the turn is over", async || {
        hub.get(&format!("/blocks/{b}")).await["block"]["status"] == "completed"
    })
    .await;
    // Not sent again at the end of the turn.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        log_lines(&log, "PROMPT").len(),
        1,
        "{:?}",
        log_lines(&log, "PROMPT")
    );
    assert_eq!(
        hub.get(&format!("/blocks/{b}")).await["block"]["status"],
        "completed"
    );

    // What the agent said after taking it belongs to it, so it comes after it in the chat.
    let events = events(&hub, &b).await;
    let after = events
        .iter()
        .find(|e| e["payload"]["text"] == "after the steer")
        .unwrap_or_else(|| panic!("the agent went on: {events:#?}"));
    assert_eq!(after["turn"], second.as_str(), "{after}");
    let before = events
        .iter()
        .find(|e| e["payload"]["text"] == "working")
        .unwrap();
    assert_ne!(before["turn"], second.as_str());

    // Idle again: there is nothing to steer into.
    let third = hub
        .post(&format!("/blocks/{b}/prompt"), json!({"text": "thanks"}))
        .await;
    let third = third["id"].as_str().unwrap().to_owned();
    until("it answered", async || log_lines(&log, "PROMPT").len() == 2).await;
    let r = hub
        .post(&format!("/blocks/{b}/messages/{third}/steer"), json!({}))
        .await;
    assert_eq!(r["delivered"], false);
    assert!(r["reason"].is_string(), "{r}");
    laptop.stop(&hub).await;
}

async fn cannot(log: std::path::PathBuf) {
    let hub = hub().await;
    let laptop = node(&hub, "laptop").await;
    let b = chat(&hub).await;
    until("the agent works", async || {
        let d = hub.get(&format!("/blocks/{b}")).await;
        d["block"]["work"]["can_steer"] == false
    })
    .await;
    let second = hub
        .post(
            &format!("/blocks/{b}/prompt"),
            json!({"text": "use sqlite"}),
        )
        .await;
    let second = second["id"].as_str().unwrap().to_owned();
    let r = hub
        .post(&format!("/blocks/{b}/messages/{second}/steer"), json!({}))
        .await;
    assert_eq!(r["delivered"], false, "{r}");
    assert!(r["reason"].as_str().unwrap().contains("can't take"), "{r}");
    std::fs::write(log.with_extension("go"), "").unwrap();
    // It goes on waiting and is sent when the turn ends.
    until("the message arrived", async || {
        log_lines(&log, "PROMPT").len() == 2
    })
    .await;
    assert!(log_lines(&log, "STEER").is_empty());
    assert!(log_lines(&log, "PROMPT")[1].contains("use sqlite"));
    laptop.stop(&hub).await;
}
