use super::*;
use crate::runner::workspace::WorkspaceInfo;
use std::os::unix::process::CommandExt;

struct Fixture {
    apps: Arc<Apps>,
    desktops: Arc<desktop::Desktops>,
    ws: WorkspaceInfo,
    shutdown: CancellationToken,
    _tmp: tempfile::TempDir,
}

async fn fixture(toml: &str) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("branch");
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::write(folder.join(".turnout.toml"), toml).unwrap();
    let cache = LocalCache::in_memory().await.unwrap();
    let link = HubLink::new(cache.clone());
    let ports = Arc::new(Ports::new(cache.clone(), link.clone()).await.unwrap());
    let shutdown = CancellationToken::new();
    let desktops = desktop::Desktops::new(
        tmp.path(),
        tmp.path().join("desktop"),
        link.clone(),
        Arc::downgrade(&ports),
        shutdown.clone(),
    );
    let apps = Apps::new(
        link,
        cache,
        ports,
        desktops.clone(),
        nixenv::NixEnvs::new(tmp.path().join("nix")),
        OnePer::default(),
        tmp.path().join("apps"),
    );
    let ws = WorkspaceInfo {
        project_id: ProjectId::new(),
        branch: "main".into(),
        path: folder,
        kind: turnout_protocol::model::WorkspaceKind::Worktree,
        created: false,
        artifacts: tmp.path().join("artifacts"),
    };
    Fixture {
        apps,
        desktops,
        ws,
        shutdown,
        _tmp: tmp,
    }
}

/// Until the run has ended (or the test is stuck).
async fn ended(apps: &Apps, id: RunId) -> AppRun {
    for _ in 0..200 {
        let r = apps.get(id).unwrap();
        if r.state.over() {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not end: {:?}", apps.get(id));
}

async fn running(apps: &Apps, id: RunId) {
    for _ in 0..200 {
        if apps.get(id).unwrap().state == RunState::Running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the run did not start: {:?}", apps.get(id));
}

fn text(apps: &Apps, id: RunId) -> String {
    apps.output(id).unwrap().text
}

const TOML: &str = r#"
[[commands]]
name = "hello"
run = "echo \"start=$TURNOUT_PORT_RANGE_START end=$TURNOUT_PORT_RANGE_END app=$TURNOUT_APP\"; echo to-stderr >&2; printf '\\033[31mred\\033[0m\\n'; echo $FROM_CONFIG; pwd"
kind = "task"
env = { FROM_CONFIG = "yes" }

[[commands]]
name = "fail"
run = "echo boom; exit 3"

[[commands]]
name = "serve"
run = "sleep 60"

[[commands]]
name = "sub"
run = "pwd"
cwd = "sub"

[[commands]]
name = "nowhere"
run = "true"
cwd = "missing"
"#;

#[tokio::test]
async fn a_command_runs_in_its_folder_with_its_own_ports_and_both_streams_in_the_output() {
    let f = fixture(TOML).await;
    let run = f.apps.start(&f.ws, "hello", None).await.unwrap();
    assert_eq!(run.state, RunState::Starting);
    let run = ended(&f.apps, run.id).await;
    assert_eq!((run.state, run.exit_code), (RunState::Exited, Some(0)));
    let out = text(&f.apps, run.id);
    // A block of its own: `TURNOUT_PORT_RANGE_START`..=`TURNOUT_PORT_RANGE_END`.
    let port: u16 = out
        .split("start=")
        .nth(1)
        .and_then(|s| s.split(' ').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no port in {out:?}"));
    assert!((20000..=32759).contains(&port), "{out}");
    assert!(out.contains(&format!("end={}", port + 9)), "{out}");
    assert!(out.contains("app=hello"), "{out}");
    assert!(out.contains("to-stderr"), "stderr is in it: {out}");
    assert!(
        out.contains("red\n") && !out.contains('\u{1b}'),
        "no escapes: {out:?}"
    );
    assert!(out.contains("yes\n"), "its env: {out}");
    assert!(
        out.contains(f.ws.path.to_str().unwrap()),
        "in the folder: {out}"
    );
    assert_eq!(f.apps.output(run.id).unwrap().start, 0);
}

#[tokio::test]
async fn cwd_and_exit_codes() {
    let f = fixture(TOML).await;
    let run = f.apps.start(&f.ws, "sub", None).await.unwrap();
    let run = ended(&f.apps, run.id).await;
    assert!(text(&f.apps, run.id).trim_end().ends_with("/branch/sub"));
    let run = f.apps.start(&f.ws, "fail", None).await.unwrap();
    let run = ended(&f.apps, run.id).await;
    assert_eq!((run.state, run.exit_code), (RunState::Exited, Some(3)));
    assert!(text(&f.apps, run.id).contains("boom"));
    assert!(matches!(
        f.apps.start(&f.ws, "nowhere", None).await,
        Err(AppError::Invalid(m)) if m.contains("missing")
    ));
}

#[tokio::test]
async fn a_name_that_is_not_there_says_what_is() {
    let f = fixture(TOML).await;
    let Err(AppError::NotFound(m)) = f.apps.start(&f.ws, "nope", None).await else {
        panic!("not found");
    };
    assert!(m.contains("hello") && m.contains("serve"), "{m}");
    let f = fixture("setup_cmd = \"true\"\n").await;
    let Err(AppError::NotFound(m)) = f.apps.start(&f.ws, "x", None).await else {
        panic!("not found");
    };
    assert!(m.contains("no commands"), "{m}");
    let f = fixture("[[commands]]\nname = \"a b\"\nrun = \"x\"\n").await;
    assert!(matches!(
        f.apps.start(&f.ws, "a b", None).await,
        Err(AppError::Invalid(_))
    ));
}

#[tokio::test]
async fn what_a_dead_daemon_left_running_is_stopped_at_the_next_start_never_restarted() {
    let f = fixture(TOML).await;
    let run = f.apps.start(&f.ws, "serve", None).await.unwrap();
    running(&f.apps, run.id).await;
    let group = f.apps.runs.lock().unwrap()[&run.id].group.unwrap();
    // Not the run's: a group id now used by something else.
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let dir = f._tmp.path().join("apps");
    std::fs::write(dir.join(RunId::new().to_string()), other.id().to_string()).unwrap();
    // The next daemon finds both.
    let left = f.apps.leftovers();
    assert_eq!(left.len(), 2);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    stop_leftovers(left).await;
    assert!(!procs::group_alive(group), "the run's group is stopped");
    assert!(
        other.try_wait().unwrap().is_none(),
        "another group is left alone"
    );
    other.kill().unwrap();
    let _ = other.wait();
    assert_ne!(ended(&f.apps, run.id).await.state, RunState::Running);
}

#[tokio::test]
async fn a_service_runs_until_it_is_stopped_and_one_per_command() {
    let f = fixture(TOML).await;
    let run = f.apps.start(&f.ws, "serve", None).await.unwrap();
    running(&f.apps, run.id).await;
    assert!(matches!(
        f.apps.start(&f.ws, "serve", None).await,
        Err(AppError::Busy(_))
    ));
    let t = std::time::Instant::now();
    let stopped = f.apps.stop(run.id, false).await.unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "its group is killed, not waited for"
    );
    assert_eq!(stopped.state, RunState::Stopped);
    assert_eq!(stopped.reason, None, "the user's own stop needs no reason");
    // A new start replaces the finished run.
    let again = f.apps.start(&f.ws, "serve", None).await.unwrap();
    assert_ne!(again.id, run.id);
    assert!(f.apps.get(run.id).is_none());
    assert_eq!(f.apps.on_branch(f.ws.project_id, "main").len(), 1);
    f.apps.stop(again.id, true).await.unwrap();
    assert!(f.apps.get(again.id).is_none());
}

#[tokio::test]
async fn a_branch_that_leaves_stops_what_runs_on_it_and_says_why() {
    let f = fixture(TOML).await;
    let a = f.apps.start(&f.ws, "serve", None).await.unwrap();
    running(&f.apps, a.id).await;
    f.apps
        .stop_branch_now(f.ws.project_id, "main", LEFT_THE_NODE)
        .await;
    let a = f.apps.get(a.id).unwrap();
    assert_eq!(a.state, RunState::Stopped);
    assert_eq!(a.reason.as_deref(), Some(LEFT_THE_NODE));
}

#[tokio::test]
async fn a_stop_before_it_started_ends_it_too() {
    let f = fixture(TOML).await;
    let run = f.apps.start(&f.ws, "serve", None).await.unwrap();
    let stopped = f.apps.stop(run.id, false).await.unwrap();
    assert_eq!(stopped.state, RunState::Stopped);
    // Nothing is left of it that listens or runs.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.apps.get(run.id).unwrap().state, RunState::Stopped);
}

#[tokio::test]
async fn a_listening_command_reports_its_port_under_the_owner_id() {
    let f = fixture(
        "[[commands]]\nname = \"web\"\nrun = \"python3 -m http.server $TURNOUT_PORT_RANGE_START --bind 127.0.0.1\"\n",
    )
    .await;
    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        // Nothing to listen with here.
        return;
    }
    let run = f.apps.start(&f.ws, "web", None).await.unwrap();
    running(&f.apps, run.id).await;
    let mut seen = None;
    for _ in 0..100 {
        f.apps.ports.scan().await;
        if let Some(p) = f
            .apps
            .ports
            .of(run.id.owner())
            .filter(|p| !p.open.is_empty())
        {
            seen = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let p = seen.expect("the scan finds what the run listens on");
    assert_eq!(p.open[0].port, p.start);
    f.apps.stop(run.id, false).await.unwrap();
}

#[tokio::test]
async fn at_most_so_many_finished_runs_are_kept() {
    let f = fixture("[[commands]]\nname = \"t\"\nrun = \"true\"\n").await;
    for i in 0..(FINISHED_KEPT + 3) {
        let mut ws = f.ws.clone();
        ws.branch = format!("b{i}");
        let run = f.apps.start(&ws, "t", None).await.unwrap();
        ended(&f.apps, run.id).await;
    }
    let kept: usize = (0..FINISHED_KEPT + 3)
        .map(|i| f.apps.on_branch(f.ws.project_id, &format!("b{i}")).len())
        .sum();
    assert!(kept <= FINISHED_KEPT, "{kept}");
}

#[test]
fn whole_chars_keeps_a_cut_character() {
    let mut b = "ab\u{e9}".as_bytes().to_vec();
    let last = b.pop().unwrap();
    assert_eq!(whole_chars(&mut b), "ab");
    b.push(last);
    assert_eq!(whole_chars(&mut b), "\u{e9}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gui_command_launches_in_sway_injects_display_env_and_cleans_up_on_stop() {
    let toml = r#"
[[commands]]
name = "gui_app"
gui = true
width = 1024
height = 640
run = "echo WL=$WAYLAND_DISPLAY RT=$XDG_RUNTIME_DIR DBUS=$DBUS_SESSION_BUS_ADDRESS TYPE=$XDG_SESSION_TYPE WEBKIT=$WEBKIT_DISABLE_DMABUF_RENDERER; sleep 60"
"#;
    let f = fixture(toml).await;
    if !f.desktops.available() {
        // Without sway/wayvnc/dbus-daemon on this host, gui=true fails clearly upfront.
        let err = f.apps.start(&f.ws, "gui_app", None).await.unwrap_err();
        assert!(matches!(err, AppError::Invalid(m) if m.contains("gui = true")));
        f.shutdown.cancel();
        return;
    }

    let run = f.apps.start(&f.ws, "gui_app", None).await.unwrap();
    assert!(run.gui);
    running(&f.apps, run.id).await;

    // Wait for the child command to print its environment.
    let mut out = String::new();
    for _ in 0..100 {
        out = text(&f.apps, run.id);
        if out.contains("WL=") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(out.contains("WL=wayland-1"), "{out}");
    assert!(out.contains("TYPE=wayland"), "{out}");
    assert!(out.contains("DBUS=unix:path="), "{out}");
    assert!(out.contains("WEBKIT=1"), "{out}");

    // Sway session is active under the run's owner id with the configured resolution.
    let d = f
        .desktops
        .get(run.id.owner())
        .expect("gui run owns a Sway desktop");
    let st = d.state();
    assert_eq!((st.width, st.height), (1024, 640));

    // VNC relay + interactive takeover works on the run's owner id.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (hub, node) = tokio::io::duplex(1 << 16);
    let (nr, nw) = tokio::io::split(node);
    let desktops = f.desktops.clone();
    let owner = run.id.owner();
    let viewer = tokio::spawn(async move { desktops.view(owner, nw, nr).await });
    let (mut hr, mut hw) = tokio::io::split(hub);
    let mut version = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(10), hr.read_exact(&mut version))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&version, b"RFB 003.008\n");
    hw.write_all(b"RFB 003.008\n").await.unwrap();
    let mut n = [0u8; 1];
    hr.read_exact(&mut n).await.unwrap();
    let mut types = vec![0u8; n[0] as usize];
    hr.read_exact(&mut types).await.unwrap();
    hw.write_all(&[1]).await.unwrap();
    let mut result = [0u8; 4];
    hr.read_exact(&mut result).await.unwrap();
    assert_eq!(result, [0, 0, 0, 0]);
    hw.write_all(&[1]).await.unwrap();
    let mut init = [0u8; 24];
    hr.read_exact(&mut init).await.unwrap();
    assert_eq!(
        (
            u16::from_be_bytes([init[0], init[1]]),
            u16::from_be_bytes([init[2], init[3]])
        ),
        (1024, 640)
    );
    drop(hw);
    drop(hr);
    let _ = tokio::time::timeout(Duration::from_secs(5), viewer).await;

    // Stopping the run tears down the Sway session cleanly.
    let pgid = d.pgid;
    let stopped = f.apps.stop(run.id, false).await.unwrap();
    assert_eq!(stopped.state, RunState::Stopped);
    assert!(f.desktops.get(run.id.owner()).is_none());
    assert!(!procs::group_alive(pgid));
    f.shutdown.cancel();
}
