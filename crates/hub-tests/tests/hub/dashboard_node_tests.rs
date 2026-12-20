//! Posts to dashboards over a real connection that comes and goes: a Hub and a node with a real runner, and a
//! scripted agent whose "scripts" (this test) post with the address and token the chat was given.

use crate::real;

use real::{Hub, hub, node, run};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Writes what a chat's processes find in their environment to `$1` and answers every prompt.
const AGENT: &str = r#"
printf '%s\n%s\n' "$TURNOUT_DASHBOARDS" "$TURNOUT_DASHBOARDS_TOKEN" > "$1.part"; mv "$1.part" "$1"
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
  *'"method":"session/new"'*) say "\"id\":$id,\"result\":{\"sessionId\":\"s1\"}" ;;
  *'"method":"session/prompt"'*) say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

const BACKEND: &str = r#"
export function post(d, from) {
  if (d.n === undefined) throw new Error("post {n}");
  db.posts.add({n: d.n, by: d.by ?? null});
  return d.n;
}
export const all = () => db.posts.find({}, {sort: "at", limit: 1000}).map(r => [r.by, r.n]);
"#;

fn with_agent<F: Future<Output = ()>>(test: impl FnOnce(PathBuf) -> F) {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let env = dir.path().join("env");
    let cmd = format!("sh {} {}", script.display(), env.display());
    run(Some(&cmd), test(env));
}

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..1200 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}");
}

/// What a script of the chat has: where to post, and as whom.
#[derive(Clone)]
struct Script {
    http: reqwest::Client,
    url: String,
    token: String,
}

impl Script {
    async fn post(&self, name: &str, data: Value) -> (u16, Value) {
        let req = self.http.post(format!("{}/{name}/post", self.url));
        let res = req.bearer_auth(&self.token).json(&data).send().await;
        let res = res.unwrap();
        (res.status().as_u16(), res.json().await.unwrap())
    }
}

/// A project with the dashboard `d`, and a chat on the node that can post to it.
async fn chat(hub: &Hub, env: &Path) -> (String, Script) {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap().to_owned();
    for (file, text) in [("dashboard.toml", "title = \"D\""), ("backend.js", BACKEND)] {
        let path = format!("dashboards/d/{file}");
        hub.put_artifact(&p, &path, text).await;
    }
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "go", "depends_on": [],
    });
    hub.post(&format!("/projects/{p}/blocks"), req).await;
    until("the agent runs", async || env.exists()).await;
    let env = std::fs::read_to_string(env).unwrap();
    let (url, token) = env.trim().split_once('\n').unwrap();
    let script = Script {
        http: turnout_hub::tls::http().build().unwrap(),
        url: url.into(),
        token: token.into(),
    };
    (p, script)
}

async fn stored(hub: &Hub, p: &str) -> Vec<Value> {
    let call = json!({"function": "all", "args": []});
    let r = hub
        .post(&format!("/projects/{p}/dashboards/d/call"), call)
        .await;
    r["value"].as_array().unwrap().clone()
}

#[test]
fn posts_made_while_the_link_comes_and_goes_arrive_once_and_in_order() {
    with_agent(|env| async move {
        let hub = hub().await;
        let mut laptop = node(&hub, "laptop").await;
        let (p, s) = chat(&hub, &env).await;
        let sent = |n: i64| json!({"by": "one", "n": n});
        assert_eq!(s.post("d", sent(0)).await, (200, json!({"result": 0})));
        let (st, e) = s.post("d", json!({})).await;
        let said = e["error"].as_str().unwrap();
        assert!(st == 422 && said.starts_with("post {n}"), "{st} {said}");

        laptop.drop_link(&hub).await;
        for n in 1..5 {
            let (st, r) = s.post("d", sent(n)).await;
            assert_eq!((st, &r["queued"]), (202, &json!(true)), "{r}");
        }
        laptop.relink().await;
        until("the waiting ones arrive", async || {
            stored(&hub, &p).await.len() == 5
        })
        .await;
        let one: Vec<Value> = (0..5).map(|n| json!(["one", n])).collect();
        assert_eq!(stored(&hub, &p).await, one);

        // Several scripts post while the link breaks again and again.
        let mut queued = 0;
        for round in 0..6 {
            let scripts = ["a", "b", "c"].map(async |by| {
                let mut queued = 0;
                for n in round * 5..round * 5 + 5 {
                    let (st, r) = s.post("d", json!({"by": by, "n": n})).await;
                    assert!(st == 200 || st == 202, "{by} {n}: {st} {r}");
                    queued += (st == 202) as usize;
                }
                queued
            });
            let flap = async {
                laptop.drop_link(&hub).await;
                laptop.relink().await;
            };
            let (q, ()) = tokio::join!(futures::future::join_all(scripts), flap);
            queued += q.iter().sum::<usize>();
        }
        until("all are there", async || {
            stored(&hub, &p).await.len() >= 5 + 90
        })
        .await;
        let all = stored(&hub, &p).await;
        assert_eq!(all.len(), 95, "each once");
        for by in ["a", "b", "c"] {
            let of: Vec<_> = all.iter().filter(|r| r[0] == by).collect();
            let want: Vec<Value> = (0..30).map(|n| json!([by, n])).collect();
            assert_eq!(of, want.iter().collect::<Vec<_>>(), "in order");
        }
        println!("{queued} of 90 had to wait");
        laptop.stop(&hub).await;
    });
}

/// The Hub goes away in the middle of a call, the node restarts too: the post is still there.
#[test]
fn a_post_survives_a_call_that_is_cut_off_and_a_restart_of_the_node() {
    with_agent(|env| async move {
        let hub = hub().await;
        let laptop = node(&hub, "laptop").await;
        let (p, s) = chat(&hub, &env).await;
        // The dashboard is taken by a call that goes on, so the post waits at the Hub.
        let project = p.parse().unwrap();
        let slow = "const until = now() + 1500; while (now() < until) {} return 1;";
        let code = format!("{BACKEND}\nexport function slow() {{ {slow} }}");
        hub.put_artifact(&p, "dashboards/d/backend.js", &code).await;
        let call = json!({"function": "slow", "args": []});
        let path = format!("/projects/{p}/dashboards/d/call");
        let busy = async {
            let (st, r) = hub.call("POST", &path, Some(call)).await;
            assert_eq!(st, 200, "{r}");
        };
        let cut = async {
            until("the slow call runs", async || {
                hub.state.dashboards.waiting(project, "d") == 1
            })
            .await;
            let post = s.post("d", json!({"n": 1}));
            let away = async {
                until("the post waits behind it", async || {
                    hub.state.dashboards.waiting(project, "d") == 2
                })
                .await;
                laptop.drop_link(&hub).await;
            };
            let ((st, r), ()) = tokio::join!(post, away);
            assert_eq!((st, &r["queued"]), (202, &json!(true)), "{r}");
        };
        tokio::join!(busy, cut);
        laptop.stop(&hub).await;
        let laptop = node(&hub, "laptop").await;
        until("it arrives", async || !stored(&hub, &p).await.is_empty()).await;
        // Asked for twice, run once.
        tokio::time::timeout(Duration::from_secs(20), laptop.posts_answered())
            .await
            .expect("it still waits");
        assert_eq!(stored(&hub, &p).await, [json!([null, 1])]);
        laptop.stop(&hub).await;
    });
}

/// What somebody else on the computer, a web page or a stranger's chat could try.
#[test]
fn nobody_but_the_chat_can_post() {
    with_agent(|env| async move {
        let hub = hub().await;
        let laptop = node(&hub, "laptop").await;
        let (p, s) = chat(&hub, &env).await;
        let url = format!("{}/d/post", s.url);
        let post = |token: &str| {
            let req = s.http.post(&url).bearer_auth(token);
            req.json(&json!({"n": 1}))
        };
        let status = async |r: reqwest::RequestBuilder| r.send().await.unwrap().status().as_u16();
        assert_eq!(status(post("guess")).await, 401);
        assert_eq!(status(post(real::TOKEN)).await, 401);
        assert_eq!(status(s.http.post(&url).body("{}")).await, 401);
        assert_eq!(
            status(post(&s.token).header("origin", "http://evil.example")).await,
            403
        );
        assert_eq!(
            status(post(&s.token).header("host", "evil.example")).await,
            403
        );
        // The token opens nothing else.
        let mcp = s.url.replace("/dashboards", "/mcp");
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        assert_eq!(
            status(s.http.post(mcp).bearer_auth(&s.token).json(&list)).await,
            401
        );
        assert_eq!(
            status(
                s.http
                    .get(format!("{}/projects", hub.url))
                    .bearer_auth(&s.token)
            )
            .await,
            401
        );
        for name in ["..%2f..%2fx", "nope", "D"] {
            let (st, r) = s.post(name, json!({"n": 1})).await;
            assert!(
                (400..500).contains(&st) && r["error"].is_string(),
                "{name}: {st} {r}"
            );
        }

        // A dashboard that is for others says so.
        hub.put_artifact(
            &p,
            "dashboards/d/dashboard.toml",
            "title = \"D\"\nbranches = [\"fanout/*\"]",
        )
        .await;
        let (st, r) = s.post("d", json!({"n": 1})).await;
        let said = r["error"].as_str().unwrap();
        assert!(
            st == 404 && said.contains("`main`") && said.contains("`fanout/*`"),
            "{st} {said}"
        );
        assert!(stored(&hub, &p).await.is_empty());
        // The chat's own token still works for what it may.
        hub.put_artifact(&p, "dashboards/d/dashboard.toml", "title = \"D\"")
            .await;
        assert_eq!(s.post("d", json!({"n": 7})).await.0, 200);
        laptop.stop(&hub).await;
    });
}
