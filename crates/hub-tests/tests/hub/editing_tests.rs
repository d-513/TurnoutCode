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
        for _ in 0..200 {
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
        self.hub.dir.path().join("laptop/code/app-turnout/main")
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
