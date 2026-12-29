//! With a real screen (sway, wayvnc, dbus-daemon, at-spi2-registryd) and a real GTK app (`yad`),
//! if this computer has them (`just test` brings them from nixpkgs).

use super::super::HEADER;
use super::*;
use crate::local_cache::LocalCache;
use crate::runner::tools::Content;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn text(r: &tools::Reply) -> String {
    r.content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.as_str()),
            Content::Jpeg(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn ref_of(snapshot: &str, what: &str) -> String {
    let line = snapshot
        .lines()
        .find(|l| l.contains(what))
        .unwrap_or_else(|| panic!("no {what:?} in\n{snapshot}"));
    let at = line.find("[e").unwrap();
    let end = line[at..].find(']').unwrap();
    line[at + 1..at + end].to_owned()
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Every process whose environment names this screen.
fn processes_of(chat: BlockId) -> Vec<i32> {
    let mark = format!("{OWNER_VAR}={chat}");
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .unwrap_or_default()
                .split(|b| *b == 0)
                .any(|e| e == mark.as_bytes())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_screen_runs_an_app_the_agent_sees_and_drives() {
    if let Err(missing) = programs() {
        eprintln!("skipped: no screen programs on PATH ({missing} missing)");
        return;
    }
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let tmp = tempfile::tempdir().unwrap();
    let link = HubLink::new(LocalCache::in_memory().await.unwrap());
    let stop = CancellationToken::new();
    let desktops = Desktops::new(
        tmp.path(),
        tmp.path().join("state"),
        link,
        Weak::new(),
        stop.clone(),
    );
    assert!(desktops.available());
    let chat = BlockId::new();
    let env = vec![(crate::runner::procs::CHAT_VAR.to_owned(), chat.to_string())];
    let started = Instant::now();
    let d = desktops.get_or_start(chat, env.clone()).await.unwrap();
    eprintln!("screen started in {:?}", started.elapsed());
    assert!(d.paths().wayland().exists());
    let call = |name: &'static str, args: Value| {
        let d = d.clone();
        async move { tools::call(&d, name, &args).await }
    };

    let r = call("desktop_windows", json!({})).await.unwrap();
    assert!(text(&r).contains("No windows"), "{}", text(&r));

    // A screenshot of the empty screen: its size, a picture for the model and for the user.
    let r = call("desktop_screenshot", json!({})).await.unwrap();
    assert!(
        text(&r).starts_with("The screen, 1280x800 at 0,0."),
        "{}",
        text(&r)
    );
    let jpeg = r.shot.expect("shown to the user");
    let img = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((img.width(), img.height()), (1280, 800));

    // The screen's own clipboard.
    call("desktop_clipboard", json!({"write": "zażółć"}))
        .await
        .unwrap();
    let r = call("desktop_clipboard", json!({})).await.unwrap();
    assert!(text(&r).ends_with("zażółć"), "{}", text(&r));

    // The user's view: RFB through the relay, input held back until taken over.
    let (hub, node) = tokio::io::duplex(1 << 16);
    let (nr, nw) = tokio::io::split(node);
    let viewer = {
        let desktops = desktops.clone();
        tokio::spawn(async move { desktops.view(chat, nw, nr).await })
    };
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
    assert!(types.contains(&1), "{types:?}");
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
        (1280, 800)
    );
    assert!(!d.is_taken());
    d.set_taken(true).await;
    assert!(d.state().taken_over);
    d.set_taken(false).await;
    drop(hw);
    drop(hr);
    let _ = tokio::time::timeout(Duration::from_secs(5), viewer).await;

    // A GTK app started with the chat's variables opens on the screen.
    if let Some(yad) = on_path("yad") {
        let mut app_env = desktops.env(chat, DesktopMode::Isolated);
        app_env.extend(env.clone());
        let mut app = crate::runner::procs::command(
            vec![
                yad.display().to_string(),
                "--form".into(),
                "--title=Turnout test".into(),
                "--field=Name".into(),
                "--button=Press:0".into(),
            ],
            tmp.path(),
            &app_env,
        )
        .spawn()
        .unwrap();
        let r = call(
            "desktop_wait",
            json!({"for": "window", "value": "Turnout test"}),
        )
        .await
        .unwrap();
        assert!(text(&r).starts_with("Waited"), "{}", text(&r));
        let r = call("desktop_windows", json!({})).await.unwrap();
        let t = text(&r);
        assert!(t.contains("yad \"Turnout test\""), "{t}");
        assert!(t.contains("Wayland"), "{t}");
        if d.a11y {
            // Apps register a moment after their window shows.
            let mut snap = String::new();
            for _ in 0..40 {
                snap = text(&call("desktop_snapshot", json!({})).await.unwrap());
                if snap.contains("button \"Press\"") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            assert!(snap.starts_with(HEADER), "{snap}");
            let field = ref_of(&snap, "text [");
            let press = ref_of(&snap, "button \"Press\"");
            let r = call("desktop_type", json!({"ref": field, "text": "Ada ż"}))
                .await
                .unwrap();
            let t = text(&r);
            assert!(t.contains("value=\"Ada ż\""), "{t}");
            let r = call("desktop_set", json!({"ref": field, "value": "Grace"}))
                .await
                .unwrap();
            assert!(text(&r).contains("it says \"Grace\" now"), "{}", text(&r));
            let r = call("desktop_click", json!({"ref": press})).await.unwrap();
            assert!(
                text(&r).contains(&format!("Pressed {press}")),
                "{}",
                text(&r)
            );
            let status = tokio::time::timeout(Duration::from_secs(10), app.wait())
                .await
                .unwrap()
                .unwrap();
            assert!(status.success());
            // A gone ref is refused before anything is sent.
            let err = call("desktop_click", json!({"ref": press}))
                .await
                .err()
                .unwrap();
            let err = format!("{err}");
            assert!(
                err.contains("gone") || err.contains("not in the last snapshot"),
                "{err}"
            );
        } else {
            let _ = app.start_kill();
        }
    } else {
        eprintln!("no yad on PATH: the app part was skipped");
    }

    // Typing and keys go to the focused window; with none, nothing breaks.
    call("desktop_key", json!({"keys": "ctrl+shift+p"}))
        .await
        .unwrap();
    call("desktop_click", json!({"x": 640, "y": 400}))
        .await
        .unwrap();

    let group = d.pgid;
    desktops.close(chat);
    for _ in 0..50 {
        if !crate::runner::procs::group_alive(group) && processes_of(chat).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!crate::runner::procs::group_alive(group));
    assert!(processes_of(chat).is_empty(), "{:?}", processes_of(chat));
    assert!(!d.paths().rt.exists());
    stop.cancel();
}

#[tokio::test]
async fn without_programs_there_is_no_screen_and_no_display() {
    let tmp = tempfile::tempdir().unwrap();
    let link = HubLink::new(LocalCache::in_memory().await.unwrap());
    let d = Desktops {
        programs: Err("sway".into()),
        off: false,
        rt_root: tmp.path().join("rt"),
        state_root: tmp.path().join("state"),
        link: link.clone(),
        groups: Weak::new(),
        slots: Arc::new(Semaphore::new(CAP)),
        open: Default::default(),
        starting: Default::default(),
        host: host::HostManager::new(link),
    };
    let chat = BlockId::new();
    assert!(!d.available());
    assert!(d.env(chat, DesktopMode::Isolated).is_empty());
    assert!(d.env(chat, DesktopMode::Off).is_empty());
    assert!(
        d.describe(chat, DesktopMode::Isolated)
            .contains("sway missing")
    );
    let err = d.get_or_start(chat, vec![]).await.err().unwrap();
    assert!(format!("{err}").contains("no desktop_* tools"), "{err}");
}

#[test]
fn socket_folders_stay_short() {
    let long = Path::new(
        "/home/someone/a/very/long/path/to/a/checkout/of/turnout/.claude/worktrees/x/.dev/daemon",
    );
    assert!(rt_root(long).starts_with(std::env::temp_dir()));
    let short_rt = Path::new("/run/user/1000/turnout");
    assert_eq!(rt_root(short_rt), short_rt.join("desktop"));
    let chat = BlockId::new();
    assert_eq!(super::short(chat).len(), 16);
}
