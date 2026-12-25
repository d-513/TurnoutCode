//! Agents that go to another branch: with `switch_branch`, `open_branch` or plain `git switch`, on a
//! real node with a scripted agent that calls Turnout's tool server with curl.

use crate::real;

use real::{git, hub, node, run};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

/// `@T@` is a folder of the test's. HOLD: work in the folder (one new file), wait for `@T@/release`,
/// commit. SWITCH: `git switch main`. OPENSWITCH: open main, switch to it, then close and open it.
const AGENT: &str = r#"
sid=none; url=""; tok=""
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
text() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}}"; }
tool() {
  curl -s -X POST "$url" -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":$1,\"method\":\"tools/call\",\"params\":{\"name\":\"$2\",\"arguments\":$3}}"
}
gc() { git -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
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
    *HOLD*)
      pwd > @T@/feat_dir
      echo b > b.txt
      touch @T@/holding
      while [ ! -f @T@/release ]; do sleep 0.05; done
      gc add b.txt && gc commit -qm b-work
      text "b done" ;;
    *OPENSWITCH*)
      tool 1 open_branch '{"branch":"main"}' > /dev/null
      tool 2 switch_branch '{"branch":"main"}' > /dev/null
      case "$(tool 3 close_branch '{"branch":"main"}')" in
      *"have main open"*) text "close: not open" ;; *) text "close: still open" ;;
      esac
      case "$(tool 4 open_branch '{"branch":"main"}')" in
      *"on main already"*) text "open: on it" ;; *) text "open: opened" ;;
      esac ;;
    *SWITCH*) git switch -q -c other; text "switched" ;;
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

fn with_agent(t: &Path, test: impl AsyncFnOnce() -> ()) {
    let script = t.join("agent.sh");
    let text = AGENT.replace("@T@", &t.display().to_string());
    std::fs::write(&script, text).unwrap();
    let cmd = format!("sh {}", script.display());
    run(Some(&cmd), test());
}

async fn chat(
    hub: &real::Hub,
    p: &str,
    branch: &str,
    parent: Option<&str>,
    prompt: &str,
) -> String {
    let req = json!({
        "title": prompt, "branch": branch, "parent_branch": parent,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": prompt, "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    b["id"].as_str().unwrap().to_owned()
}

async fn texts(hub: &real::Hub, id: &str) -> Vec<Value> {
    let e = hub.get(&format!("/blocks/{id}/events")).await;
    e.as_array()
        .unwrap()
        .iter()
        .map(|e| e["payload"].clone())
        .collect()
}

/// The agent said `text` (its chunks of one turn are one message).
async fn said(hub: &real::Hub, id: &str, text: &str) -> bool {
    let all = texts(hub, id).await;
    all.iter()
        .any(|p| p["type"] == "agent_msg" && p["text"].as_str().unwrap_or_default().contains(text))
}

/// Titles of Turnout's notes in a chat.
async fn notes(hub: &real::Hub, id: &str) -> Vec<String> {
    let all = texts(hub, id).await;
    all.iter()
        .filter(|p| p["raw"]["turnout"] == "branch")
        .map(|p| p["title"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// Chat A ends its turn after a plain `git switch main` in the folder of feat, where chat B still
/// works. The folder goes back to feat at once, with B's uncommitted file, and A goes on with main;
/// what B commits afterwards is on feat.
#[test]
fn a_shared_folder_goes_back_to_its_branch_when_one_chat_switched_it() {
    let t = tempfile::tempdir().unwrap();
    let t = t.path().to_owned();
    with_agent(&t.clone(), async move || {
        let hub = hub().await;
        let _laptop = node(&hub, "laptop").await;
        let p = hub.post("/projects", json!({"name": "app"})).await;
        let p = p["id"].as_str().unwrap().to_owned();
        let b = chat(&hub, &p, "feat", Some("main"), "HOLD").await;
        until("B works", async || t.join("holding").exists()).await;
        let feat = std::fs::read_to_string(t.join("feat_dir")).unwrap();
        let feat = Path::new(feat.trim()).to_owned();

        let a = chat(&hub, &p, "feat", None, "SWITCH").await;
        until("A is on other", async || {
            let blk = hub.get(&format!("/blocks/{a}")).await;
            blk["block"]["branch"] == "other"
        })
        .await;
        assert_eq!(git(&feat, &["branch", "--show-current"]).await, "feat");
        assert!(feat.join("b.txt").exists(), "B's file stayed");
        until("A was told", async || !notes(&hub, &a).await.is_empty()).await;
        let mine = notes(&hub, &a).await;
        assert!(
            mine.iter()
                .any(|n| n == "1 uncommitted file stayed on feat"),
            "{mine:?}"
        );
        let theirs = notes(&hub, &b).await;
        assert!(
            theirs
                .iter()
                .any(|n| n == "The folder of feat was on other for a while"),
            "{theirs:?}"
        );

        std::fs::write(t.join("release"), "").unwrap();
        until("B is done", async || said(&hub, &b, "b done").await).await;
        let repo = hub.dir.path().join("repos").join(format!("{p}.git"));
        until("B's commit reaches the Hub", async || {
            let log = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["log", "--format=%s", "feat"])
                .output()
                .await
                .unwrap();
            String::from_utf8_lossy(&log.stdout)
                .lines()
                .any(|l| l == "b-work")
        })
        .await;
        assert!(
            !git(&repo, &["log", "--format=%s", "main"])
                .await
                .contains("b-work")
        );
        let blk = hub.get(&format!("/blocks/{b}")).await;
        assert_eq!(blk["block"]["branch"], "feat", "B stays on feat");
    });
}

/// A branch the chat had open and then switched to is no longer open: closing it again fails, and
/// opening the branch it is on says so.
#[test]
fn a_branch_the_chat_switched_to_is_no_longer_open() {
    let t = tempfile::tempdir().unwrap();
    let t = t.path().to_owned();
    with_agent(&t.clone(), async move || {
        let hub = hub().await;
        let _laptop = node(&hub, "laptop").await;
        let p = hub.post("/projects", json!({"name": "app"})).await;
        let p = p["id"].as_str().unwrap().to_owned();
        let a = chat(&hub, &p, "feat", Some("main"), "OPENSWITCH").await;
        until("A's turn ended", async || said(&hub, &a, "open: ").await).await;
        assert!(
            said(&hub, &a, "close: not open").await,
            "{:?}",
            texts(&hub, &a).await
        );
        assert!(said(&hub, &a, "open: on it").await);
        let blk = hub.get(&format!("/blocks/{a}")).await;
        assert_eq!(blk["block"]["branch"], "main");
    });
}
