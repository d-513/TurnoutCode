use super::*;

fn tools() -> Tools {
    Tools {
        bwrap: "/bin/bwrap".into(),
        pasta: "/bin/pasta".into(),
        nsenter: "/bin/nsenter".into(),
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn command_lines() {
    let t = tools();
    let helper = s(&["/bin/turnoutd"]);
    assert_eq!(
        holder_argv(&t, (1000, 100), None, &helper),
        s(&[
            "/bin/bwrap",
            "--unshare-user",
            "--uid",
            "1000",
            "--gid",
            "100",
            "--unshare-net",
            "--dev-bind",
            "/",
            "/",
            "--",
            "/bin/turnoutd"
        ])
    );
    let resolv = (
        Path::new("/run/x/resolv.conf"),
        Path::new("/etc/resolv.conf"),
    );
    let a = holder_argv(&t, (1, 2), Some(resolv), &helper);
    let i = a.iter().position(|x| x == "--ro-bind").unwrap();
    assert_eq!(
        a[i + 1..i + 4],
        s(&["/run/x/resolv.conf", "/etc/resolv.conf", "--"])
    );

    let p = pasta_argv(
        &t,
        (20010, 20019),
        &[4100, 4200],
        77,
        Path::new("/d/pasta.pid"),
    );
    let after = |flag: &str| p[p.iter().position(|x| x == flag).unwrap() + 1].clone();
    assert_eq!(after("-t"), "20010-20019");
    assert_eq!(after("-T"), "4100,4200");
    assert_eq!((after("-u"), after("-U")), ("none".into(), "none".into()));
    assert_eq!(after("--netns"), "/proc/77/ns/net");
    assert_eq!(after("--userns"), "/proc/77/ns/user");
    assert_eq!(after("--dns-forward"), DNS_FORWARD);
    assert!(p.contains(&"--no-map-gw".to_owned()) && p.contains(&"--host-lo-to-ns-lo".to_owned()));
    let none = pasta_argv(&t, (20010, 20019), &[], 77, Path::new("/d/p"));
    assert_eq!(
        none[none.iter().position(|x| x == "-T").unwrap() + 1],
        "none"
    );

    assert_eq!(
        join_argv(
            Path::new("/bin/nsenter"),
            77,
            Path::new("/w d"),
            s(&["sh", "-c", "x"])
        ),
        s(&[
            "/bin/nsenter",
            "--preserve-credentials",
            "-U",
            "-n",
            "-m",
            "-t",
            "77",
            "--wd=/w d",
            "--",
            "sh",
            "-c",
            "x"
        ])
    );
}

#[test]
fn processes_of_a_chat_with_its_own_network_join_it() {
    let chat = BlockId::new();
    let env = vec![(super::super::procs::CHAT_VAR.to_owned(), chat.to_string())];
    let argv = s(&["sh"]);
    let launch = super::super::procs::launch;
    assert_eq!(launch(argv.clone(), Path::new("/w"), &env), argv);
    JOINED
        .lock()
        .unwrap()
        .insert(chat, ("/bin/nsenter".into(), 42));
    let joined = launch(argv.clone(), Path::new("/w"), &env);
    assert_eq!(joined[0], "/bin/nsenter");
    assert!(joined.contains(&"42".to_owned()) && joined.ends_with(&argv));
    // Other chats and processes of no chat don't.
    assert_eq!(launch(argv.clone(), Path::new("/w"), &[]), argv);
    JOINED.lock().unwrap().remove(&chat);
}

#[test]
fn dns_through_pasta_only_for_loopback_resolvers() {
    assert_eq!(resolv_conf("nameserver 192.168.1.1\nsearch home\n"), None);
    assert_eq!(
        resolv_conf("# stub\nnameserver 127.0.0.53\nnameserver ::1\noptions edns0 trust-ad\n")
            .as_deref(),
        Some(format!("# stub\nnameserver {DNS_FORWARD}\noptions edns0 trust-ad\n").as_str())
    );
    let mixed = resolv_conf("nameserver 1.1.1.1\nnameserver 127.0.0.1\n").unwrap();
    assert!(mixed.contains("nameserver 1.1.1.1\n") && mixed.contains(DNS_FORWARD));
}

#[test]
fn ports_outside_the_block_go_to_a_free_one_from_the_top() {
    let none = HashSet::new();
    assert_eq!(pick_port(20010, 20019, &none), Some(20018));
    let taken: HashSet<u16> = [20018, 20017].into();
    assert_eq!(pick_port(20010, 20019, &taken), Some(20016));
    // Never the first three ports of the range or the VNC port.
    let all: HashSet<u16> = (20013..=20018).collect();
    assert_eq!(pick_port(20010, 20019, &all), None);
}

#[test]
fn helper_commands() {
    for c in [
        Command::Forward {
            listen: "::".parse().unwrap(),
            port: 20018,
            to: "::1".parse().unwrap(),
            to_port: 3000,
        },
        Command::Drop { port: 20018 },
    ] {
        assert_eq!(Command::parse(&c.line()), Some(c));
    }
    assert_eq!(Command::parse("forward x 1 y 2"), None);
    assert_eq!(Command::parse("open 3000"), None);
    assert_eq!(
        target("0.0.0.0".parse().unwrap()),
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    );
    assert_eq!(
        target("::".parse().unwrap()),
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    );
    assert_eq!(
        target("10.0.0.2".parse().unwrap()),
        "10.0.0.2".parse::<IpAddr>().unwrap()
    );
}

/// Not a test of its own: the helper process the real tests start (as `turnoutd` would be).
#[test]
fn net_helper() {
    helper_if_asked();
}

/// Not a test of its own: connects to `127.0.0.1:$TURNOUT_TEST_CONNECT` and says whether it could.
#[test]
fn helper_connect() {
    let Ok(port) = std::env::var("TURNOUT_TEST_CONNECT") else {
        return;
    };
    let ok = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).is_ok();
    println!("CONNECT {port} {}", if ok { "yes" } else { "no" });
}

#[cfg(target_os = "linux")]
mod real {
    use super::*;
    use crate::hub_client::HubLink;
    use crate::local_cache::LocalCache;
    use crate::runner::ports::{Ports, page};
    use crate::runner::procs;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use turnout_protocol::ids::ProjectId;
    use turnout_protocol::ports::OpenPort;

    fn exe() -> String {
        std::env::current_exe().unwrap().display().to_string()
    }

    fn this_test(name: &str) -> Vec<String> {
        vec![exe(), "--exact".into(), name.into(), "--nocapture".into()]
    }

    async fn until<T>(what: &str, ports: &Ports, mut get: impl FnMut() -> Option<T>) -> T {
        for _ in 0..150 {
            ports.scan().await;
            if let Some(v) = get() {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{what}");
    }

    fn open(ports: &Ports, chat: BlockId, pred: impl Fn(&OpenPort) -> bool) -> Option<OpenPort> {
        ports.of(chat)?.open.into_iter().find(pred)
    }

    /// Output of a chat's process with a pipe for stdin, like an agent's ACP connection.
    async fn run_in(
        env: &[(String, String)],
        cwd: &Path,
        argv: Vec<String>,
        input: &str,
    ) -> String {
        let mut c = procs::command(argv, cwd, env);
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).await.unwrap();
        drop(stdin);
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .await
            .unwrap();
        child.wait().await.unwrap();
        out
    }

    /// Two chats each run a server on 127.0.0.1:3000 in their own network; both are found and
    /// reachable on ports of their blocks. Stdio and terminals work inside; stopping the chats
    /// stops their networks with all in them.
    #[tokio::test(flavor = "multi_thread")]
    async fn chats_with_their_own_network_bind_the_same_port() {
        if let Some(why) = unavailable() {
            println!("SKIPPED chats_with_their_own_network_bind_the_same_port: {why}");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(tmp.path()).unwrap();
        // This computer's servers: one chats may reach (like the tool server), one not.
        let reachable = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unreachable = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (port_ok, port_no) = (
            reachable.local_addr().unwrap().port(),
            unreachable.local_addr().unwrap().port(),
        );

        let cache = LocalCache::in_memory().await.unwrap();
        // Not the blocks other tests take.
        for s in turnout_protocol::ports::starts().take(30) {
            cache.hold_port_block(BlockId::new(), s).await.unwrap();
        }
        let ports = Ports::new(cache.clone(), HubLink::new(cache.clone()))
            .await
            .unwrap();
        ports.set_net_setup(NetSetup {
            root: cwd.join("net"),
            host_ports: vec![port_ok],
            helper: this_test("runner::netns::tests::net_helper"),
        });
        ports.isolate(true);
        ports.scan().await;
        let project = ProjectId::new();
        let (a, b) = (BlockId::new(), BlockId::new());
        let start_a = ports.acquire(a, project).await.unwrap();
        let start_b = ports.acquire(b, project).await.unwrap();
        let (net_a, net_b) = (ports.net(a).unwrap(), ports.net(b).unwrap());
        assert_ne!(netns_of(net_a.holder), netns_of(net_b.holder));
        assert_ne!(netns_of(net_a.holder), netns_of(std::process::id()));
        // Again for the same chat: the same network.
        ports.acquire(a, project).await.unwrap();
        assert_eq!(ports.net(a).unwrap().holder, net_a.holder);

        let serve = |chat: BlockId, port: u16, title: &str| {
            let mut env = ports.env(chat);
            env.push(("TURNOUT_TEST_SERVE".into(), port.to_string()));
            env.push(("TURNOUT_TEST_TITLE".into(), title.into()));
            let argv = this_test("runner::ports::tests::helper_server");
            let mut child = procs::command(argv, &cwd, &env).spawn().unwrap();
            let pid = child.id().unwrap();
            ports.groups.add(chat, pid as i32);
            // Reaped at once, as the daemon does: a zombie counts as alive, and stopping it
            // would wait out `procs::GRACE`.
            let exited = tokio::spawn(async move {
                let _ = child.wait().await;
            });
            (pid, exited)
        };
        let servers = vec![
            serve(a, 3000, "Chat A"),
            serve(b, 3000, "Chat B"),
            serve(a, start_a, "A on its PORT"),
        ];
        let pids: Vec<u32> = servers.iter().map(|(pid, _)| *pid).collect();

        let a3000 = until("chat A's 3000 is found", &ports, || {
            open(&ports, a, |o| o.inner == Some(3000) && o.web)
        })
        .await;
        let b3000 = until("chat B's 3000 is found", &ports, || {
            open(&ports, b, |o| o.inner == Some(3000) && o.web)
        })
        .await;
        assert!((start_a..start_a + 10).contains(&a3000.port), "{a3000:?}");
        assert!((start_b..start_b + 10).contains(&b3000.port), "{b3000:?}");
        assert_ne!(a3000.port, b3000.port);
        assert_eq!(a3000.title.as_deref(), Some("Chat A"));
        assert_eq!(b3000.title.as_deref(), Some("Chat B"));
        assert_eq!(a3000.addr, "127.0.0.1");
        // A GET through each port of this computer reaches its own chat's server.
        let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert_eq!(page(local, a3000.port).await, (true, Some("Chat A".into())));
        assert_eq!(page(local, b3000.port).await, (true, Some("Chat B".into())));
        // Nothing of either listens on this computer's own 3000.
        assert!(!ports.open_in(project).contains(&3000));
        // In the block: the same port on both sides.
        let own = until("chat A's $PORT server is found", &ports, || {
            open(&ports, a, |o| o.port == start_a && o.web)
        })
        .await;
        assert_eq!(
            (own.inner, own.title.as_deref()),
            (None, Some("A on its PORT"))
        );
        assert_eq!(
            page(local, start_a).await.1.as_deref(),
            Some("A on its PORT")
        );

        // Stdio as an agent's: same user, same folder, its own network.
        let script = "read l; echo got:$l; readlink /proc/self/ns/net; id -u; pwd";
        let out = run_in(&ports.env(a), &cwd, s(&["sh", "-c", script]), "hi\n").await;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "got:hi", "{out}");
        assert_eq!(
            lines[1],
            format!("net:[{}]", netns_of(net_a.holder).unwrap()),
            "{out}"
        );
        // SAFETY: plain syscall.
        assert_eq!(lines[2], unsafe { libc::getuid() }.to_string());
        assert_eq!(lines[3], cwd.display().to_string());

        // This computer's loopback: only the ports it was given.
        for (port, want) in [(port_ok, "yes"), (port_no, "no")] {
            let mut env = ports.env(a);
            env.push(("TURNOUT_TEST_CONNECT".into(), port.to_string()));
            let out = run_in(
                &env,
                &cwd,
                this_test("runner::netns::tests::helper_connect"),
                "",
            )
            .await;
            assert!(out.contains(&format!("CONNECT {port} {want}")), "{out}");
        }

        // A terminal inside.
        let pty = crate::runner::pty::PtySession::spawn(
            &cwd,
            &ports.env(b),
            Some(&s(&[
                "sh",
                "-c",
                "tty; readlink /proc/self/ns/net; sleep 30",
            ])),
            (80, 24),
            crate::runner::pty::OutputLog::new(64 * 1024),
        )
        .unwrap();
        let want = format!("net:[{}]", netns_of(net_b.holder).unwrap());
        let mut seen = String::new();
        for _ in 0..50 {
            seen = String::from_utf8_lossy(&pty.output().attach().replay).into_owned();
            if seen.contains(&want) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            seen.contains("/dev/pts/") && seen.contains(&want),
            "{seen:?}"
        );
        let pty_pid = pty.pid().unwrap();
        ports.groups.add(b, pty_pid as i32);

        // The server stops: its forward goes.
        ports.stop(a, a3000.port).await;
        until("chat A's 3000 is gone", &ports, || {
            open(&ports, a, |o| o.inner == Some(3000))
                .is_none()
                .then_some(())
        })
        .await;
        assert!(net_a.remaps.lock().await.is_empty());

        // Gone and back at once (moved on this node): a new network on the same block, once the
        // old one let go of its ports.
        ports.leave(a);
        assert_eq!(ports.acquire(a, project).await.unwrap(), start_a);
        let back = ports.net(a).unwrap();
        assert!(back.alive() && back.holder != net_a.holder);

        // A network whose helper died is made again when the chat needs it.
        signal(net_b.holder, libc::SIGKILL);
        for _ in 0..50 {
            if !net_b.alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!net_b.alive());
        ports.acquire(b, project).await.unwrap();
        let again = ports.net(b).unwrap();
        assert!(again.alive() && again.holder != net_b.holder);
        let out = run_in(
            &ports.env(b),
            &cwd,
            s(&["sh", "-c", "readlink /proc/self/ns/net"]),
            "",
        )
        .await;
        assert_eq!(
            out.trim(),
            format!("net:[{}]", netns_of(again.holder).unwrap())
        );

        // Stopping the chats stops everything in their networks, the helper and pasta.
        let leftovers = [
            back.holder,
            back.pasta,
            again.holder,
            again.pasta,
            net_a.holder,
            net_a.pasta,
            net_b.holder,
            net_b.pasta,
            pty_pid,
        ];
        ports.leave(a);
        ports.leave(b);
        assert!(ports.net(a).is_none() && joined(a).is_none() && joined(b).is_none());
        let dir = cwd.join("net").join(a.to_string().replace('-', ""));
        for _ in 0..100 {
            let all: Vec<u32> = leftovers.iter().chain(&pids).copied().collect();
            if !all.iter().any(|p| alive(*p) && !zombie(*p)) && !dir.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for p in leftovers.iter().chain(&pids) {
            assert!(!alive(*p) || zombie(*p), "{p} is still running");
        }
        for (_, exited) in servers {
            let _ = exited.await;
        }
        drop((net_a, net_b));
        assert!(!dir.exists());
    }

    /// Exited, waiting for its parent (this test) to reap it.
    fn zombie(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| s.rsplit(") ").next().map(|r| r.starts_with('Z')))
            .unwrap_or(true)
    }
}
