//! The repo's check after an agent's turn, with a real runner and a scripted agent.

mod real;

use real::{git, hub, node, run};
use serde_json::{Value, json};
use std::time::Duration;

/// Answers every prompt. "FIX" creates the file the check looks for. Every prompt is logged.
const AGENT: &str = r#"
log=$1; sid=none
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\("[^"]*"\|[0-9]*\),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
  *'"method":"session/new"'*) sid=s$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"session/prompt"'*)
    printf '%s\n' "$line" >> "$log"
    case "$line" in *FIX*) touch ok ;; esac
    say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"done\"}}}"
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

#[test]
fn the_node_runs_the_check_after_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("prompts");
    let agent = format!("sh {} {}", script.display(), log.display());
    run(Some(&agent), checks(log));
}

async fn checks(log: std::path::PathBuf) {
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
    let toml = "check_cmd = \"printf '\\\\033[32mchecking\\\\033[0m\\\\n'; test -f ok\"\n";
    std::fs::write(seed.join(".turnout.toml"), toml).unwrap();
    std::fs::write(seed.join(".gitignore"), "ok\n").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    let laptop = node(&hub, "laptop").await;

    let req = json!({
        "title": "t", "kind": "chat", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "plan_mode": false, "prompt": "hi", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let b = b["id"].as_str().unwrap().to_owned();

    // It fails: there is no `ok` yet.
    let failed = until_check(&hub, &b, 1).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["exit_code"], 1);
    assert_eq!(failed["output"], "checking", "colours are gone");
    let command = r"printf '\033[32mchecking\033[0m\n'; test -f ok";
    assert_eq!(failed["command"], command);
    assert_eq!(failed["snapshot"], Value::Null, "nothing uncommitted");
    let commit = git(&seed, &["rev-parse", "HEAD"]).await;
    assert_eq!(failed["commit"], commit);
    let events = hub.get(&format!("/blocks/{b}/events")).await;
    let running = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["payload"]["type"] == "check" && e["payload"]["state"] == "running");
    assert_eq!(
        running.unwrap()["payload"]["check_id"],
        failed["check_id"],
        "first it said that it runs"
    );
    let check = lane_check(&hub, &p).await;
    assert_eq!(check["last"]["state"], "failed");
    assert_eq!(check["last"]["block_id"], b.as_str());
    assert_eq!(check["running_since"], Value::Null);
    assert_eq!(
        hub.get(&format!("/blocks/{b}")).await["block"]["status"],
        "completed"
    );

    // The agent hears about it with the next message, and fixes it.
    hub.post(&format!("/blocks/{b}/prompt"), json!({"text": "FIX"}))
        .await;
    let passed = until_check(&hub, &b, 2).await;
    assert_eq!(passed["state"], "passed", "{passed}");
    assert_eq!(passed["exit_code"], 0);
    let prompts = std::fs::read_to_string(&log).unwrap();
    let second = prompts.lines().nth(1).unwrap();
    assert!(
        second.contains("Turnout ran the repository's check after that")
            && second.contains("failed (exit code 1)")
            && second.contains("checking"),
        "{second}"
    );
    assert_eq!(lane_check(&hub, &p).await["last"]["state"], "passed");

    // A turn that changed nothing isn't checked again.
    hub.post(&format!("/blocks/{b}/prompt"), json!({"text": "thanks"}))
        .await;
    until(&hub, &b, |e| {
        e.iter()
            .filter(|e| e["payload"]["type"] == "agent_msg")
            .count()
            >= 3
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(finished_checks(&hub, &b).await.len(), 2);
    laptop.stop(&hub).await;
}

async fn finished_checks(hub: &real::Hub, b: &str) -> Vec<Value> {
    let events = hub.get(&format!("/blocks/{b}/events")).await;
    events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["payload"])
        .filter(|p| p["type"] == "check" && p["state"] != "running")
        .cloned()
        .collect()
}

async fn until(hub: &real::Hub, b: &str, done: impl Fn(&[Value]) -> bool) {
    for _ in 0..400 {
        let events = hub.get(&format!("/blocks/{b}/events")).await;
        if done(events.as_array().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{}", hub.get(&format!("/blocks/{b}/events")).await);
}

/// The `n`th finished check of the chat.
async fn until_check(hub: &real::Hub, b: &str, n: usize) -> Value {
    for _ in 0..400 {
        if let Some(c) = finished_checks(hub, b).await.get(n - 1) {
            return c.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{}", hub.get(&format!("/blocks/{b}/events")).await);
}

async fn lane_check(hub: &real::Hub, p: &str) -> Value {
    let g = hub.get(&format!("/projects/{p}/graph")).await;
    let lanes = g["lanes"].as_array().unwrap();
    let main = lanes.iter().find(|l| l["branch"] == "main").unwrap();
    main["check"].clone()
}
