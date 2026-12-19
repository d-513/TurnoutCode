//! A chat with a network of its own (`isolate_network`), through the real path: a Hub, a node and
//! a scripted ACP agent that calls Turnout's tool server and starts a server on a hard-coded port.

use crate::real;

use real::{hub, isolated_node, run};
use serde_json::json;
use std::io::{Read, Write};
use std::time::Duration;
use turnout_daemon::runner::netns;

/// Not a test of its own: the network helper (what `turnoutd` is when started as one).
#[test]
fn net_helper() {
    netns::helper_if_asked();
}

/// Not a test of its own: a web server on `$TURNOUT_TEST_SERVE` that says "Isolated".
#[test]
fn net_server() {
    let Ok(port) = std::env::var("TURNOUT_TEST_SERVE") else {
        return;
    };
    let l = std::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    for c in l.incoming() {
        let Ok(mut c) = c else { continue };
        let mut buf = [0u8; 2048];
        let _ = c.read(&mut buf);
        let body = "<html><head><title>Isolated</title></head></html>";
        let _ = write!(
            c,
            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
}

/// Says which network it is in, whether the tool server answers, and starts a server on
/// 3000 in the background. `@SERVER@` and `@LOG@` are filled in by the test.
const AGENT: &str = r#"
sid=none; url=""; tok=""
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
text() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}}"; }
tool() {
  curl -s -m 5 -X POST "$url" -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":$1,\"method\":\"tools/call\",\"params\":{\"name\":\"$2\",\"arguments\":$3}}"
}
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
    ns=$(readlink /proc/self/ns/net)
    case "$(tool 3 status '{}')" in *'"result"'*) t=yes ;; *) t=no ;; esac
    TURNOUT_TEST_SERVE=3000 @SERVER@ >@LOG@ 2>&1 &
    text "ns=$ns tools=$t"
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

fn netns_of(pid: &str) -> String {
    std::fs::read_link(format!("/proc/{pid}/ns/net"))
        .map(|l| l.display().to_string())
        .unwrap_or_default()
}

/// Processes in the network `ns`, and pasta processes made for this test's node.
fn leftovers(ns: &str, root: &str) -> Vec<String> {
    let mut out = vec![];
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let pid = e.file_name().to_string_lossy().into_owned();
        if pid.parse::<u32>().is_err() {
            continue;
        }
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
        let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|r| r.starts_with('Z')));
        if !zombie && (netns_of(&pid) == ns || (cmd.contains("pasta") && cmd.contains(root))) {
            out.push(format!("{pid} {cmd}"));
        }
    }
    out
}

#[test]
fn a_chat_with_its_own_network_works_and_is_reachable() {
    if let Some(why) = netns::unavailable() {
        println!("SKIPPED a_chat_with_its_own_network_works_and_is_reachable: {why}");
        return;
    }
    let exe = std::env::current_exe().unwrap().display().to_string();
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    let serve = format!("'{exe}' --exact netns_tests::net_server");
    let log = dir.path().join("serve.log");
    let agent = AGENT
        .replace("@SERVER@", &serve)
        .replace("@LOG@", &log.display().to_string());
    std::fs::write(&script, agent).unwrap();
    let cmd = format!("sh {}", script.display());
    let helper = vec![
        exe.clone(),
        "--exact".into(),
        "netns_tests::net_helper".into(),
        "--nocapture".into(),
    ];
    run(Some(&cmd), async {
        let hub = hub().await;
        let laptop = isolated_node(&hub, "laptop", helper).await;
        let p = hub.post("/projects", json!({"name": "app"})).await;
        let p = p["id"].as_str().unwrap().to_owned();
        let req = json!({
            "title": "Net", "branch": "main", "parent_branch": null,
            "harness": "codex", "permission_mode": null, "effort": null,
            "target_node_id": null, "prompt": "go", "depends_on": [],
        });
        let chat = hub.post(&format!("/projects/{p}/blocks"), req).await;
        let chat = chat["id"].as_str().unwrap().to_owned();

        // The agent runs in a network of its own and still reaches the tool server.
        let mut said = String::new();
        for _ in 0..400 {
            let e = hub.get(&format!("/blocks/{chat}/events")).await;
            if let Some(t) = e.as_array().unwrap().iter().find_map(|e| {
                let t = e["payload"]["text"].as_str()?;
                t.starts_with("ns=").then(|| t.to_owned())
            }) {
                said = t;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let ns = said
            .strip_prefix("ns=")
            .and_then(|s| s.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        assert!(ns.starts_with("net:["), "{said:?}");
        assert_ne!(
            ns,
            netns_of("self"),
            "the agent is in this computer's network"
        );
        assert!(said.ends_with("tools=yes"), "{said:?}");

        // Its server on 3000 is reported with the block port this computer reaches it on.
        let mut found = None;
        for _ in 0..200 {
            let d = hub.get(&format!("/blocks/{chat}")).await;
            let ports = &d["ports"];
            if let Some(o) = ports["open"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["inner"] == 3000 && o["web"] == true)
            {
                let (start, end) = (
                    ports["start"].as_u64().unwrap(),
                    ports["end"].as_u64().unwrap(),
                );
                found = Some((o["port"].as_u64().unwrap(), start, end, o["title"].clone()));
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let Some((port, start, end, title)) = found else {
            let d = hub.get(&format!("/blocks/{chat}")).await;
            let log = std::fs::read_to_string(&log).unwrap_or_default();
            panic!("the server on 3000 is not reported: {}\n{log}", d["ports"]);
        };
        assert!((start..=end).contains(&port) && port != 3000);
        assert_eq!(title, "Isolated");
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
        s.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
        let mut page = String::new();
        s.read_to_string(&mut page).unwrap();
        assert!(page.contains("<title>Isolated</title>"), "{page}");

        // Gone from the node (moved to another branch): nothing of its network is left.
        let mv = json!({"action": "move", "branch": "other", "new_from": "main",
            "with_changes": false, "node_id": null});
        let (st, v) = hub
            .call("POST", &format!("/blocks/{chat}/actions"), Some(mv))
            .await;
        assert_eq!(st, 200, "{v}");
        let root = hub.dir.path().display().to_string();
        let mut left = leftovers(&ns, &root);
        // A move on a busy machine (every test at once) takes several seconds to stop everything.
        for _ in 0..300 {
            if left.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            left = leftovers(&ns, &root);
        }
        assert!(left.is_empty(), "left running: {left:?}");
        laptop.stop(&hub).await;
    });
}
