//! The Hub sees what happens to branches in Git, whoever did it: merges pushed from elsewhere, a
//! fast-forward, an agent that merges in its folder, an agent that switches branches.

use crate::real;

use real::{Hub, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

/// Answers every prompt. "MERGE": makes `fix` with a commit and merges it into main with a merge
/// commit; "SWITCH": switches the folder to a new branch `other`.
const AGENT: &str = r#"
sid=none
g() { git -c user.name=agent -c user.email=agent@example.com "$@" >&2; }
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"sessionCapabilities\":{\"resume\":{}}}}" ;;
  *'"method":"session/new"'*) sid=s$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"session/resume"'*) say "\"id\":$id,\"result\":{}" ;;
  *'"method":"session/prompt"'*)
    case "$line" in
    *MERGE*) g switch -qc fix && echo fix > fix.txt && g add fix.txt && g commit -qm Fix \
               && g switch -q main && g merge -q --no-ff -m "Merge fix" fix ;;
    *SWITCH*) g switch -qc other ;;
    esac
    say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"done\"}}}"
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

#[test]
fn the_hub_sees_what_happens_in_git() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let agent = format!("sh {}", script.display());
    run(Some(&agent), sees());
}

async fn graph(hub: &Hub, p: &str) -> Value {
    hub.get(&format!("/projects/{p}/graph")).await
}

fn lane<'a>(g: &'a Value, branch: &str) -> Option<&'a Value> {
    g["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["branch"] == branch)
}

async fn commit(dir: &Path, file: &str, message: &str) -> String {
    std::fs::write(dir.join(file), message).unwrap();
    git(dir, &["add", "-A"]).await;
    git(dir, &["commit", "-qm", message]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

/// Wait until the graph satisfies `ok`; returns it.
async fn until(hub: &Hub, p: &str, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
    let mut g = Value::Null;
    for _ in 0..400 {
        g = graph(hub, p).await;
        if ok(&g) {
            return g;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: {g:#}");
}

async fn sees() {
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
    commit(&seed, "a.txt", "A").await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    graph(&hub, &p).await;

    // A merge commit pushed from elsewhere.
    git(&seed, &["switch", "-qc", "feat"]).await;
    let feat = commit(&seed, "f.txt", "F").await;
    git(&seed, &["push", "-q", "origin", "feat"]).await;
    git(&seed, &["switch", "-q", "main"]).await;
    git(
        &seed,
        &["merge", "-q", "--no-ff", "-m", "Merge feat", "feat"],
    )
    .await;
    let merge = git(&seed, &["rev-parse", "HEAD"]).await;
    git(&seed, &["push", "-q", "origin", "main"]).await;
    let g = graph(&hub, &p).await;
    let m = &lane(&g, "feat").unwrap()["merged_into"];
    assert_eq!(m["base"], "main", "{g:#}");
    assert_eq!(m["head"], "feat");
    assert_eq!(m["commit"], merge.as_str());
    assert_eq!(m["block_id"], Value::Null, "nobody here did it");
    let _ = feat;

    // A fast-forward onto main of a branch the Hub had seen.
    git(&seed, &["switch", "-qc", "quick"]).await;
    let quick = commit(&seed, "q.txt", "Q").await;
    git(&seed, &["push", "-q", "origin", "quick"]).await;
    let g = graph(&hub, &p).await;
    assert_eq!(lane(&g, "quick").unwrap()["merged_into"], Value::Null);
    git(&seed, &["switch", "-q", "main"]).await;
    git(&seed, &["merge", "-q", "--ff-only", "quick"]).await;
    git(&seed, &["push", "-q", "origin", "main"]).await;
    let g = graph(&hub, &p).await;
    let m = &lane(&g, "quick").unwrap()["merged_into"];
    assert_eq!(m["base"], "main", "{g:#}");
    assert_eq!(m["commit"], quick.as_str());
    // Recorded once, however often it is looked at.
    graph(&hub, &p).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM branch_merges")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(n, 2);

    // An agent merges a branch of its own in its folder.
    let laptop = node(&hub, "laptop").await;
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "MERGE", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let b = b["id"].as_str().unwrap().to_owned();
    let g = until(&hub, &p, "the agent's merge is seen", |g| {
        lane(g, "fix")
            .is_some_and(|l| l["merged_into"]["base"] == "main" && l["parent_branch"] == "main")
    })
    .await;
    let fix = lane(&g, "fix").unwrap();
    assert_eq!(fix["merged_into"]["block_id"], b.as_str(), "{fix:#}");
    assert_eq!(fix["parent_branch"], "main");
    let main = &lane(&g, "main").unwrap()["tip"];
    assert_eq!(fix["merged_into"]["commit"], main["sha"]);
    assert_eq!(main["subject"], "Merge fix");

    // The agent switches to a new branch: the chat goes there, and the timeline knows it moved.
    until(&hub, &p, "the turn is over", |g| {
        lane(g, "main").unwrap()["blocks"][0]["status"] == "completed"
    })
    .await;
    hub.post(&format!("/blocks/{b}/prompt"), json!({"text": "SWITCH"}))
        .await;
    let g = until(&hub, &p, "the chat moved", |g| {
        // The chat is put there a moment before the move is written down.
        lane(g, "other").is_some_and(|l| l["blocks"][0]["id"] == b.as_str())
            && g["moves"].as_array().is_some_and(|m| !m.is_empty())
    })
    .await;
    let moves = g["moves"].as_array().unwrap();
    assert_eq!(moves.len(), 1, "{g:#}");
    assert_eq!(moves[0]["block_id"], b.as_str());
    assert_eq!(moves[0]["from_branch"], "main");
    assert_eq!(moves[0]["to_branch"], "other");
    assert_eq!(lane(&g, "other").unwrap()["parent_branch"], "main");
    assert!(
        lane(&g, "main").unwrap()["blocks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Starting a branch from main is no merge.
    assert_eq!(lane(&g, "other").unwrap()["merged_into"], Value::Null);
    laptop.stop(&hub).await;
}
