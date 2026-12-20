//! Slash commands, with a real Hub, a real runner and a scripted agent: the list the agent offers
//! reaches the Hub, a command reaches the agent as the text it was typed, and `/clear` makes the
//! next message go to a session that knows nothing before it.

use crate::real;

use real::{hub, node, run};
use serde_json::{Value, json};
use std::time::Duration;

/// Offers `compact` (with a hint) and `review` and two models when a session starts; logs `NEW` for a session and
/// `PROMPT <the request>` for each prompt; "SLOW" waits until the file `<log>.go` is there.
const AGENT: &str = r#"
log=$1; sid=none
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
update() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":$1}"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
  *'"method":"session/new"'*)
    sid=s$$; printf 'NEW\n' >> "$log"
    say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\",\"configOptions\":[{\"id\":\"model\",\"name\":\"Model\",\"type\":\"select\",\"category\":\"model\",\"currentValue\":\"big\",\"options\":[{\"value\":\"big\",\"name\":\"Big\"},{\"value\":\"small\",\"name\":\"Small\",\"description\":\"Quick\"}]}]}"
    update '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Free up context","input":{"hint":"<what to keep>"}},{"name":"review","description":"Review the changes"}]}' ;;
  *'"method":"session/prompt"'*)
    printf 'PROMPT %s\n' "$line" >> "$log"
    case "$line" in *SLOW*) while [ ! -e "$log.go" ]; do sleep 0.05; done ;; esac
    update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}'
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

#[test]
fn commands_reach_the_agent_and_clear_starts_over() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("log");
    let cmd = format!("sh {} {}", script.display(), log.display());
    run(Some(&cmd), test(log));
}

fn lines(log: &std::path::Path, kind: &str) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines()
        .filter(|l| l.starts_with(kind))
        .map(str::to_owned)
        .collect()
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

async fn test(log: std::path::PathBuf) {
    let hub = hub().await;
    let laptop = node(&hub, "laptop").await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap();
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "hello", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let b = b["id"].as_str().unwrap().to_owned();
    let idle =
        async |b: &str| hub.get(&format!("/blocks/{b}")).await["block"]["status"] == "completed";
    until("the first turn", async || {
        lines(&log, "PROMPT").len() == 1 && idle(&b).await
    })
    .await;

    // What the agent offers, for the chat and for the agent in general.
    for q in [format!("&block_id={b}"), String::new()] {
        let c = hub.get(&format!("/agent-commands?harness=codex{q}")).await;
        let names: Vec<_> = c["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["compact", "review"], "{c}");
        assert_eq!(c["commands"][0]["hint"], "<what to keep>");
        assert_eq!(c["commands"][1]["hint"], Value::Null);
    }
    // Another agent has offered nothing yet.
    let none = hub.get("/agent-commands?harness=claude_code").await;
    assert_eq!(none["commands"], json!([]));

    // The models it offered, for the choice of the agent that does git work.
    until("the models", async || {
        hub.get("/agent-models?harness=codex").await["models"][0].is_object()
    })
    .await;
    let m = hub.get("/agent-models?harness=codex").await;
    assert_eq!(
        m["models"],
        json!([
            {"id": "big", "name": "Big", "description": null},
            {"id": "small", "name": "Small", "description": "Quick"},
        ])
    );
    assert_eq!(
        hub.get("/agent-models?harness=claude_code").await["models"],
        json!([])
    );

    // A command is the text of the prompt, whole and alone.
    hub.post(
        &format!("/blocks/{b}/prompt"),
        json!({"text": "/compact keep the plan"}),
    )
    .await;
    until("the command", async || {
        lines(&log, "PROMPT").len() == 2 && idle(&b).await
    })
    .await;
    let sent = &lines(&log, "PROMPT")[1];
    assert!(
        sent.contains(r#""prompt":[{"text":"/compact keep the plan","type":"text"}]"#)
            || sent.contains(r#""text":"/compact keep the plan""#),
        "{sent}"
    );
    assert_eq!(sent.matches(r#""type":"text""#).count(), 1, "{sent}");

    // Not while the agent works.
    hub.post(&format!("/blocks/{b}/prompt"), json!({"text": "SLOW"}))
        .await;
    until("it works", async || {
        hub.get(&format!("/blocks/{b}")).await["block"]["work"].is_object()
    })
    .await;
    let (st, e) = hub.call("POST", &format!("/blocks/{b}/clear"), None).await;
    assert_eq!(st, 409, "{e}");
    std::fs::write(log.with_extension("go"), "").unwrap();
    until("the slow turn", async || {
        lines(&log, "PROMPT").len() == 3 && idle(&b).await
    })
    .await;

    // Cleared: a marker in the chat, and the next message goes to a new session that is told
    // nothing of what came before.
    assert_eq!(lines(&log, "NEW").len(), 1);
    let marker = hub.post(&format!("/blocks/{b}/clear"), json!({})).await;
    assert_eq!(marker["event_type"], "cleared");
    hub.post(
        &format!("/blocks/{b}/prompt"),
        json!({"text": "fresh start"}),
    )
    .await;
    until("the fresh turn", async || {
        lines(&log, "PROMPT").len() == 4 && idle(&b).await
    })
    .await;
    assert_eq!(
        lines(&log, "NEW").len(),
        2,
        "a new session, not the old one"
    );
    let fresh = &lines(&log, "PROMPT")[3];
    assert!(fresh.contains("fresh start"), "{fresh}");
    for before in ["hello", "keep the plan", "SLOW"] {
        assert!(!fresh.contains(before), "{before} was cleared: {fresh}");
    }
    // The chat itself still shows everything, with the marker between.
    let events = hub.get(&format!("/blocks/{b}/events")).await;
    let kinds: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| ["user_prompt", "cleared"].contains(&e["event_type"].as_str().unwrap()))
        .map(|e| e["event_type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_prompt",
            "user_prompt",
            "user_prompt",
            "cleared",
            "user_prompt"
        ]
    );
    laptop.stop(&hub).await;
}
