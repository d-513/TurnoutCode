use super::*;
use crate::runner::workspace::WorkspaceInfo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Fixture {
    terms: Arc<Terminals>,
    ws: WorkspaceInfo,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("branch");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join(".turnout.toml"),
        "setup_cmd = \"echo set-up-done\"\n",
    )
    .unwrap();
    let cache = LocalCache::in_memory().await.unwrap();
    let link = HubLink::new(cache.clone());
    let ports = Arc::new(Ports::new(cache.clone(), link.clone()).await.unwrap());
    let mut terms = Terminals::new(
        link,
        cache,
        ports,
        nixenv::NixEnvs::new(tmp.path().join("nix")),
        OnePer::default(),
        64 * 1024,
    );
    Arc::get_mut(&mut terms).unwrap().program = Some(vec!["/bin/sh".into()]);
    let ws = WorkspaceInfo {
        project_id: ProjectId::new(),
        branch: "main".into(),
        path: folder,
        kind: turnout_protocol::model::WorkspaceKind::Worktree,
        created: false,
        artifacts: tmp.path().join("artifacts"),
    };
    Fixture {
        terms,
        ws,
        _tmp: tmp,
    }
}

async fn until(terms: &Terminals, id: TerminalId, state: TerminalState) -> Terminal {
    for _ in 0..400 {
        let t = terms.get(id).unwrap();
        if t.state == state {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("not {state:?}: {:?}", terms.get(id));
}

/// Attach, send `input`, read until `needle`.
async fn talk(terms: &Arc<Terminals>, id: TerminalId, input: &str, needle: &str) -> String {
    let (client, node) = tokio::io::duplex(64 * 1024);
    let (nr, nw) = tokio::io::split(node);
    let t = terms.clone();
    let task = tokio::spawn(async move { t.attach(id, (100, 30), nr, nw).await });
    let (mut r, mut w) = tokio::io::split(client);
    if !input.is_empty() {
        w.write_all(input.as_bytes()).await.unwrap();
    }
    let mut acc = Vec::new();
    let mut buf = [0u8; 4096];
    tokio::time::timeout(Duration::from_secs(10), async {
        while !String::from_utf8_lossy(&acc).contains(needle) {
            let n = r.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n]);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} in {:?}", String::from_utf8_lossy(&acc)));
    drop((r, w));
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    String::from_utf8_lossy(&acc).into_owned()
}

#[tokio::test]
async fn a_place_has_numbered_terminals_with_their_own_ports_in_the_folder() {
    let f = fixture().await;
    let one = f.terms.open(&f.ws).await.unwrap();
    let two = f.terms.open(&f.ws).await.unwrap();
    assert_eq!((one.number, two.number), (1, 2));
    assert_eq!(one.state, TerminalState::Preparing);
    assert_eq!(
        (one.project_id, one.branch.as_str()),
        (f.ws.project_id, "main")
    );
    until(&f.terms, one.id, TerminalState::Running).await;
    until(&f.terms, two.id, TerminalState::Running).await;

    let out = talk(
        &f.terms,
        one.id,
        "echo \"at=$(pwd) port=$TURNOUT_PORT_RANGE_START owner=$TURNOUT_CHAT_ID\"; echo done-$((1+1))\n",
        "done-2",
    )
    .await;
    assert!(out.contains("set-up-done"), "setup is shown: {out}");
    let dir =
        f.ws.path
            .canonicalize()
            .unwrap_or_else(|_| f.ws.path.clone());
    assert!(out.contains(&format!("at={}", dir.display())), "{out}");
    assert!(out.contains(&format!("owner={}", one.id.owner())), "{out}");
    let port = |out: &str| -> u16 {
        out.split("port=")
            .find_map(|s| s.split(' ').next()?.trim().parse().ok())
            .unwrap_or_else(|| panic!("no port in {out}"))
    };
    let p1 = port(&out);
    let out2 = talk(
        &f.terms,
        two.id,
        "echo \"port=$TURNOUT_PORT_RANGE_START \"; echo ok-$((2+2))\n",
        "ok-4",
    )
    .await;
    assert_ne!(p1, port(&out2), "a port block each");

    // Attaching again replays what was there.
    let again = talk(&f.terms, one.id, "", "done-2").await;
    assert!(again.contains("set-up-done"));

    // A closed one frees its number; resizing it is refused.
    f.terms.close(one.id).await.unwrap();
    assert!(f.terms.get(one.id).is_none());
    assert!(matches!(
        f.terms.resize(one.id, 1, 1),
        Err(TerminalError::NotFound(_))
    ));
    let three = f.terms.open(&f.ws).await.unwrap();
    assert_eq!(three.number, 1);

    // The branch leaves: all of them go.
    f.terms.close_branch(f.ws.project_id, "main").await;
    assert!(f.terms.on_branch(f.ws.project_id, "main").is_empty());
}

#[tokio::test]
async fn a_shell_that_exits_says_so_and_stays_until_closed() {
    let f = fixture().await;
    let t = f.terms.open(&f.ws).await.unwrap();
    until(&f.terms, t.id, TerminalState::Running).await;
    let _ = talk(&f.terms, t.id, "echo bye; exit 7\n", "bye").await;
    let ended = until(&f.terms, t.id, TerminalState::Exited).await;
    assert_eq!(ended.exit_code, Some(7));
    assert!(ended.ended_at.is_some());
    // Attaching to an ended one gives what it wrote, then the end.
    let out = talk(&f.terms, t.id, "", "bye").await;
    assert!(out.contains("bye"));
    f.terms.close(t.id).await.unwrap();
}
