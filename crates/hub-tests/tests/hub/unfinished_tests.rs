//! A merge with conflicts that goes through every pair of hands: the Hub, two nodes and the editor.

use crate::real;

use real::{Hub, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

struct T {
    hub: Hub,
    p: String,
    chat: String,
}

impl T {
    fn url(&self, what: &str) -> String {
        format!("/projects/{}/{what}", self.p)
    }
    /// `feat` on a node.
    fn folder(&self, node: &str) -> PathBuf {
        let code = self.hub.dir.path().join(node).join("code");
        code.join("app-turnout/feat")
    }
    fn read(&self, node: &str, f: &str) -> String {
        std::fs::read_to_string(self.folder(node).join(f)).unwrap()
    }
    async fn status(&self, node: &str) -> String {
        git(&self.folder(node), &["status", "--short"]).await
    }
    /// The agent never starts, but by then the folder is ready.
    async fn agent_failed(&self) {
        let url = format!("/blocks/{}", self.chat);
        for _ in 0..300 {
            if self.hub.get(&url).await["block"]["status"] == "failed" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{}", self.hub.get(&url).await);
    }
    async fn prompt(&self) {
        let url = format!("/blocks/{}/prompt", self.chat);
        self.hub.post(&url, json!({"text": "go on"})).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.agent_failed().await;
    }
    async fn unfinished(&self) -> Value {
        let url = self.url("code/files?branch=feat");
        self.hub.get(&url).await["uncommitted"]["unfinished"].clone()
    }
    async fn save(&self, f: &str, text: &str) {
        let url = self.url("code/edit");
        let s = self.hub.post(&url, json!({"branch": "feat"})).await;
        let url = format!("{url}/{}", s["id"].as_str().unwrap());
        let at = self.url(&format!("code/file?branch=feat&path={f}"));
        let base = self.hub.get(&at).await["hash"].clone();
        let edit = json!({"op": "write", "path": f, "text": text, "base": base});
        let r = self.hub.post(&url, json!({ "edits": [edit] })).await;
        assert_eq!(r["stale"], json!([]));
        self.hub.call("DELETE", &url, None).await;
    }
    async fn commit(&self) -> (u16, Value) {
        let req = json!({"branch": "feat", "message": "By hand"});
        self.hub
            .call("POST", &self.url("code/commit"), Some(req))
            .await
    }
}

#[test]
fn a_merge_passes_from_hand_to_hand() {
    run(None, relay());
}

async fn relay() {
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
    let commit = async |branch: &str, name: &str| {
        for f in ["one", "two", "three", name] {
            std::fs::write(seed.join(f), format!("{name}\n")).unwrap();
        }
        git(&seed, &["add", "-A"]).await;
        git(&seed, &["commit", "-qm", name]).await;
        git(&seed, &["push", "-q", "origin", branch]).await;
    };
    commit("main", "base").await;
    git(&seed, &["checkout", "-qb", "feat"]).await;
    commit("feat", "ours").await;
    git(&seed, &["checkout", "-q", "main"]).await;
    commit("main", "theirs").await;
    let mut t = T {
        hub,
        p,
        chat: String::new(),
    };

    // The node has begun the merge before the agent gets to see the folder.
    let a = node(&t.hub, "a").await;
    // `main` into `feat`: the Reconcile step is in a chat on `feat`.
    let req = json!({"heads": ["main"], "base": "feat",
                     "reconcile": {"harness": "codex", "approve": true}});
    let r = t.hub.post(&t.url("branches/merge"), req).await;
    t.chat = r["chat"]["id"].as_str().unwrap().to_owned();
    t.agent_failed().await;
    let begun = "AA one\nA  theirs\nAA three\nAA two".replace("AA", "UU");
    assert_eq!(t.status("a").await, begun);
    assert!(t.read("a", "one").contains("\n>>>>>>> theirs/main\n"));

    // One is resolved in the editor, which marks it as such. The rest can't be committed.
    t.save("one", "both\n").await;
    assert!(
        t.status("a")
            .await
            .starts_with("M  one\nA  theirs\nUU three")
    );
    let left = |files: Value| json!({"kind": "merge", "theirs": "main", "conflicts": files});
    assert_eq!(t.unfinished().await, left(json!(["three", "two"])));
    let (st, e) = t.commit().await;
    assert_eq!(st, 409);
    assert_eq!(
        e["message"],
        "A merge is not finished on feat: there are unresolved conflicts in three, two. \
         Resolve them or abort it first."
    );

    // It goes to another node, and nothing of it stays behind.
    let b = node(&t.hub, "b").await;
    let nodes = t.hub.get("/nodes").await;
    let id = |name: &str| {
        let all = nodes.as_array().unwrap().iter();
        all.clone().find(|n| n["name"] == name).unwrap()["id"].clone()
    };
    let url = format!("/blocks/{}/actions", t.chat);
    let req = json!({"action": "move", "branch": null, "new_from": null, "with_changes": false,
                     "node_id": id("b")});
    t.hub.post(&url, req).await;
    assert_eq!(t.status("a").await, "");
    t.prompt().await;
    assert_eq!(t.status("b").await, "M  one\nA  theirs\nUU three\nUU two");
    std::fs::write(t.folder("b").join("two"), "both\n").unwrap();
    git(&t.folder("b"), &["add", "two"]).await;
    for _ in 0..100 {
        if t.unfinished().await == left(json!(["three"])) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(t.unfinished().await, left(json!(["three"])), "noticed");

    // That node goes away, and the rest is done without any.
    b.stop(&t.hub).await;
    a.stop(&t.hub).await;
    let req = json!({"branch": "feat", "grant_to": null});
    t.hub.post(&t.url("leases/force-unlock"), req).await;
    let (st, e) = t.commit().await;
    assert_eq!(st, 409);
    assert_eq!(
        e["message"],
        "A merge of main is not finished on feat (conflicts in three). Finish or abort it first."
    );
    t.save("three", "both\n").await;
    assert_eq!(t.unfinished().await, left(json!([])));

    // Back on the first one. `git status` knows what was resolved elsewhere.
    let a = node(&t.hub, "a").await;
    let url = format!("/blocks/{}/actions", t.chat);
    let req = json!({"action": "move", "branch": null, "new_from": null, "with_changes": false,
                     "node_id": id("a")});
    t.hub.post(&url, req).await;
    t.prompt().await;
    assert_eq!(t.status("a").await, "M  one\nA  theirs\nM  three\nM  two");
    let (st, c) = t.commit().await;
    assert_eq!(st, 200, "{c}");
    let log = ["log", "-1", "--format=%B%an", "feat"];
    assert_eq!(
        git(&bare, &log).await,
        "Merge main into feat\n\nBy hand\nTurnout"
    );
    let parents = git(&bare, &["log", "-1", "--format=%P", "feat"]).await;
    let tips = git(&bare, &["rev-parse", "feat~1", "main"]).await;
    assert_eq!(parents, tips.replace('\n', " "));
    assert_eq!(t.unfinished().await, Value::Null);
    assert_eq!(t.status("a").await, "");
    // Committed by hand, the Reconcile step is done too, without an approval.
    for _ in 0..100 {
        if !t.hub.get(&format!("/blocks/{}", t.chat)).await["block"]["reconciling"]
            .as_bool()
            .unwrap()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let chat = t.hub.get(&format!("/blocks/{}", t.chat)).await;
    assert_eq!(chat["block"]["reconciling"], false, "{chat}");

    // `main` takes it without a conflict.
    let req = json!({"heads": ["feat"], "base": "main"});
    let r = t.hub.post(&t.url("branches/merge"), req).await;
    assert_eq!(r["outcome"], "merged", "{r}");
    assert_eq!(git(&bare, &["show", "main:three"]).await, "both");
    a.stop(&t.hub).await;
}
