//! Undo points, going back with files, history rewritten on origin and pushing with lease, with a
//! real Hub (and a real runner where a folder is needed).

use crate::real;

use real::{Hub, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use turnout_protocol::ids::ProjectId;

// History is never lost: three tests, each with its own Hub, so that they run at once.
#[test]
fn origin_rewritten() {
    run(None, rewritten_on_origin());
}

#[test]
fn going_back_with_files() {
    run(None, going_back());
}

#[test]
fn going_back_with_files_to_a_message() {
    run(None, going_back_to_a_message());
}

async fn lane(hub: &Hub, p: ProjectId, branch: &str) -> Value {
    let g = hub.get(&format!("/projects/{p}/graph")).await;
    let lanes = g["lanes"].as_array().unwrap();
    lanes
        .iter()
        .find(|l| l["branch"] == branch)
        .unwrap()
        .clone()
}

async fn undo(hub: &Hub, p: ProjectId, branch: &str) -> Vec<Value> {
    let v = hub
        .get(&format!("/projects/{p}/branches/undo?branch={branch}"))
        .await;
    v.as_array().unwrap().clone()
}

async fn push(hub: &Hub, p: ProjectId, branch: &str) -> (u16, Value) {
    let url = format!("/projects/{p}/branches/push");
    hub.call("POST", &url, Some(json!({ "branch": branch })))
        .await
}

async fn sync(hub: &Hub, p: ProjectId) {
    hub.post(&format!("/projects/{p}/sync"), json!({})).await;
}

async fn commit(dir: &Path, file: &str, text: &str, message: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]).await;
    git(dir, &["commit", "-qm", message]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..300 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}");
}

/// Origin's history is rewritten, the branch here is rewritten, and both at once.
async fn rewritten_on_origin() {
    let hub = hub().await;
    let dir = hub.dir.path();
    let up = dir.join("up.git");
    git(dir, &["init", "-q", "--bare", "-b", "main", "up.git"]).await;
    git(dir, &["clone", "-q", up.to_str().unwrap(), "seed"]).await;
    let seed = dir.join("seed");
    let a = commit(&seed, "a.txt", "a\n", "A").await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    git(&seed, &["checkout", "-qb", "feat"]).await;
    commit(&seed, "f1.txt", "f1\n", "F1").await;
    let f2 = commit(&seed, "f2.txt", "f2\n", "F2").await;
    git(&seed, &["push", "-q", "origin", "feat"]).await;

    let req = json!({"name": "app", "origin_url": up.to_str().unwrap()});
    let p = hub.post("/projects", req).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let repos = &hub.state.repos;
    assert!(repos.ensure_local(p, "feat").await.unwrap());
    sync(&hub, p).await;
    assert_eq!(repos.seen(p, "feat").await.unwrap(), Some(f2.clone()));

    // Somebody force-pushes feat, while the Hub has a commit of its own on top of it.
    git(&seed, &["reset", "-q", "--hard", &a]).await;
    let f1b = commit(&seed, "f1.txt", "f1, again\n", "F1 again").await;
    git(&seed, &["push", "-qf", "origin", "feat"]).await;
    let bare = repos.bare_path(p);
    git(dir, &["clone", "-q", bare.to_str().unwrap(), "mine"]).await;
    let mine = dir.join("mine");
    git(&mine, &["checkout", "-q", "feat"]).await;
    let m = commit(&mine, "m.txt", "m\n", "M").await;
    git(&mine, &["push", "-q", "origin", "feat"]).await;
    sync(&hub, p).await;
    let l = lane(&hub, p, "feat").await;
    assert_eq!(
        l["origin_rewritten"],
        json!({"here": false, "mine": 1, "theirs": 1, "dropped": 2}),
        "{l}"
    );
    assert_eq!(
        (&l["behind_origin"], &l["ahead_origin"]),
        (&json!(0), &json!(0))
    );
    // Pushing would throw away theirs.
    let (st, e) = push(&hub, p, "feat").await;
    assert_eq!(st, 409, "{e}");
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("rewritten on origin"),
        "{e}"
    );

    // Take theirs, put mine on top: only M was never on origin.
    let url = format!("/projects/{p}/branches/rewritten");
    let r = hub
        .post(&url, json!({"branch": "feat", "choice": "replay"}))
        .await;
    assert_eq!(r["outcome"], "merged", "{r}");
    let new = r["commit"].as_str().unwrap().to_owned();
    assert_eq!(git(&bare, &["rev-parse", &format!("{new}^")]).await, f1b);
    assert_eq!(git(&bare, &["show", &format!("{new}:m.txt")]).await, "m");
    assert_eq!(git(&bare, &["log", "-1", "--format=%s", &new]).await, "M");
    let ls = git(&bare, &["ls-tree", "--name-only", &new]).await;
    assert_eq!(ls.lines().collect::<Vec<_>>(), ["a.txt", "f1.txt", "m.txt"]);
    let l = lane(&hub, p, "feat").await;
    assert_eq!(
        (&l["origin_rewritten"], &l["ahead_origin"]),
        (&Value::Null, &json!(1))
    );
    let points = undo(&hub, p, "feat").await;
    assert_eq!(points.len(), 1, "{points:?}");
    assert_eq!(
        (&points[0]["reason"], &points[0]["commit"]["sha"]),
        (&json!("replayed"), &json!(m))
    );
    assert_eq!(
        (&points[0]["brings_back"], &points[0]["drops"]),
        (&json!(3), &json!(2))
    );
    let (st, r) = push(&hub, p, "feat").await;
    assert_eq!((st, &r["replaced"]), (200, &json!(0)), "{r}");
    assert_eq!(git(&up, &["rev-parse", "feat"]).await, new);

    // Rewritten here (an amend), origin still as last seen: the Push button pushes with lease.
    git(&mine, &["fetch", "-q", "origin"]).await;
    git(&mine, &["reset", "-q", "--hard", "origin/feat"]).await;
    git(&mine, &["commit", "-q", "--amend", "-m", "M, amended"]).await;
    git(&mine, &["push", "-qf", "origin", "feat"]).await;
    let amended = git(&mine, &["rev-parse", "HEAD"]).await;
    let (st, r) = push(&hub, p, "feat").await;
    assert_eq!((st, &r["replaced"]), (200, &json!(1)), "{r}");
    assert_eq!(git(&up, &["rev-parse", "feat"]).await, amended);
    let points = undo(&hub, p, "feat").await;
    assert_eq!(
        (&points[0]["reason"], &points[0]["commit"]["sha"]),
        (&json!("replaced_on_origin"), &json!(new))
    );

    // Rewritten here again, and meanwhile somebody added to origin: the lease refuses.
    git(&seed, &["fetch", "-q", "origin"]).await;
    git(&seed, &["reset", "-q", "--hard", "origin/feat"]).await;
    commit(&seed, "n.txt", "n\n", "N").await;
    git(&seed, &["push", "-q", "origin", "feat"]).await;
    git(
        &mine,
        &["commit", "-q", "--amend", "-m", "M, amended twice"],
    )
    .await;
    git(&mine, &["push", "-qf", "origin", "feat"]).await;
    let (st, e) = push(&hub, p, "feat").await;
    assert_eq!(st, 409, "{e}");
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("changed after Turnout last looked"),
        "{e}"
    );
    sync(&hub, p).await;
    let l = lane(&hub, p, "feat").await;
    assert_eq!(l["origin_rewritten"]["here"], true, "{l}");
    let (st, e) = push(&hub, p, "feat").await;
    assert_eq!(st, 409, "{e}");
    assert!(
        e["message"].as_str().unwrap().contains("rewritten here"),
        "{e}"
    );
    // Keep mine.
    let r = hub
        .post(&url, json!({"branch": "feat", "choice": "keep_mine"}))
        .await;
    assert_eq!(r["replaced"], 2, "{r}");
    let tip = git(&bare, &["rev-parse", "feat"]).await;
    assert_eq!(git(&up, &["rev-parse", "feat"]).await, tip);
    sync(&hub, p).await;
    assert_eq!(lane(&hub, p, "feat").await["origin_rewritten"], Value::Null);

    // Rewritten on origin once more: take theirs, mine stays on a branch of its own.
    git(&seed, &["reset", "-q", "--hard", &a]).await;
    let theirs = commit(&seed, "t.txt", "t\n", "T").await;
    git(&seed, &["push", "-qf", "origin", "feat"]).await;
    sync(&hub, p).await;
    let r = hub
        .post(&url, json!({"branch": "feat", "choice": "take_theirs"}))
        .await;
    let kept = r["kept_on"].as_str().unwrap().to_owned();
    assert!(kept.starts_with("feat-before-20"), "{r}");
    assert_eq!(git(&bare, &["rev-parse", "feat"]).await, theirs);
    assert_eq!(git(&bare, &["rev-parse", &kept]).await, tip);
    assert_eq!(undo(&hub, p, "feat").await[0]["reason"], "took_theirs");

    // A replay that conflicts goes to an agent, which rebases.
    git(&mine, &["fetch", "-q", "origin"]).await;
    git(&mine, &["reset", "-q", "--hard", "origin/feat"]).await;
    commit(&mine, "t.txt", "mine\n", "Mine").await;
    git(&mine, &["push", "-q", "origin", "feat"]).await;
    git(&seed, &["reset", "-q", "--hard", &a]).await;
    commit(&seed, "t.txt", "theirs\n", "Theirs").await;
    git(&seed, &["push", "-qf", "origin", "feat"]).await;
    let before = git(&bare, &["rev-parse", "feat"]).await;
    let r = hub
        .post(&url, json!({"branch": "feat", "choice": "replay"}))
        .await;
    assert_eq!(
        (&r["outcome"], &r["conflicts"]),
        (&json!("conflicts"), &json!(["t.txt"])),
        "{r}"
    );
    assert_eq!(r["chat"]["reconciling"], true);
    assert_eq!(r["chat"]["title"], "Put feat on top of origin/feat");
    assert_eq!(git(&bare, &["rev-parse", "feat"]).await, before);
    let chat: turnout_protocol::ids::BlockId = r["chat"]["id"].as_str().unwrap().parse().unwrap();
    let detail = hub.get(&format!("/blocks/{chat}/events")).await;
    let prompt = detail[0]["payload"]["text"].as_str().unwrap();
    assert!(prompt.contains("git rebase --onto"), "{prompt}");
}

/// Go back to… with a node that has the branch, and with none.
async fn going_back() {
    let hub = hub().await;
    let (p, a) = seeded(&hub).await;
    let laptop = node(&hub, "laptop").await;
    chat(&hub, p, "Start").await;
    let folder = hub.dir.path().join("laptop/code/app-turnout/main");
    let bare = hub.state.repos.bare_path(p);

    // The agent commits, leaves something uncommitted, then throws both away.
    let b = commit(&folder, "a.txt", "b\n", "B").await;
    until("B on the Hub", async || {
        git(&bare, &["rev-parse", "main"]).await == b
    })
    .await;
    std::fs::write(folder.join("wip.txt"), "wip\n").unwrap();
    until("wip on the Hub", async || {
        lane(&hub, p, "main").await["dirty"]["files"] == 1
    })
    .await;
    git(&folder, &["reset", "-q", "--hard", &a]).await;
    git(&folder, &["clean", "-qfd"]).await;
    until("A on the Hub, B kept", async || {
        git(&bare, &["rev-parse", "main"]).await == a && !undo(&hub, p, "main").await.is_empty()
    })
    .await;
    let points = undo(&hub, p, "main").await;
    assert_eq!(points.len(), 1, "{points:?}");
    let pt = &points[0];
    assert_eq!(
        (&pt["reason"], &pt["by"], &pt["commit"]["sha"], &pt["files"]),
        (&json!("rewritten"), &json!("laptop"), &json!(b), &json!(1)),
    );
    assert_eq!((&pt["brings_back"], &pt["drops"]), (&json!(1), &json!(0)));

    // Going back puts the commit and the uncommitted work back into the folder.
    let url = format!("/projects/{p}/branches/undo");
    let points = hub
        .post(&url, json!({"branch": "main", "point": pt["id"]}))
        .await;
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]).await, b);
    assert_eq!(git(&bare, &["rev-parse", "main"]).await, b);
    assert_eq!(
        std::fs::read_to_string(folder.join("wip.txt")).unwrap(),
        "wip\n"
    );
    assert_eq!(lane(&hub, p, "main").await["dirty"]["files"], 1);
    // ... and is undoable itself.
    let back = &points.as_array().unwrap()[0];
    assert_eq!(
        (&back["reason"], &back["commit"]["sha"], &back["drops"]),
        (&json!("went_back"), &json!(a), &json!(1))
    );

    // Without a node, the Hub moves the branch, and the folder follows when it comes back.
    laptop.stop(&hub).await;
    let (st, e) = hub
        .call(
            "POST",
            &url,
            Some(json!({"branch": "main", "point": back["id"]})),
        )
        .await;
    assert_eq!(
        (st, &e["message"]),
        (503, &json!("main is on laptop, which is offline."))
    );
    let unlock = format!("/projects/{p}/leases/force-unlock");
    hub.post(&unlock, json!({"branch": "main", "grant_to": null}))
        .await;
    hub.post(&url, json!({"branch": "main", "point": back["id"]}))
        .await;
    assert_eq!(git(&bare, &["rev-parse", "main"]).await, a);
    assert_eq!(lane(&hub, p, "main").await["dirty"], Value::Null);
    let laptop = node(&hub, "laptop").await;
    chat(&hub, p, "Again").await;
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]).await, a);
    assert!(!folder.join("wip.txt").exists());
    assert_eq!(git(&folder, &["status", "--porcelain"]).await, "");
    laptop.stop(&hub).await;
}

/// Going back to an earlier message with its files, which also undoes another chat's work.
async fn going_back_to_a_message() {
    let hub = hub().await;
    let (p, a) = seeded(&hub).await;
    let laptop = node(&hub, "laptop").await;
    let first = chat(&hub, p, "Start").await;
    let folder = hub.dir.path().join("laptop/code/app-turnout/main");
    let bare = hub.state.repos.bare_path(p);
    let said = hub.get(&format!("/blocks/{first}/events")).await[0]["id"].clone();
    let b = commit(&folder, "a.txt", "b\n", "B").await;
    until("B on the Hub", async || {
        git(&bare, &["rev-parse", "main"]).await == b
    })
    .await;
    chat(&hub, p, "Fix login").await;
    std::fs::write(folder.join("wip.txt"), "wip\n").unwrap();
    until("wip on the Hub", async || {
        lane(&hub, p, "main").await["dirty"]["files"] == 1
    })
    .await;

    let url = format!("/blocks/{first}/rewind?event_id={}", said.as_str().unwrap());
    let preview = hub.get(&url).await;
    assert_eq!(
        preview,
        json!({"unavailable": null, "commits": 1, "uncommitted": true,
               "others": [{"block_id": preview["others"][0]["block_id"], "title": "Fix login", "changes": 1}]})
    );
    let url = format!("/blocks/{first}/rewind");
    let req = json!({"event_id": said, "text": "Once more", "restore_files": true});
    hub.post(&url, req).await;
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]).await, a);
    assert_eq!(git(&bare, &["rev-parse", "main"]).await, a);
    assert!(!folder.join("wip.txt").exists());
    let points = undo(&hub, p, "main").await;
    assert_eq!(
        (
            &points[0]["reason"],
            &points[0]["by"],
            &points[0]["commit"]["sha"],
            &points[0]["files"]
        ),
        (&json!("rewound"), &json!("Start"), &json!(b), &json!(1))
    );
    laptop.stop(&hub).await;
}

/// A project whose main has one commit, A.
async fn seeded(hub: &Hub) -> (ProjectId, String) {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let bare = hub.state.repos.bare_path(p);
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    let seed = hub.dir.path().join("seed");
    let a = commit(&seed, "a.txt", "a\n", "A").await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    (p, a)
}

/// Start a chat on main and wait for its agent to fail, which needs the folder first.
async fn chat(hub: &Hub, p: ProjectId, title: &str) -> String {
    let req = json!({
        "title": title, "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "hi", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let id = b["id"].as_str().unwrap().to_owned();
    let url = format!("/blocks/{id}");
    until("the agent failed", async || {
        hub.get(&url).await["block"]["status"] == "failed"
    })
    .await;
    id
}
