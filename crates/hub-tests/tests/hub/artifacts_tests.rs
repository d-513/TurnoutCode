//! The artifacts folder of a project on two real nodes, with a scripted agent.

use crate::real;

use real::{Hub, TOKEN, git, hub, node, run};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use turnout_protocol::ids::ProjectId;

/// Answers every prompt; with `WRITE` in it, it writes `notes/by-agent.md` in the artifacts first.
/// Logs every prompt request, with the artifacts folder it was given, to `$1`. Plain `sh` and BSD-safe
/// `sed`, like the other scripted agents: the tests need no Python.
const AGENT: &str = r#"
log=$1
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"promptCapabilities\":{\"image\":true,\"embeddedContext\":true}}}" ;;
  *'"method":"session/new"'*)
    say "\"id\":$id,\"result\":{\"sessionId\":\"s-$$\"}" ;;
  *'"method":"session/prompt"'*)
    printf '{"dir":"%s","request":%s}\n' "$TURNOUT_ARTIFACTS" "$line" >> "$log"
    case "$line" in *WRITE*)
      mkdir -p "$TURNOUT_ARTIFACTS/notes"
      printf '# By the agent\n' > "$TURNOUT_ARTIFACTS/notes/by-agent.md"
      sleep 0.3 ;;
    esac
    say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"s-$$\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"ok\"}}}"
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  *'"id":'*) say "\"id\":$id,\"result\":{}" ;;
  esac
done
"#;

struct T {
    hub: Hub,
    p: ProjectId,
    log: PathBuf,
}

impl T {
    fn folder(&self, node: &str) -> PathBuf {
        self.hub
            .dir
            .path()
            .join(format!("{node}/code/app-turnout/.artifacts"))
    }
    fn on(&self, node: &str, path: &str) -> Option<String> {
        std::fs::read_to_string(self.folder(node).join(path)).ok()
    }
    fn write(&self, node: &str, path: &str, text: &str) {
        let f = self.folder(node).join(path);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    async fn list(&self) -> Value {
        self.hub
            .get(&format!("/projects/{}/artifacts", self.p))
            .await
    }
    async fn files(&self) -> Vec<String> {
        let l = self.list().await;
        let all = l["files"].as_array().unwrap().clone();
        all.iter()
            .map(|f| f["path"].as_str().unwrap().to_owned())
            .collect()
    }
    async fn put(&self, path: &str, bytes: &[u8]) -> Value {
        let url = format!(
            "{}/projects/{}/artifacts/file?path={path}",
            self.hub.url, self.p
        );
        let r = turnout_hub::tls::http()
            .build()
            .unwrap()
            .put(url)
            .bearer_auth(TOKEN)
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.json().await.unwrap()
    }
    /// Until `check` holds.
    async fn until(&self, what: &str, check: impl AsyncFn() -> bool) {
        for _ in 0..300 {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never: {what}; the Hub has {:?}", self.files().await);
    }
    async fn node_id(&self, name: &str) -> String {
        let all = self.hub.get("/nodes").await;
        let n = all.as_array().unwrap().iter().find(|n| n["name"] == name);
        n.unwrap()["id"].as_str().unwrap().to_owned()
    }
    /// A chat on `node` and branch, done with its first message.
    async fn chat(&self, node: &str, branch: &str, prompt: &str) -> String {
        let req = json!({
            "title": format!("Chat on {node}"), "branch": branch, "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": self.node_id(node).await, "prompt": prompt,
            "depends_on": [],
        });
        let b = self
            .hub
            .post(&format!("/projects/{}/blocks", self.p), req)
            .await;
        let id = b["id"].as_str().unwrap().to_owned();
        self.done(&id).await;
        id
    }
    async fn done(&self, id: &str) {
        let url = format!("/blocks/{id}");
        for _ in 0..300 {
            let s = self.hub.get(&url).await["block"]["status"].clone();
            assert_ne!(s, "failed", "{}", self.hub.get(&url).await);
            if s == "completed" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{}", self.hub.get(&url).await);
    }
    /// What the agent got, in order: `{dir, prompt}`.
    fn prompts(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| {
                let mut v: Value = serde_json::from_str(l).unwrap();
                json!({"dir": v["dir"].take(), "prompt": v["request"]["params"]["prompt"].take()})
            })
            .collect()
    }
}

#[test]
fn artifacts_are_one_folder_on_every_node() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("log");
    let agent = format!("sh {} {}", script.display(), log.display());
    run(Some(&agent), shared(log));
}

async fn shared(log: PathBuf) {
    let hub = hub().await;
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p: ProjectId = p["id"].as_str().unwrap().parse().unwrap();
    let t = T { hub, p, log };
    let a = node(&t.hub, "node-a").await;
    let b = node(&t.hub, "node-b").await;

    // Every agent is told where the folder is.
    let on_a = t.chat("node-a", "main", "hi").await;
    t.chat("node-b", "feat/b", "hi").await;
    let first = &t.prompts()[0];
    let text = first["prompt"][0]["text"].as_str().unwrap();
    let dir = t.folder("node-a").display().to_string();
    assert!(text.starts_with("## Artifacts\n"), "{text}");
    assert!(text.contains(&format!("`{dir}`")), "{text}");
    assert_eq!(first["dir"], dir);

    // What an agent writes is the chat's, and reaches the other node.
    let url = format!("/blocks/{on_a}/prompt");
    t.hub.post(&url, json!({"text": "WRITE it"})).await;
    t.done(&on_a).await;
    t.until("by-agent.md on node-b", async || {
        t.on("node-b", "notes/by-agent.md").as_deref() == Some("# By the agent\n")
    })
    .await;
    let l = t.list().await;
    assert_eq!(l["files"][0]["path"], "notes/by-agent.md");
    assert_eq!(l["files"][0]["block_id"], on_a.as_str());
    assert_eq!(l["files"][0]["title"], "By the agent");
    let events = t.hub.get(&format!("/blocks/{on_a}/events")).await;
    let told =
        events.as_array().unwrap().iter().any(|e| {
            e["payload"]["type"] == "artifact" && e["payload"]["path"] == "notes/by-agent.md"
        });
    assert!(told, "{events}");

    // By hand on a node: the same, without a chat.
    t.write("node-a", "plans/x.md", "# X\n");
    t.until("x.md on node-b", async || {
        t.on("node-b", "plans/x.md").as_deref() == Some("# X\n")
    })
    .await;
    assert_eq!(t.list().await["files"][1]["kind"], "plan");
    // From the Artifacts tab: to both.
    t.put("plans/x.md", b"# X from the user\n").await;
    for n in ["node-a", "node-b"] {
        t.until("the user's x.md", async || {
            t.on(n, "plans/x.md").as_deref() == Some("# X from the user\n")
        })
        .await;
    }
    // Deleted on one node: everywhere.
    std::fs::remove_file(t.folder("node-b").join("notes/by-agent.md")).unwrap();
    t.until("by-agent.md gone on node-a", async || {
        t.on("node-a", "notes/by-agent.md").is_none()
    })
    .await;
    assert!(
        !t.folder("node-a").join("notes").exists(),
        "empty folders go too"
    );

    // Both at once: nothing is lost, and both end up with the same.
    t.write("node-a", "plans/x.md", "# X by a\n");
    t.write("node-b", "plans/x.md", "# X by b\n");
    let both = async || {
        let all = t.files().await;
        let names = ["node-a", "node-b"];
        all.len() == 2
            && all.iter().all(|f| {
                let here = names.map(|n| t.on(n, f));
                here[0].is_some() && here[0] == here[1]
            })
    };
    t.until("one x.md and one copy, the same on both nodes", both)
        .await;
    let mut texts: Vec<String> = t
        .files()
        .await
        .iter()
        .map(|f| t.on("node-a", f).unwrap())
        .collect();
    texts.sort();
    assert_eq!(texts, ["# X by a\n", "# X by b\n"]);
    assert!(
        t.files().await.iter().any(|f| f.contains("(from node-")),
        "{:?}",
        t.files().await
    );

    // Written while the Hub couldn't hear it.
    b.stop(&t.hub).await;
    t.write("node-b", "offline.md", "while away\n");
    let b = node(&t.hub, "node-b").await;
    t.until("offline.md on node-a", async || {
        t.on("node-a", "offline.md").as_deref() == Some("while away\n")
    })
    .await;

    // Attachments are in the folder before the agent gets them, and it gets them its way.
    t.put("uploads/sketch.png", &ONE_PIXEL_PNG).await;
    t.put("uploads/notes.md", b"# Notes\n").await;
    let req = json!({"text": "look", "attachments": ["uploads/sketch.png", "uploads/notes.md"]});
    t.hub.post(&url, req).await;
    t.done(&on_a).await;
    let last = t.prompts().into_iter().rfind(|p| p["dir"] == dir).unwrap();
    let blocks = last["prompt"].as_array().unwrap();
    let kinds: Vec<&str> = blocks.iter().map(|b| b["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "text",
            "resource_link",
            "image",
            "resource_link",
            "resource"
        ]
    );
    let png = format!("{dir}/uploads/sketch.png");
    assert_eq!(blocks[1]["uri"], format!("file://{png}"));
    assert!(blocks[0]["text"].as_str().unwrap().contains(&png));
    assert_eq!(blocks[4]["resource"]["text"], "# Notes\n");
    let png = std::fs::read(t.folder("node-a").join("uploads/sketch.png")).unwrap();
    assert_eq!(png.len(), ONE_PIXEL_PNG.len());

    // None of it is in the repository.
    let main = t.hub.dir.path().join("node-a/code/app-turnout/main");
    assert_eq!(git(&main, &["status", "--porcelain"]).await, "");

    a.stop(&t.hub).await;
    b.stop(&t.hub).await;
}

/// A real picture: agents' images are shrunk before they are sent, and unreadable ones are not.
const ONE_PIXEL_PNG: [u8; 69] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];
