//! Sync between folders, the Hub and origin when connections break: a push whose answer never
//! arrives, a link that goes down while a node works on, a fetch whose caller gives up.

use crate::real;

use real::{Hub, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;
use turnout_protocol::{
    PROTOCOL_VERSION,
    framing::{read_frame, write_frame},
    ids::ProjectId,
    model::{IsolationTier, NodeCapabilities},
    rpc::{ALPN, DaemonToHub, GitService, Hello, HubToDaemon, StreamHeader},
};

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

/// A project whose `main` has one commit, and a clone of it in `seed`.
async fn seeded(hub: &Hub) -> (ProjectId, String) {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let bare = hub.state.repos.bare_path(p);
    let dir = hub.dir.path();
    git(dir, &["clone", "-q", bare.to_str().unwrap(), "seed"]).await;
    let a = commit(&dir.join("seed"), "a.txt", "a\n", "A").await;
    git(&dir.join("seed"), &["push", "-q", "origin", "HEAD:main"]).await;
    (p, a)
}

async fn tip(hub: &Hub, p: ProjectId, branch: &str) -> Option<String> {
    hub.state.repos.tip(p, branch).await.unwrap()
}

fn pkt(s: &str) -> Vec<u8> {
    format!("{:04x}{s}", s.len() + 4).into_bytes()
}

/// A node offers a new branch and the link breaks before the Hub's answer arrives. Git has taken
/// the push by then; the Hub must still take the branch over, since the node's next push finds
/// nothing to send and would never ask again.
#[test]
fn a_push_whose_answer_never_arrives_still_counts() {
    run(None, async {
        let hub = hub().await;
        let (p, a) = seeded(&hub).await;
        let seed = hub.dir.path().join("seed");
        git(&seed, &["checkout", "-qb", "feat"]).await;
        let b = commit(&seed, "b.txt", "b\n", "B").await;

        let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .bind()
            .await
            .unwrap();
        let conn = endpoint.connect(hub.addr(), ALPN).await.unwrap();
        let (mut control, mut replies) = conn.open_bi().await.unwrap();
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: "test".into(),
            node_id: None,
            join_token: Some(hub.sched_join_token("laptop").await),
            name: "laptop".into(),
            isolation_tier: IsolationTier::Host,
            capabilities: NodeCapabilities::default(),
            git_name: None,
            git_email: None,
        };
        write_frame(&mut control, &StreamHeader::Control)
            .await
            .unwrap();
        write_frame(&mut control, &DaemonToHub::Hello(hello))
            .await
            .unwrap();
        let HubToDaemon::Welcome(welcome) = read_frame(&mut replies).await.unwrap() else {
            panic!("not welcomed");
        };

        let pack = tokio::process::Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(["pack-objects", "--stdout", "--revs", "-q"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = pack.stdin.unwrap();
        stdin
            .write_all(format!("{b}\n^{a}\n").as_bytes())
            .await
            .unwrap();
        drop(stdin);
        let mut pack_bytes = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut pack.stdout.unwrap(), &mut pack_bytes)
            .await
            .unwrap();
        let incoming = format!("refs/turnout/incoming/{}/feat", welcome.node_id);
        let zero = "0".repeat(40);
        let mut body = pkt(&format!("{zero} {b} {incoming}\0report-status\n"));
        body.extend(b"0000");
        body.extend(pack_bytes);

        let (mut s, mut r) = conn.open_bi().await.unwrap();
        let header = StreamHeader::Git {
            project_id: p,
            service: GitService::ReceivePack,
            advertise_refs: false,
        };
        write_frame(&mut s, &header).await.unwrap();
        s.write_all(&body).await.unwrap();
        s.finish().unwrap();
        // Gone before the answer.
        r.stop(0u32.into()).unwrap();

        until("feat is on the Hub", async || {
            tip(&hub, p, "feat").await.as_deref() == Some(b.as_str())
        })
        .await;
        until("the offer was taken", async || {
            hub.state
                .repos
                .rev_parse(p, &incoming)
                .await
                .unwrap()
                .is_none()
        })
        .await;
        drop((control, replies));
        conn.close(0u32.into(), b"bye");
        endpoint.close().await;
    });
}

/// The link goes down while a node keeps working on a branch it holds: a commit and a file. When it
/// is back, both reach the Hub, without anything else changing in the folder.
#[test]
fn work_done_while_the_link_was_down_reaches_the_hub() {
    run(None, async {
        let hub = hub().await;
        let (p, a) = seeded(&hub).await;
        let mut laptop = node(&hub, "laptop").await;
        let req = json!({
            "title": "Start", "branch": "main", "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": null, "prompt": "hi", "depends_on": [],
        });
        let chat = hub.post(&format!("/projects/{p}/blocks"), req).await;
        let url = format!("/blocks/{}", chat["id"].as_str().unwrap());
        until("the agent failed", async || {
            hub.get(&url).await["block"]["status"] == "failed"
        })
        .await;
        let folder = hub.dir.path().join("laptop/code/app");
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]).await, a);

        laptop.drop_link(&hub).await;
        let c = commit(&folder, "c.txt", "c\n", "C").await;
        std::fs::write(folder.join("wip.txt"), "wip\n").unwrap();
        // Recorded on the node meanwhile.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(tip(&hub, p, "main").await.as_deref(), Some(a.as_str()));

        laptop.relink().await;
        until("C is on the Hub", async || {
            tip(&hub, p, "main").await.as_deref() == Some(c.as_str())
        })
        .await;
        let lane = async || -> Value {
            let g = hub.get(&format!("/projects/{p}/graph")).await;
            let lanes = g["lanes"].as_array().unwrap().clone();
            lanes.into_iter().find(|l| l["branch"] == "main").unwrap()
        };
        until("wip is on the Hub", async || {
            lane().await["dirty"]["files"] == 1
        })
        .await;
        laptop.stop(&hub).await;
    });
}

/// Whoever asked for a fetch of origin gives up on it (a chat that doesn't wait longer, a browser
/// that closes the request). The fetch still finishes and the Hub's branches follow origin.
#[test]
fn a_fetch_nobody_waits_for_any_more_still_finishes() {
    run(None, async {
        let hub = hub().await;
        let dir = hub.dir.path();
        git(dir, &["init", "-q", "--bare", "-b", "main", "up.git"]).await;
        let up = dir.join("up.git");
        git(dir, &["clone", "-q", up.to_str().unwrap(), "seed"]).await;
        let seed = dir.join("seed");
        commit(&seed, "a.txt", "a\n", "A").await;
        git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
        let req = json!({"name": "app", "origin_url": up.to_str().unwrap()});
        let p = hub.post("/projects", req).await;
        let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();

        // Origin is far away: every connection takes a second to answer.
        let slow = dir.join("slow-ssh.sh");
        std::fs::write(&slow, "sleep 1\nexec sh -c \"$2\"\n").unwrap();
        let bare = hub.state.repos.bare_path(p);
        let url = format!("ssh://far{}", up.display());
        git(&bare, &["remote", "set-url", "origin", &url]).await;
        let ssh = format!("sh {}", slow.display());
        git(&bare, &["config", "core.sshCommand", &ssh]).await;

        let b = commit(&seed, "b.txt", "b\n", "B").await;
        git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
        let project = turnout_hub::db::projects::get(&hub.state.db, p)
            .await
            .unwrap()
            .unwrap();
        let fetch = turnout_hub::branches::refresh(&hub.state, &project);
        let gave_up = tokio::time::timeout(Duration::from_millis(300), fetch).await;
        assert!(gave_up.is_err(), "the fetch was that quick");
        until("main followed origin", async || {
            tip(&hub, p, "main").await.as_deref() == Some(b.as_str())
        })
        .await;
    });
}
