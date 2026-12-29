use super::*;
use std::io::{Read, Write};

fn row(chat: BlockId, start: u16, held: bool, at: i64) -> PortBlock {
    PortBlock {
        block_id: chat,
        start,
        held,
        updated_at: at,
    }
}

#[test]
fn a_chat_gets_its_own_block_back_while_nobody_took_it() {
    let (a, b, c) = (BlockId::new(), BlockId::new(), BlockId::new());
    let none = HashSet::new();
    assert_eq!(choose(&[], a, &none), Some(20000));
    // Held: the same, even while its own server listens there.
    let busy: HashSet<u16> = [20000].into();
    assert_eq!(choose(&[row(a, 20000, true, 1)], a, &busy), Some(20000));
    // Another chat gets the next block nobody ever had, not one kept for somebody.
    let rows = [row(a, 20000, true, 1), row(b, 20010, false, 2)];
    assert_eq!(choose(&rows, c, &none), Some(20020));
    // The chat that let go of 20010 gets it back.
    assert_eq!(choose(&rows, b, &none), Some(20010));
    // Unless something else listens there now.
    let busy: HashSet<u16> = [20015].into();
    assert_eq!(choose(&rows, b, &busy), Some(20020));
    // Blocks where something listens are skipped.
    let busy: HashSet<u16> = [20003].into();
    assert_eq!(choose(&[], a, &busy), Some(20010));
}

#[test]
fn when_every_block_was_given_the_one_let_go_of_longest_ago_goes_first() {
    let mut rows: Vec<PortBlock> = starts().map(|s| row(BlockId::new(), s, true, 0)).collect();
    let new = BlockId::new();
    assert_eq!(choose(&rows, new, &HashSet::new()), None);
    rows[7].held = false;
    rows[7].updated_at = 50;
    rows[3].held = false;
    rows[3].updated_at = 10;
    assert_eq!(choose(&rows, new, &HashSet::new()), Some(rows[3].start));
}

#[test]
fn titles() {
    let page = b"HTTP/1.1 200 OK\r\n\r\n<html><head><TITLE>\n  Vite &amp; React\n</TITLE></head>";
    assert_eq!(title(page).as_deref(), Some("Vite & React"));
    assert_eq!(title(b"<title></title>"), None);
    assert_eq!(title(b"no title here"), None);
}

#[test]
fn listeners_belong_to_the_chat_in_their_environment_or_their_group() {
    let (a, b) = (BlockId::new(), BlockId::new());
    let known: HashSet<BlockId> = [a, b].into();
    // 30 (group 30, b's) started 31, which started 32 in a group of its own.
    let procs: HashMap<u32, Proc> = [(30, 1, 30), (31, 30, 31), (32, 31, 32), (40, 1, 40)]
        .into_iter()
        .map(|(pid, ppid, pgid)| {
            let p = Proc {
                ppid,
                pgid,
                name: format!("p{pid}"),
            };
            (pid, p)
        })
        .collect();
    let process = |pid: u32| procs.get(&pid).cloned();
    let groups: HashMap<i32, BlockId> = [(30, b)].into();
    let env_a = |pid: u32, k: &str| (pid == 40 && k == CHAT_VAR).then(|| a.to_string());
    assert_eq!(owner(40, &groups, &known, process, env_a), Some(a));
    assert_eq!(owner(32, &groups, &known, process, env_a), Some(b));
    // A chat this node doesn't know of owns nothing here.
    let stranger = |_: u32, _: &str| Some(BlockId::new().to_string());
    assert_eq!(owner(40, &groups, &known, process, stranger), None);
    assert_eq!(owner(99, &groups, &known, process, env_a), None);
}

/// Not a test of its own: the server [`a_chats_server_is_found_and_stopped`] starts.
#[test]
fn helper_server() {
    let Ok(port) = std::env::var("TURNOUT_TEST_SERVE") else {
        return;
    };
    let l = std::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    for c in l.incoming() {
        let Ok(mut c) = c else { continue };
        let mut buf = [0u8; 2048];
        let _ = c.read(&mut buf);
        let title = std::env::var("TURNOUT_TEST_TITLE").unwrap_or_else(|_| "Helper page".into());
        let body = format!("<html><head><title>{title}</title></head><body>hi</body></html>");
        let _ = write!(
            c,
            "HTTP/1.0 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
}

/// Waited for at once, as the daemon does: until then the stopped server would be a zombie,
/// which counts as alive, and stopping it would wait out [`procs::GRACE`].
fn reap(mut child: tokio::process::Child) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = child.wait().await;
    })
}

async fn until(what: &str, mut ok: impl FnMut() -> bool, ports: &Ports) {
    for _ in 0..100 {
        ports.scan().await;
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what}");
}

#[tokio::test(flavor = "multi_thread")]
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn a_chats_server_is_found_and_stopped() {
    let cache = LocalCache::in_memory().await.unwrap();
    // Far from the blocks other tests and real nodes in other tests take first, so that nothing
    // else listens on this block when it is given back.
    for s in starts().take(60) {
        cache.hold_port_block(BlockId::new(), s).await.unwrap();
    }
    let ports = Ports::new(cache.clone(), HubLink::new(cache.clone()))
        .await
        .unwrap();
    // Knows what else listens here (another test, a real node), so it takes a free block.
    ports.scan().await;
    let (chat, project) = (BlockId::new(), ProjectId::new());
    let start = ports.acquire(chat, project).await.unwrap();
    assert_eq!(ports.acquire(chat, project).await.unwrap(), start);
    let env = ports.env(chat);
    let port: u16 = env
        .iter()
        .find(|(k, _)| k == "TURNOUT_PORT_RANGE_START")
        .unwrap()
        .1
        .parse()
        .unwrap();
    let end: u16 = env
        .iter()
        .find(|(k, _)| k == "TURNOUT_PORT_RANGE_END")
        .unwrap()
        .1
        .parse()
        .unwrap();
    assert_eq!((port, end), (start, start + BLOCK_SIZE - 1));
    assert!(!env.iter().any(|(k, _)| matches!(
        k.as_str(),
        "PORT" | "API_PORT" | "DB_PORT" | "TURNOUT_PORT_OFFSET"
    )));

    let tmp = tempfile::tempdir().unwrap();
    let argv = [
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        "runner::ports::tests::helper_server".into(),
        "--nocapture".into(),
    ]
    .to_vec();
    let mut env = env.clone();
    env.push(("TURNOUT_TEST_SERVE".into(), port.to_string()));
    let child = procs::command(argv, tmp.path(), &env).spawn().unwrap();
    ports.groups.add(chat, child.id().unwrap() as i32);
    let exited = reap(child);

    let found = |want: bool| {
        let p = ports.of(chat);
        move || {
            p.as_ref()
                .is_some_and(|p| p.open.iter().any(|o| o.port == port) == want)
        }
    };
    for _ in 0..100 {
        ports.scan().await;
        if found(true)() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let p = ports.of(chat).unwrap();
    assert_eq!((p.start, p.end), (start, start + BLOCK_SIZE - 1));
    let o = p
        .open
        .iter()
        .find(|o| o.port == port)
        .expect("the server is found");
    assert!(o.web, "{o:?}");
    assert_eq!(o.title.as_deref(), Some("Helper page"));
    assert_eq!(o.addr, "127.0.0.1");
    assert!(!o.left_running && !o.process.is_empty());
    assert!(ports.open_in(project).contains(&port));
    assert!(ports.open_in(ProjectId::new()).is_empty());

    assert!(!ports.stop(chat, port + 1).await);
    assert!(ports.stop(chat, port).await);
    let _ = tokio::time::timeout(Duration::from_secs(5), exited)
        .await
        .unwrap();
    until("the port is closed", || found(false)(), &ports).await;

    // Gone from the node with nothing listening: its block is free, and kept for it.
    ports.leave(chat);
    until(
        "the block is let go of",
        || ports.of(chat).is_none(),
        &ports,
    )
    .await;
    let rows = cache.port_blocks().await.unwrap();
    let row = rows.iter().find(|r| r.block_id == chat).unwrap();
    assert_eq!((row.start, row.held), (start, false));
    assert_eq!(ports.acquire(chat, project).await.unwrap(), start);
}

#[tokio::test(flavor = "multi_thread")]
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn a_server_left_running_keeps_the_block() {
    let cache = LocalCache::in_memory().await.unwrap();
    // Not the block the other test takes, should both run at once.
    for s in starts().take(10) {
        cache.hold_port_block(BlockId::new(), s).await.unwrap();
    }
    let ports = Ports::new(cache.clone(), HubLink::new(cache.clone()))
        .await
        .unwrap();
    ports.scan().await;
    let chat = BlockId::new();
    let start = ports.acquire(chat, ProjectId::new()).await.unwrap();
    // Its own session, not a group the chat is known to have: found by its environment.
    let mut env = ports.env(chat);
    env.push(("TURNOUT_TEST_SERVE".into(), start.to_string()));
    let argv = [
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        "runner::ports::tests::helper_server".into(),
    ]
    .to_vec();
    let tmp = tempfile::tempdir().unwrap();
    let exited = reap(procs::command(argv, tmp.path(), &env).spawn().unwrap());
    let open = || ports.of(chat).is_some_and(|p| !p.open.is_empty());
    until("the server is found", open, &ports).await;
    ports.leave(chat);
    let left = || {
        ports
            .of(chat)
            .is_some_and(|p| p.open.iter().any(|o| o.port == start && o.left_running))
    };
    until("the server shows as left running", left, &ports).await;
    // Still the chat's: another chat gets another block.
    assert_ne!(
        ports
            .acquire(BlockId::new(), ProjectId::new())
            .await
            .unwrap(),
        start
    );
    assert!(ports.stop(chat, start).await);
    let _ = tokio::time::timeout(Duration::from_secs(5), exited)
        .await
        .unwrap();
    until(
        "the block is let go of",
        || ports.of(chat).is_none(),
        &ports,
    )
    .await;
}

#[test]
fn agents_read_their_ports() {
    assert_eq!(describe(None), "This chat has no ports on this node.");
    let mut p = ChatPorts {
        start: 20010,
        end: 20019,
        open: vec![],
    };
    assert!(describe(Some(&p)).ends_with("Nothing of it listens."));
    p.open.push(OpenPort {
        port: 20010,
        addr: "127.0.0.1".into(),
        pid: 7,
        process: "node".into(),
        web: true,
        title: Some("Vite App".into()),
        left_running: false,
        inner: None,
    });
    let text = describe(Some(&p));
    assert!(
        text.starts_with(
            "This chat's ports: 20010-20019 ($TURNOUT_PORT_RANGE_START = 20010, $TURNOUT_PORT_RANGE_END = 20019)."
        ),
        "{text}"
    );
    assert!(
        text.contains("- 20010 on 127.0.0.1 (node, a web page: \"Vite App\")"),
        "{text}"
    );
}
