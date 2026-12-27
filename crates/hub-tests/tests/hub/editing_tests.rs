//! Editing a branch by hand, with a real runner.

use crate::real;

use real::{Hub, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use turnout_protocol::ids::ProjectId;

struct T {
    hub: Hub,
    p: ProjectId,
}

impl T {
    /// What the Code page shows.
    async fn files(&self) -> Vec<String> {
        let url = format!("/projects/{}/code/files?branch=main", self.p);
        let t = self.hub.get(&url).await;
        let all = t["entries"].as_array().unwrap().clone();
        all.iter()
            .filter(|e| !e["change"].is_null())
            .map(|e| format!("{}:{}", e["path"], e["change"]).replace('"', ""))
            .collect()
    }
    async fn file(&self, path: &str) -> Value {
        let url = format!("/projects/{}/code/file?branch=main&path={path}", self.p);
        self.hub.get(&url).await
    }
    async fn until(&self, path: &str, text: &str) {
        for _ in 0..600 {
            if self.file(path).await["text"] == text {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{path}: {}", self.file(path).await);
    }
    async fn open(&self) -> Value {
        let url = format!("/projects/{}/code/edit", self.p);
        self.hub.post(&url, json!({"branch": "main"})).await
    }
    async fn save(&self, s: &Value, edits: Value) -> Value {
        let url = format!(
            "/projects/{}/code/edit/{}",
            self.p,
            s["id"].as_str().unwrap()
        );
        self.hub.post(&url, json!({ "edits": edits })).await
    }
    async fn write(&self, path: &str, text: &str) -> Value {
        let base = self.file(path).await["hash"].clone();
        json!({"op": "write", "path": path, "text": text, "base": base})
    }
    async fn close(&self, s: &Value) {
        let url = format!(
            "/projects/{}/code/edit/{}",
            self.p,
            s["id"].as_str().unwrap()
        );
        assert_eq!(self.hub.call("DELETE", &url, None).await.0, 204);
    }
    /// Start a chat and wait for its agent to fail, which needs the folder first.
    async fn chat(&self) {
        let req = json!({
            "title": "t", "branch": "main", "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": null, "prompt": "hi", "depends_on": [],
        });
        let url = format!("/projects/{}/blocks", self.p);
        let b = self.hub.post(&url, req).await;
        let url = format!("/blocks/{}", b["id"].as_str().unwrap());
        for _ in 0..300 {
            if self.hub.get(&url).await["block"]["status"] == "failed" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{}", self.hub.get(&url).await);
    }
    fn folder(&self) -> PathBuf {
        self.hub.dir.path().join("laptop/code/app")
    }
    fn on_disk(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.folder().join(path)).ok()
    }
}

#[test]
fn edits_travel_between_hub_and_node() {
    run(None, travel());
}

async fn travel() {
    let hub = hub().await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let bare = hub.state.repos.bare_path(p);
    let wt = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    for (f, text) in [("a.txt", "one\n"), ("b.txt", "b\n"), ("c.txt", "c\n")] {
        std::fs::write(wt.join(f), text).unwrap();
    }
    git(&wt, &["add", "-A"]).await;
    git(&wt, &["commit", "-qm", "seed"]).await;
    git(&wt, &["push", "-q", "origin", "HEAD:main"]).await;
    let t = T { hub, p };

    // No node yet: the Hub keeps what was written ...
    let s = t.open().await;
    assert_eq!(s["node_id"], Value::Null);
    let edits = json!([
        t.write("a.txt", "from the hub\n").await,
        {"op": "write", "path": "src/new.txt", "text": "new\n", "base": null},
        {"op": "delete", "path": "b.txt"},
    ]);
    assert_eq!(t.save(&s, edits).await["stale"], json!([]));
    t.close(&s).await;
    // ... until a chat brings it to one.
    let laptop = node(&t.hub, "laptop").await;
    t.chat().await;
    assert_eq!(t.on_disk("a.txt").unwrap(), "from the hub\n");
    assert_eq!(t.on_disk("src/new.txt").unwrap(), "new\n");
    assert_eq!(t.on_disk("b.txt"), None);

    // Now the folder there is what is edited, and the Hub knows the result at once.
    let s = t.open().await;
    assert_eq!(s["node_name"], "laptop");
    let edits = json!([
        t.write("a.txt", "on the node\n").await,
        {"op": "rename", "from": "src", "to": "lib"},
    ]);
    let v = t.save(&s, edits).await;
    assert_eq!(v["saved"][0]["path"], "a.txt", "{v}");
    assert_eq!(t.on_disk("a.txt").unwrap(), "on the node\n");
    assert_eq!(t.on_disk("lib/new.txt").unwrap(), "new\n");
    let want = ["a.txt:modified", "b.txt:deleted", "lib/new.txt:added"];
    assert_eq!(t.files().await, want);
    assert_eq!(t.file("a.txt").await["hash"], v["saved"][0]["hash"]);

    // Somebody else was faster there.
    let late = t.write("a.txt", "mine\n").await;
    std::fs::write(t.folder().join("a.txt"), "theirs\n").unwrap();
    let v = t
        .save(&s, json!([late, {"op": "delete", "path": "c.txt"}]))
        .await;
    assert_eq!(v, json!({"saved": [], "stale": ["a.txt"]}));
    assert_eq!(t.on_disk("a.txt").unwrap(), "theirs\n");
    assert!(t.on_disk("c.txt").is_some());
    assert_eq!(t.file("a.txt").await["text"], "theirs\n");
    let edits = json!([t.write("a.txt", "mine\n").await]);
    assert_eq!(t.save(&s, edits).await["stale"], json!([]));

    let url = format!("/projects/{p}/code/commit");
    let req = json!({"branch": "main", "message": "By hand"});
    let c = t.hub.post(&url, req.clone()).await;
    let c = &c["commit"];
    assert_eq!(
        (&c["subject"], &c["author"]),
        (&json!("By hand"), &json!("Turnout"))
    );
    assert_eq!(git(&t.folder(), &["status", "--porcelain"]).await, "");
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await, "mine");
    assert_eq!(git(&bare, &["show", "main:lib/new.txt"]).await, "new");
    assert_eq!(t.files().await, Vec::<String>::new());
    let (st, e) = t.hub.call("POST", &url, Some(req)).await;
    assert_eq!(st, 409, "{e}");
    let edits = json!([t.write("a.txt", "left on the node\n").await]);
    t.save(&s, edits).await;
    t.close(&s).await;

    // After a restart the folder is followed again, without a chat: what was changed meanwhile ...
    laptop.stop(&t.hub).await;
    std::fs::write(t.folder().join("c.txt"), "while away\n").unwrap();
    let laptop = node(&t.hub, "laptop").await;
    t.until("c.txt", "while away\n").await;
    // ... and what is changed from now on.
    std::fs::write(t.folder().join("c.txt"), "c\n").unwrap();
    t.until("c.txt", "c\n").await;

    // The node is gone for good, as far as the user knows; the branch is taken from it.
    laptop.stop(&t.hub).await;
    let url = format!("/projects/{p}/code/edit");
    let req = Some(json!({"branch": "main"}));
    let (st, e) = t.hub.call("POST", &url, req).await;
    assert_eq!(
        (st, &e["message"]),
        (409, &json!("main is on laptop, which is offline."))
    );
    let url = format!("/projects/{p}/leases/force-unlock");
    t.hub
        .post(&url, json!({"branch": "main", "grant_to": null}))
        .await;
    let s = t.open().await;
    assert_eq!(t.file("a.txt").await["text"], "left on the node\n");
    let edits = json!([
        // Back to what is committed: nothing of the branch is uncommitted any more.
        t.write("a.txt", "mine\n").await,
    ]);
    t.save(&s, edits).await;
    assert_eq!(t.files().await, Vec::<String>::new());
    std::fs::write(t.folder().join("offline.txt"), "offline\n").unwrap();

    // Its old folder becomes what was written meanwhile, without losing what was in it.
    let laptop = node(&t.hub, "laptop").await;
    t.close(&s).await;
    t.chat().await;
    assert_eq!(t.on_disk("a.txt").unwrap(), "mine\n");
    assert_eq!(t.on_disk("offline.txt"), None);
    assert_eq!(git(&t.folder(), &["status", "--porcelain"]).await, "");
    let refs = git(
        &t.folder(),
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/turnout/carried",
        ],
    )
    .await;
    let kept = refs.lines().last().expect("kept in Git").to_owned();
    // A stash has untracked files in its third parent.
    let show = format!("{kept}^3:offline.txt");
    assert_eq!(git(&t.folder(), &["show", &show]).await, "offline");

    laptop.stop(&t.hub).await;
}

/// What the Hub is told is not synced yet.
async fn sync_view(t: &T) -> Value {
    let all = t.hub.get(&format!("/projects/{}/branch-sync", t.p)).await;
    all.as_array()
        .and_then(|a| a.iter().find(|v| v["sync"]["branch"] == "main"))
        .cloned()
        .unwrap_or(Value::Null)
}

async fn until_sync(t: &T, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let v = sync_view(t).await;
        if ok(&v) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: {}", sync_view(t).await);
}

#[test]
fn manual_sync_waits_for_the_button() {
    run(None, manual());
}

async fn manual() {
    let hub = hub().await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let bare = hub.state.repos.bare_path(p);
    let seed = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    std::fs::write(seed.join("a.txt"), "one\n").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    let t = T { hub, p };
    let _laptop = node(&t.hub, "laptop").await;
    t.chat().await;

    // Automatic is the default: a change reaches the Hub by itself and the view says "synced".
    assert_eq!(
        t.hub.get("/settings").await["sync_mode"],
        json!("automatic")
    );
    std::fs::write(t.folder().join("auto.txt"), "a\n").unwrap();
    for _ in 0..200 {
        if t.files().await.iter().any(|f| f.starts_with("auto.txt")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let v = until_sync(&t, "synced", |v| {
        v["sync"]["files_total"] == 0
            && v["sync"]["waiting"] == false
            && !v["sync"]["synced_at"].is_null()
    })
    .await;
    assert_eq!(v["node_name"], "laptop");
    assert_eq!(v["node_online"], true);

    // Manual: nothing goes by itself, and what has not gone is listed.
    let (st, _) = t
        .hub
        .call("PATCH", "/settings", Some(json!({"sync_mode": "manual"})))
        .await;
    assert_eq!(st, 200);
    std::fs::write(t.folder().join("manual.txt"), "m\n").unwrap();
    git(&t.folder(), &["add", "a.txt"]).await;
    std::fs::write(t.folder().join("a.txt"), "two\n").unwrap();
    git(&t.folder(), &["add", "a.txt"]).await;
    git(&t.folder(), &["commit", "-qm", "two"]).await;
    let v = until_sync(&t, "listed", |v| {
        v["sync"]["files_total"] == 1 && v["sync"]["unpushed_commits"] == 1
    })
    .await;
    assert_eq!(v["sync"]["files"][0]["path"], "manual.txt");
    assert_eq!(v["sync"]["files"][0]["kind"], "added");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!t.files().await.iter().any(|f| f.starts_with("manual.txt")));
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await, "one");

    // Sync now is the Code page's refresh: everything arrives and the view is clean.
    let url = format!("/projects/{p}/code/refresh");
    t.hub.post(&url, json!({"branch": "main"})).await;
    assert!(t.files().await.iter().any(|f| f.starts_with("manual.txt")));
    assert_eq!(git(&bare, &["show", "main:a.txt"]).await, "two");
    let v = until_sync(&t, "clean", |v| {
        v["sync"]["files_total"] == 0 && v["sync"]["unpushed_commits"] == 0
    })
    .await;
    assert_eq!(v["sync"]["progress"]["phase"], "done");

    // Back to automatic: a change that waits goes at once.
    std::fs::write(t.folder().join("later.txt"), "l\n").unwrap();
    until_sync(&t, "unsynced", |v| v["sync"]["files_total"] == 1).await;
    t.hub
        .call(
            "PATCH",
            "/settings",
            Some(json!({"sync_mode": "automatic"})),
        )
        .await;
    for _ in 0..200 {
        if t.files().await.iter().any(|f| f.starts_with("later.txt")) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("later.txt never arrived");
}

const WAIT_AGENT: &str = r#"
log=$1; sid=none
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
  *'"method":"session/new"'*)
    sid=s$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"session/prompt"'*)
    printf 'PROMPT\n' >> "$log"
    case "$line" in
    *WAIT*)
      while [ ! -e "$log.go" ]; do sleep 0.05; done ;;
    esac
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

#[test]
fn editing_works_concurrently_on_same_node_and_blocks_other_node() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, WAIT_AGENT).unwrap();
    let log = dir.path().join("log");
    let cmd = format!("sh {} {}", script.display(), log.display());
    run(Some(&cmd), concurrent_edit(log));
}

async fn concurrent_edit(log: PathBuf) {
    let hub = hub().await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let bare = hub.state.repos.bare_path(p);
    let seed = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    std::fs::write(seed.join("a.txt"), "one\n").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;

    let t = T { hub, p };
    let laptop = node(&t.hub, "laptop").await;
    let server = node(&t.hub, "server").await;
    let nodes = t.hub.get("/nodes").await;
    let node_id = |name: &str| {
        nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (n1, n2) = (node_id("laptop"), node_id("server"));

    // Start an active chat on laptop that stays running until `<log>.go` exists.
    let url = format!("/projects/{p}/blocks");
    let b1 = t
        .hub
        .post(
            &url,
            json!({
                "title": "active", "branch": "main", "parent_branch": null,
                "harness": "codex", "permission_mode": null, "effort": null,
                "target_node_id": n1, "prompt": "WAIT", "depends_on": [],
            }),
        )
        .await;
    let b1_id = b1["id"].as_str().unwrap().to_owned();
    for _ in 0..400 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(log.exists(), "agent never received prompt");
    assert_eq!(
        t.hub.get(&format!("/blocks/{b1_id}")).await["block"]["status"],
        "running"
    );

    // Editing on the same node succeeds while the chat is actively running.
    let tree = t
        .hub
        .get(&format!("/projects/{p}/code/files?branch=main"))
        .await;
    assert_eq!(tree["locked"], Value::Null, "{tree}");
    let s = t.open().await;
    assert_eq!(s["node_name"], "laptop");
    let edits = json!([t.write("a.txt", "edited while busy\n").await]);
    let saved = t.save(&s, edits).await;
    assert_eq!(saved["stale"], json!([]), "{saved}");
    assert_eq!(t.on_disk("a.txt").unwrap(), "edited while busy\n");
    assert_eq!(t.file("a.txt").await["text"], "edited while busy\n");

    // A chat targeting a second node queues while the edit session (and chat) hold main on laptop.
    let b2 = t
        .hub
        .post(
            &url,
            json!({
                "title": "other", "branch": "main", "parent_branch": null,
                "harness": "codex", "permission_mode": null, "effort": null,
                "target_node_id": n2, "prompt": "fast", "depends_on": [],
            }),
        )
        .await;
    let b2_id = b2["id"].as_str().unwrap().to_owned();
    assert_eq!(
        t.hub.get(&format!("/blocks/{b2_id}")).await["block"]["status"],
        "queued_for_lease"
    );

    // Even after the first chat finishes, the open edit session on laptop still blocks server.
    std::fs::write(log.with_extension("go"), "").unwrap();
    for _ in 0..400 {
        if t.hub.get(&format!("/blocks/{b1_id}")).await["block"]["status"] == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        t.hub.get(&format!("/blocks/{b1_id}")).await["block"]["status"],
        "completed"
    );
    assert_eq!(
        t.hub.get(&format!("/blocks/{b2_id}")).await["block"]["status"],
        "queued_for_lease"
    );

    // Closing the edit session releases main to server, which hydrates our edit and completes.
    t.close(&s).await;
    for _ in 0..400 {
        if t.hub.get(&format!("/blocks/{b2_id}")).await["block"]["status"] == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        t.hub.get(&format!("/blocks/{b2_id}")).await["block"]["status"],
        "completed"
    );
    let server_file = t.hub.dir.path().join("server/code/app/a.txt");
    assert_eq!(
        std::fs::read_to_string(server_file).unwrap(),
        "edited while busy\n"
    );

    laptop.stop(&t.hub).await;
    server.stop(&t.hub).await;
}
