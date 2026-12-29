//! Applications (`protocol/src/apps.rs`): commands of `.turnout.toml` run on the node that has the
//! branch, with real nodes. No agent runs (`run(None, ..)`): a command only needs the branch's
//! folder on its node.

use crate::real;

use real::{Hub, git, hub, node_from_block, run};
use serde_json::{Value, json};
use std::time::Duration;

const TOML: &str = r#"
[[commands]]
name = "hello"
kind = "task"
run = "echo hello-from-$TURNOUT_APP port=$TURNOUT_PORT_RANGE_START"

[[commands]]
name = "serve"
run = "sleep 300"

[[commands]]
name = "web"
run = "python3 -m http.server $TURNOUT_PORT_RANGE_START --bind 127.0.0.1"

[[commands]]
name = "gui"
gui = true
width = 1024
height = 640
run = "echo gui-started WL=$WAYLAND_DISPLAY DBUS=$DBUS_SESSION_BUS_ADDRESS; sleep 300"
"#;

async fn project(hub: &Hub) -> String {
    let p = hub.post("/projects", json!({"name": "app"})).await;
    let p = p["id"].as_str().unwrap().to_owned();
    let bare = hub.state.repos.bare_path(p.parse().unwrap());
    let seed = hub.dir.path().join("seed");
    git(
        hub.dir.path(),
        &["clone", "-q", bare.to_str().unwrap(), "seed"],
    )
    .await;
    std::fs::write(seed.join(".turnout.toml"), TOML).unwrap();
    git(&seed, &["add", "-A"]).await;
    git(&seed, &["commit", "-qm", "seed"]).await;
    git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;
    p
}

async fn apps(hub: &Hub, p: &str) -> Value {
    hub.get(&format!("/projects/{p}/apps")).await
}

fn main_of(v: &Value) -> Value {
    v["branches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["branch"] == "main")
        .expect("the default branch is always there")
        .clone()
}

fn run_of(v: &Value, command: &str) -> Option<Value> {
    main_of(v)["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["command"] == command)
        .cloned()
}

/// Until `ok` says so about the project's apps.
async fn until(hub: &Hub, p: &str, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..400 {
        last = apps(hub, p).await;
        if ok(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("waited for {what}: {last:#}");
}

async fn start(hub: &Hub, p: &str, command: &str, extra: Value) -> (u16, Value) {
    let mut body =
        json!({"branch": "main", "command": command, "node_id": null, "move_branch": false});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    hub.call("POST", &format!("/projects/{p}/apps/runs"), Some(body))
        .await
}

#[test]
fn commands_run_on_the_node_with_the_branch_and_move_with_it() {
    run(None, async {
        let hub = hub().await;
        let p = project(&hub).await;

        // Before any node: the default branch is shown, with its commands, and nothing runs.
        let v = apps(&hub, &p).await;
        let main = main_of(&v);
        assert_eq!(v["branches"].as_array().unwrap().len(), 1);
        assert_eq!(main["default"], true);
        let names: Vec<&str> = main["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["hello", "serve", "web", "gui"]);
        assert!(main["runs"].as_array().unwrap().is_empty());
        let (st, e) = start(&hub, &p, "hello", json!({})).await;
        assert_eq!(st, 503, "no computer is up: {e}");
        let (st, _) = start(&hub, &p, "nope", json!({})).await;
        assert_eq!(st, 404);

        let laptop = node_from_block(&hub, "laptop", 70).await;
        let (st, r) = start(&hub, &p, "hello", json!({})).await;
        assert_eq!(st, 200, "{r}");
        let laptop_id = r["node_id"].as_str().unwrap().to_owned();
        let v = until(&hub, &p, "hello to end", |v| {
            run_of(v, "hello").is_some_and(|r| r["state"] == "exited")
        })
        .await;
        let hello = run_of(&v, "hello").unwrap();
        assert_eq!(hello["exit_code"], 0);
        assert_eq!(
            main_of(&v)["node_id"],
            laptop_id,
            "the branch is on its node now"
        );
        let out = hub
            .get(&format!(
                "/apps/runs/{}/output",
                hello["id"].as_str().unwrap()
            ))
            .await;
        let text = out["text"].as_str().unwrap();
        assert!(
            text.contains("hello-from-hello port=7") || text.contains("hello-from-hello port=2"),
            "{text}"
        );
        assert_eq!(
            hello["output_len"],
            out["start"].as_u64().unwrap() + text.encode_utf16().count() as u64
        );

        // A service runs until stopped; one run per command.
        let (st, r) = start(&hub, &p, "serve", json!({})).await;
        assert_eq!(st, 200, "{r}");
        let id = r["id"].as_str().unwrap().to_owned();
        until(&hub, &p, "serve", |v| {
            run_of(v, "serve").is_some_and(|r| r["state"] == "running")
        })
        .await;
        let (st, _) = start(&hub, &p, "serve", json!({})).await;
        assert_eq!(st, 409);
        let (st, r) = hub
            .call("POST", &format!("/apps/runs/{id}/restart"), None)
            .await;
        assert_eq!(st, 200, "{r}");
        assert_ne!(r["id"], id);
        let id = r["id"].as_str().unwrap().to_owned();
        until(&hub, &p, "serve again", |v| {
            run_of(v, "serve").is_some_and(|r| r["state"] == "running" && r["id"] == id.as_str())
        })
        .await;

        // Another node: asking for it is a move, which needs a yes.
        let desktop = node_from_block(&hub, "desktop", 80).await;
        let nodes = hub.get("/nodes").await;
        let desktop_id = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "desktop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (st, e) = start(&hub, &p, "hello", json!({"node_id": desktop_id})).await;
        assert_eq!(st, 409, "{e}");
        assert_eq!(e["code"], "branch_elsewhere", "{e}");
        let (st, r) = start(
            &hub,
            &p,
            "hello",
            json!({"node_id": desktop_id, "move_branch": true}),
        )
        .await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(r["node_id"], desktop_id);
        let v = until(&hub, &p, "the move", |v| {
            let m = main_of(v);
            m["node_id"] == desktop_id.as_str()
                && run_of(v, "serve").is_some_and(|r| r["state"] == "stopped")
                && run_of(v, "hello").is_some_and(|r| r["state"] == "exited")
        })
        .await;
        let serve = run_of(&v, "serve").unwrap();
        assert_eq!(serve["reason"], "its branch left this node");
        assert_eq!(
            main_of(&v)["preferred_node_id"],
            desktop_id,
            "it remembers the choice"
        );

        // The node goes: what it ran is no longer known.
        desktop.stop(&hub).await;
        let v = until(&hub, &p, "the node's runs to go", |v| {
            run_of(v, "hello").is_none()
        })
        .await;
        assert!(
            main_of(&v)["runs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["node_id"] != desktop_id.as_str())
        );
        laptop.stop(&hub).await;
    });
}

#[test]
fn what_a_command_listens_on_is_shown_and_can_be_stopped() {
    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        return;
    }
    run(None, async {
        let hub = hub().await;
        let p = project(&hub).await;
        let laptop = node_from_block(&hub, "laptop", 70).await;
        let (st, r) = start(&hub, &p, "web", json!({})).await;
        assert_eq!(st, 200, "{r}");
        let v = until(&hub, &p, "the port", |v| {
            run_of(v, "web").is_some_and(|r| {
                r["ports"]["open"]
                    .as_array()
                    .is_some_and(|o| !o.is_empty() && o[0]["web"] == true)
            })
        })
        .await;
        let web = run_of(&v, "web").unwrap();
        let port = web["ports"]["open"][0]["port"].as_u64().unwrap();
        assert_eq!(port, web["ports"]["start"].as_u64().unwrap());
        // The Hub reaches it for previews through the run, on the branch's name or with the port
        // (authenticated with a valid Hub token/session).
        for host in [
            "main.app.turnout.local",
            &format!("{port}-main.app.turnout.local"),
        ] {
            let unauth = turnout_hub::tls::http()
                .build()
                .unwrap()
                .get(format!("{}/", hub.url.trim_end_matches("/api/v1")))
                .header("Host", host)
                .send()
                .await
                .unwrap();
            assert_eq!(unauth.status(), 401, "{host} must require auth");

            let res = turnout_hub::tls::http()
                .build()
                .unwrap()
                .get(format!("{}/", hub.url.trim_end_matches("/api/v1")))
                .header("Host", host)
                .header("Authorization", format!("Bearer {}", real::TOKEN))
                .send()
                .await
                .unwrap();
            let status = res.status();
            let hdrs = res.headers().clone();
            let body = res.text().await.unwrap();
            assert_eq!(status, 200, "{host}: {body} {hdrs:?}");
            assert!(body.contains("Directory listing"), "{host}: {body}");
        }
        let (st, _) = hub
            .call(
                "POST",
                &format!(
                    "/apps/runs/{}/ports/{}/stop",
                    web["id"].as_str().unwrap(),
                    port
                ),
                None,
            )
            .await;
        assert_eq!(st, 200);
        until(&hub, &p, "the port to close", |v| {
            run_of(v, "web").is_none_or(|r| {
                r["state"] != "running"
                    || r["ports"]["open"].as_array().is_none_or(|o| o.is_empty())
            })
        })
        .await;
        let (st, _) = hub
            .call(
                "DELETE",
                &format!("/apps/runs/{}", web["id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(st, 204);
        until(&hub, &p, "the run to go", |v| run_of(v, "web").is_none()).await;
        laptop.stop(&hub).await;
    });
}

#[test]
fn gui_command_launches_in_sway_streams_vnc_and_enforces_user_isolation() {
    run(None, async {
        let hub = hub().await;
        let p = project(&hub).await;
        let laptop = node_from_block(&hub, "laptop", 90).await;

        // Verify .turnout.toml exposes gui/width/height metadata on GET /projects/{id}/apps.
        let v = apps(&hub, &p).await;
        let gui_cmd = main_of(&v)["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "gui")
            .unwrap()
            .clone();
        assert_eq!(gui_cmd["gui"], true);
        assert_eq!(gui_cmd["width"], 1024);
        assert_eq!(gui_cmd["height"], 640);

        // Non-GUI run has no screen: POST /apps/runs/{id}/desktop/take returns 404.
        let (st, serve) = start(&hub, &p, "serve", json!({})).await;
        assert_eq!(st, 200, "{serve}");
        let serve_id = serve["id"].as_str().unwrap().to_owned();
        until(&hub, &p, "serve running", |v| {
            run_of(v, "serve").is_some_and(|r| r["state"] == "running")
        })
        .await;
        let (st, _) = hub
            .call(
                "POST",
                &format!("/apps/runs/{serve_id}/desktop/take"),
                Some(json!({"taken": true, "focus": null})),
            )
            .await;
        assert_eq!(st, 404);
        hub.call("POST", &format!("/apps/runs/{serve_id}/stop"), None)
            .await;

        // Starting the GUI command either launches Sway (on Linux with sway+wayvnc+dbus-daemon)
        // or returns an honest 409 explaining why this node cannot run Sway.
        let (st, r) = start(&hub, &p, "gui", json!({})).await;
        if turnout_daemon::runner::desktop::programs().is_err() {
            assert_eq!(st, 409, "expected clear conflict without Sway: {r}");
            laptop.stop(&hub).await;
            return;
        }
        assert_eq!(st, 200, "{r}");
        let run_id = r["id"].as_str().unwrap().to_owned();
        assert_eq!(r["gui"], true);

        // Wait for the Sway screen state to be reported onto the AppRun.
        let v = until(&hub, &p, "gui screen ready", |v| {
            run_of(v, "gui").is_some_and(|r| {
                r["state"] == "running"
                    && r["desktop"]["width"] == 1024
                    && r["desktop"]["height"] == 640
            })
        })
        .await;
        let gui_run = run_of(&v, "gui").unwrap();
        assert_eq!(gui_run["desktop"]["taken_over"], false);

        // Interactive takeover toggles taken_over and updates the run.
        let (st, taken) = hub
            .call(
                "POST",
                &format!("/apps/runs/{run_id}/desktop/take"),
                Some(json!({"taken": true, "focus": null})),
            )
            .await;
        assert_eq!(st, 200, "{taken}");
        assert_eq!(taken["taken_over"], true);
        let v = until(&hub, &p, "taken_over reflected", |v| {
            run_of(v, "gui").is_some_and(|r| r["desktop"]["taken_over"] == true)
        })
        .await;
        assert_eq!(run_of(&v, "gui").unwrap()["desktop"]["taken_over"], true);

        // WebSocket VNC screen route bridges RFB 003.008 over the Hub with binary subprotocol.
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::{
            Message, client::IntoClientRequest, http::HeaderValue,
        };
        let ws_url = format!(
            "{}/apps/runs/{run_id}/screen?token={}",
            hub.url.replacen("http://", "ws://", 1),
            real::TOKEN
        );
        let mut req = ws_url.into_client_request().unwrap();
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", HeaderValue::from_static("binary"));
        let (mut ws, resp) = tokio_tungstenite::connect_async(req).await.unwrap();
        assert_eq!(
            resp.headers()
                .get("sec-websocket-protocol")
                .and_then(|v| v.to_str().ok()),
            Some("binary")
        );
        let mut rfb_ver = Vec::new();
        while rfb_ver.len() < 12 {
            let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Message::Binary(b) = msg {
                rfb_ver.extend_from_slice(&b);
            }
        }
        assert_eq!(&rfb_ver[..12], b"RFB 003.008\n");
        let _ = ws.close(None).await;

        // Multi-user isolation: another user cannot take control or open the screen WS.
        let (st, created) = hub
            .call(
                "POST",
                "/users",
                Some(json!({
                    "username": "other",
                    "password": "other-password-123",
                    "role": "user"
                })),
            )
            .await;
        assert_eq!(st, 200, "{created}");
        let login = turnout_hub::tls::http()
            .build()
            .unwrap()
            .post(format!("{}/auth/login", hub.url))
            .json(&json!({"username": "other", "password": "other-password-123"}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let other_tok = login.json::<Value>().await.unwrap()["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let take_other = turnout_hub::tls::http()
            .build()
            .unwrap()
            .post(format!("{}/apps/runs/{run_id}/desktop/take", hub.url))
            .bearer_auth(&other_tok)
            .json(&json!({"taken": true, "focus": null}))
            .send()
            .await
            .unwrap();
        assert_eq!(take_other.status(), 404);
        let ws_other_url = format!(
            "{}/apps/runs/{run_id}/screen?token={other_tok}",
            hub.url.replacen("http://", "ws://", 1)
        );
        let mut ws_other_req = ws_other_url.into_client_request().unwrap();
        ws_other_req
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", HeaderValue::from_static("binary"));
        let ws_other_err = tokio_tungstenite::connect_async(ws_other_req)
            .await
            .unwrap_err();
        match ws_other_err {
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                assert_eq!(resp.status().as_u16(), 404);
            }
            other => panic!("expected HTTP 404 for another user's screen WS, got {other:?}"),
        }

        // Stopping the run clears its desktop and ends Sway cleanly.
        let (st, stopped) = hub
            .call("POST", &format!("/apps/runs/{run_id}/stop"), None)
            .await;
        assert_eq!(st, 200, "{stopped}");
        until(&hub, &p, "gui run stopped without screen", |v| {
            run_of(v, "gui").is_some_and(|r| r["state"] == "stopped" && r["desktop"].is_null())
        })
        .await;
        laptop.stop(&hub).await;
    });
}
