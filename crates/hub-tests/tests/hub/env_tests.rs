//! A repo's Nix environment reaches what a chat runs: setup, the agent and the check.
//! Needs `nix` (it is on every development machine of this project).

use crate::real;

use real::{git, hub, node, run};
use serde_json::{Value, json};
use std::time::Duration;

/// Logs what the agent finds under the name `turnout-env-hello`, then answers every prompt.
const AGENT: &str = r#"
log=$1; sid=none
say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
  case "$line" in
  *'"method":"initialize"'*) say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
  *'"method":"session/new"'*)
    { command -v turnout-env-hello || echo none; echo "HOME=$HOME"; echo "TURNOUT=$TURNOUT_HOME"; } > "$log"
    sid=s$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
  *'"method":"session/prompt"'*)
    say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"done\"}}}"
    say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
  esac
done
"#;

/// A flake with no inputs from the network: nixpkgs is the one this machine's registry points to.
fn flake() -> String {
    let out = std::process::Command::new("nix")
        .args([
            "--extra-experimental-features",
            "nix-command flakes",
            "eval",
            "--raw",
            "--impure",
            "--expr",
            r#"(builtins.getFlake "nixpkgs").outPath"#,
        ])
        .output()
        .expect("nix is installed");
    assert!(out.status.success(), "{out:?}");
    let nixpkgs = String::from_utf8(out.stdout).unwrap();
    format!(
        r#"{{
  inputs.nixpkgs.url = "path:{nixpkgs}";
  outputs = {{ self, nixpkgs }}:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${{s}});
    in {{
      devShells = forAll (pkgs: {{
        default = pkgs.mkShell {{
          packages = [ (pkgs.writeShellScriptBin "turnout-env-hello" "echo hello-from-nix") ];
        }};
      }});
    }};
}}
"#
    )
}

#[test]
fn a_flakes_dev_shell_reaches_setup_the_agent_and_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("agent-saw");
    let agent = format!("sh {} {}", script.display(), log.display());
    run(Some(&agent), flake_in_a_chat(log));
}

async fn flake_in_a_chat(log: std::path::PathBuf) {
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
    std::fs::write(seed.join("flake.nix"), flake()).unwrap();
    let toml = "setup_cmd = \"turnout-env-hello > setup.out\"\n\
                check_cmd = \"turnout-env-hello > check.out\"\n";
    std::fs::write(seed.join(".turnout.toml"), toml).unwrap();
    std::fs::write(seed.join(".gitignore"), "*.out\n").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    let laptop = node(&hub, "laptop").await;

    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "hi", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let b = b["id"].as_str().unwrap().to_owned();

    // The check ran: after the agent's first turn.
    let events = until(&hub, &b, |e| {
        e.iter()
            .any(|e| e["payload"]["type"] == "check" && e["payload"]["state"] != "running")
    })
    .await;
    let note = |what: &str| {
        events
            .iter()
            .filter(|e| e["payload"]["raw"]["turnout"] == what)
            .map(|e| e["payload"].clone())
            .next_back()
    };
    let env = note("env").expect("the chat says which environment it uses");
    assert_eq!(env["title"], "Using the flake's dev shell (.)", "{env}");
    assert_eq!(env["status"], "completed");
    let setup = note("setup").expect("setup ran");
    assert_eq!(
        setup["status"], "completed",
        "setup ran in the environment: {setup}"
    );

    let check = events
        .iter()
        .map(|e| &e["payload"])
        .find(|p| p["type"] == "check" && p["state"] != "running")
        .unwrap();
    assert_eq!(
        check["state"], "passed",
        "the check found the tool: {check}"
    );

    let saw = std::fs::read_to_string(&log).unwrap();
    let first = saw.lines().next().unwrap();
    assert!(
        first.starts_with("/nix/store/") && first.ends_with("/bin/turnout-env-hello"),
        "the agent saw: {saw}"
    );
    assert!(!saw.contains("HOME=/homeless-shelter"), "{saw}");
    assert!(saw.contains("TURNOUT="), "the log has our line");
    assert!(
        !saw.lines()
            .any(|l| l.starts_with("TURNOUT=") && l.len() > "TURNOUT=".len()),
        "Turnout's own variables stay out: {saw}"
    );
    // The folder is the repo's: Nix wrote nothing into it.
    let status = git(&seed, &["status", "--short"]).await;
    assert_eq!(status, "");
    laptop.stop(&hub).await;
}

async fn until(hub: &real::Hub, b: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..1200 {
        let events = hub.get(&format!("/blocks/{b}/events")).await;
        let events = events.as_array().unwrap().clone();
        if done(&events) {
            return events;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{}", hub.get(&format!("/blocks/{b}/events")).await);
}

#[test]
fn without_nix_or_a_flake_the_chat_goes_on_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let log = dir.path().join("agent-saw");
    let agent = format!("sh {} {}", script.display(), log.display());
    run(Some(&agent), broken_flake(log));
}

async fn broken_flake(log: std::path::PathBuf) {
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
    std::fs::write(seed.join("flake.nix"), "{ this is not nix").unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    let laptop = node(&hub, "laptop").await;
    let req = json!({
        "title": "t", "branch": "main", "parent_branch": null,
        "harness": "codex", "permission_mode": null, "effort": null,
        "target_node_id": null, "prompt": "hi", "depends_on": [],
    });
    let b = hub.post(&format!("/projects/{p}/blocks"), req).await;
    let b = b["id"].as_str().unwrap().to_owned();
    let events = until(&hub, &b, |e| {
        e.iter().any(|e| e["payload"]["type"] == "agent_msg")
    })
    .await;
    let env = events
        .iter()
        .map(|e| &e["payload"])
        .rfind(|p| p["raw"]["turnout"] == "env")
        .expect("a note");
    assert_eq!(env["status"], "failed", "{env}");
    assert!(
        env["title"]
            .as_str()
            .unwrap()
            .ends_with("so the plain environment is used"),
        "{env}"
    );
    assert!(!env["raw"]["output"].as_str().unwrap().is_empty());
    assert!(std::fs::read_to_string(&log).unwrap().starts_with("none"));
    laptop.stop(&hub).await;
}
