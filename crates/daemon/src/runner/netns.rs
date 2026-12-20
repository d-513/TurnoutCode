//! A network of its own for each chat: opt-in (`isolate_network`), Linux only.
//!
//! Chats on one computer share its loopback, so code that hard-codes a port (3000, 5173, 5432)
//! collides when two chats run it. With `isolate_network` on, a chat that starts here gets a user
//! and network namespace ([`Net`]): bubblewrap makes it (same uid and gid, every file where it
//! is, its own loopback; a mount namespace only to give it a `resolv.conf` when the computer's
//! resolver is on loopback), our helper process holds it (`helper`), and pasta (passt) gives it
//! the internet and forwards the chat's port block from this computer into it, 1:1. Every
//! process of the chat joins it through `nsenter` ([`crate::runner::procs::launch`], which asks
//! [`joined`]).
//!
//! A port the chat binds outside its block (a hard-coded 3000) is reachable from this computer
//! on a free port of the block: the helper listens there inside the namespace and passes
//! connections on ([`Net::map`]), pasta brings that block port in. The only ports of this
//! computer the chat reaches on its loopback are the daemon's own servers for agents (tools,
//! Git; pasta `-T`); anything else the user runs on loopback here is out of its reach.
//!
//! Stopping the chat ([`Net::shut`]) stops every process in its namespace, the helper and pasta.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use turnout_protocol::ids::BlockId;

/// Set for the helper process: the path of its control socket.
pub const HELPER_VAR: &str = "TURNOUT_NET_HELPER";
/// Where a chat's DNS queries go when this computer's resolver is on loopback; pasta passes
/// them to that resolver.
pub const DNS_FORWARD: &str = "169.254.1.53";
/// How long making a namespace may take.
const SETUP_WAIT: Duration = Duration::from_secs(10);

/// If this process was started as a chat's network helper, be that and never return. Called
/// first thing by `turnoutd` and the desktop app, which start themselves as the helper.
pub fn helper_if_asked() {
    #[cfg(target_os = "linux")]
    if let Some(sock) = std::env::var_os(HELPER_VAR) {
        let code = match helper::run(Path::new(&sock)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("turnout net helper: {e}");
                1
            }
        };
        std::process::exit(code);
    }
}

/// The programs it takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    pub bwrap: PathBuf,
    pub pasta: PathBuf,
    pub nsenter: PathBuf,
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

impl Tools {
    /// From `PATH`, or what is missing, in words.
    pub fn find() -> Result<Self, String> {
        let need = [
            ("bwrap", "bubblewrap"),
            ("pasta", "passt"),
            ("nsenter", "util-linux"),
        ];
        let found: Vec<_> = need.iter().map(|(n, _)| on_path(n)).collect();
        let missing: Vec<String> = need
            .iter()
            .zip(&found)
            .filter(|(_, f)| f.is_none())
            .map(|((n, pkg), _)| format!("{n} ({pkg})"))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Needs {} on the PATH of Turnout's node.",
                missing.join(", ")
            ));
        }
        let mut f = found.into_iter().flatten();
        Ok(Self {
            bwrap: f.next().unwrap(),
            pasta: f.next().unwrap(),
            nsenter: f.next().unwrap(),
        })
    }
}

/// Why chats can't get a network of their own on this computer; `None` when they can.
pub fn unavailable() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return Some("Only on Linux.".into());
    }
    let tools = match Tools::find() {
        Ok(t) => t,
        Err(why) => return Some(why),
    };
    let tried = std::process::Command::new(&tools.bwrap)
        .args(["--unshare-user", "--unshare-net", "--dev-bind", "/", "/"])
        .args(["--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();
    match tried {
        Ok(o) if o.status.success() => None,
        Ok(o) => Some(format!(
            "This computer doesn't let users make namespaces: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Some(format!("bwrap doesn't start: {e}")),
    }
}

/// bubblewrap's command line for the process that holds a chat's namespace: the same uid and
/// gid, the whole file system where it is, a network of its own (loopback only, until pasta
/// joins), `resolv` over `resolv_at` when given.
pub fn holder_argv(
    tools: &Tools,
    (uid, gid): (u32, u32),
    resolv: Option<(&Path, &Path)>,
    helper: &[String],
) -> Vec<String> {
    let mut a: Vec<String> = vec![tools.bwrap.display().to_string()];
    a.extend(
        [
            "--unshare-user",
            "--uid",
            &uid.to_string(),
            "--gid",
            &gid.to_string(),
            "--unshare-net",
            "--dev-bind",
            "/",
            "/",
        ]
        .map(String::from),
    );
    if let Some((file, at)) = resolv {
        a.extend([
            "--ro-bind".into(),
            file.display().to_string(),
            at.display().to_string(),
        ]);
    }
    a.push("--".into());
    a.extend(helper.iter().cloned());
    a
}

/// pasta's command line: into the namespace of `holder`, the internet out, the chat's block in
/// (TCP, 1:1), and only `host_ports` of this computer's loopback reachable from its loopback.
/// It goes to the background once the namespace is set up and writes its pid to `pid_file`.
pub fn pasta_argv(
    tools: &Tools,
    block: (u16, u16),
    host_ports: &[u16],
    holder: u32,
    pid_file: &Path,
) -> Vec<String> {
    let out = if host_ports.is_empty() {
        "none".to_owned()
    } else {
        let p: Vec<String> = host_ports.iter().map(u16::to_string).collect();
        p.join(",")
    };
    [
        tools.pasta.display().to_string(),
        "--config-net".into(),
        "--quiet".into(),
        // The gateway's address is the gateway, not this computer's loopback.
        "--no-map-gw".into(),
        // From this computer's loopback to the chat's: servers bound to 127.0.0.1 inside answer.
        "--host-lo-to-ns-lo".into(),
        "-t".into(),
        format!("{}-{}", block.0, block.1),
        "-u".into(),
        "none".into(),
        "-T".into(),
        out,
        "-U".into(),
        "none".into(),
        "--dns-forward".into(),
        DNS_FORWARD.into(),
        "--pid".into(),
        pid_file.display().to_string(),
        "--netns".into(),
        format!("/proc/{holder}/ns/net"),
        "--userns".into(),
        format!("/proc/{holder}/ns/user"),
    ]
    .to_vec()
}

/// `argv` run inside the namespace `holder` holds, in `cwd`, as the same user.
pub fn join_argv(nsenter: &Path, holder: u32, cwd: &Path, argv: Vec<String>) -> Vec<String> {
    let mut a = vec![
        nsenter.display().to_string(),
        "--preserve-credentials".into(),
        "-U".into(),
        "-n".into(),
        "-m".into(),
        "-t".into(),
        holder.to_string(),
        format!("--wd={}", cwd.display()),
        "--".into(),
    ];
    a.extend(argv);
    a
}

/// The chat's `resolv.conf` when this computer's names loopback resolvers (unreachable from
/// the chat's own loopback): those go to [`DNS_FORWARD`]. `None`: the computer's is fine.
pub fn resolv_conf(host: &str) -> Option<String> {
    let loopback = |l: &str| {
        let mut w = l.split_whitespace();
        (w.next() == Some("nameserver"))
            .then(|| w.next()?.parse::<IpAddr>().ok())
            .flatten()
            .is_some_and(|a| a.is_loopback())
    };
    if !host.lines().any(loopback) {
        return None;
    }
    let mut out = String::new();
    let mut forwarded = false;
    for l in host.lines() {
        if loopback(l) {
            if !forwarded {
                out.push_str(&format!("nameserver {DNS_FORWARD}\n"));
                forwarded = true;
            }
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    Some(out)
}

/// A free port of the block `start..=end` for something the chat listens on outside it: from
/// the top down, never `PORT`, `API_PORT`, `DB_PORT` (the first three) or the VNC port (the
/// last), nor one in `taken`.
pub fn pick_port(start: u16, end: u16, taken: &HashSet<u16>) -> Option<u16> {
    (start + 3..end).rev().find(|p| !taken.contains(p))
}

/// The helper's commands, one per connection: `forward <listen ip> <port> <target ip> <port>`
/// and `drop <port>`.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Forward {
        listen: IpAddr,
        port: u16,
        to: IpAddr,
        to_port: u16,
    },
    Drop {
        port: u16,
    },
}

impl Command {
    pub fn line(&self) -> String {
        match self {
            Self::Forward {
                listen,
                port,
                to,
                to_port,
            } => format!("forward {listen} {port} {to} {to_port}\n"),
            Self::Drop { port } => format!("drop {port}\n"),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["forward", l, p, t, tp] => Some(Self::Forward {
                listen: l.parse().ok()?,
                port: p.parse().ok()?,
                to: t.parse().ok()?,
                to_port: tp.parse().ok()?,
            }),
            ["drop", p] => Some(Self::Drop {
                port: p.parse().ok()?,
            }),
            _ => None,
        }
    }
}

/// Where connections to a port bound to `addr` inside go: its loopback when bound to every
/// address.
fn target(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V4(a) if a.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(a) if a.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        a => a,
    }
}

/// Chats in a namespace now: `nsenter` and the pid of the process that holds it.
static JOINED: LazyLock<Mutex<HashMap<BlockId, (PathBuf, u32)>>> = LazyLock::new(Default::default);

/// How a process of `chat` joins its namespace, if it has one.
pub fn joined(chat: BlockId) -> Option<(PathBuf, u32)> {
    JOINED.lock().unwrap().get(&chat).cloned()
}

/// What a namespace is made with.
#[derive(Clone, Debug)]
pub struct NetSetup {
    /// Each chat gets a folder in it (helper's socket, `resolv.conf`, pasta's pid).
    pub root: PathBuf,
    /// This computer's loopback ports its chats reach (the daemon's tool and Git servers).
    pub host_ports: Vec<u16>,
    /// The helper's command line (this program; the helper is chosen by [`HELPER_VAR`]).
    pub helper: Vec<String>,
}

/// The namespace `pid` is in, by inode.
pub fn netns_of(pid: u32) -> Option<u64> {
    let l = std::fs::read_link(format!("/proc/{pid}/ns/net")).ok()?;
    l.to_str()?
        .strip_prefix("net:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// Every process in the namespace `inode`.
fn members(inode: u64) -> Vec<u32> {
    let Ok(all) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    all.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| netns_of(*pid) == Some(inode))
        .collect()
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks.
    i32::try_from(pid).is_ok_and(|p| unsafe { libc::kill(p, 0) } == 0)
}

/// Alive and not a zombie: the helper is this daemon's child and stays one until reaped, which
/// [`Net::shut`] only does at its end.
fn running(pid: u32) -> bool {
    alive(pid)
        && std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| s.rsplit(") ").next().map(|r| !r.starts_with('Z')))
            .unwrap_or(true)
}

fn signal(pid: u32, sig: i32) {
    if let Ok(p) = i32::try_from(pid)
        && p > 1
    {
        // SAFETY: plain syscall on a process of a chat's namespace.
        unsafe { libc::kill(p, sig) };
    }
}

/// A chat's namespace.
pub struct Net {
    pub chat: BlockId,
    /// The helper, which holds it.
    pub holder: u32,
    pub pasta: u32,
    inode: u64,
    block: (u16, u16),
    sock: PathBuf,
    dir: PathBuf,
    /// bubblewrap; the helper leaves when its stdin closes.
    child: Mutex<Option<tokio::process::Child>>,
    /// Ports bound outside the block → the block port they are reachable on.
    remaps: tokio::sync::Mutex<HashMap<u16, u16>>,
}

impl Net {
    /// Make the chat's namespace, for its block `start..=end`.
    pub async fn create(
        chat: BlockId,
        block: (u16, u16),
        setup: &NetSetup,
    ) -> anyhow::Result<Arc<Self>> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt};
        anyhow::ensure!(
            cfg!(target_os = "linux"),
            "a network of its own for each chat is Linux only"
        );
        let tools = Tools::find().map_err(|e| anyhow::anyhow!(e))?;
        let dir = setup.root.join(chat.to_string().replace('-', ""));
        let _ = std::fs::remove_dir_all(&dir);
        crate::config::create_private_dir(&dir)?;
        let sock = dir.join("h");
        let resolv = match std::fs::read_to_string("/etc/resolv.conf")
            .ok()
            .and_then(|t| resolv_conf(&t))
        {
            Some(text) => {
                let file = dir.join("resolv.conf");
                std::fs::write(&file, text)?;
                let at = std::fs::canonicalize("/etc/resolv.conf")?;
                Some((file, at))
            }
            None => None,
        };
        // SAFETY: plain syscalls.
        let ids = unsafe { (libc::getuid(), libc::getgid()) };
        let argv = holder_argv(
            &tools,
            ids,
            resolv.as_ref().map(|(f, a)| (f.as_path(), a.as_path())),
            &setup.helper,
        );
        let mut c = tokio::process::Command::new(&argv[0]);
        c.args(&argv[1..])
            .env(HELPER_VAR, &sock)
            .env_remove(super::procs::CHAT_VAR)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = c.spawn()?;
        let stdout = child.stdout.take().expect("piped");
        let ready = tokio::time::timeout(SETUP_WAIT, async {
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Some(l) = lines.next_line().await? {
                if let Some(pid) = l.strip_prefix("ready ").and_then(|p| p.parse::<u32>().ok()) {
                    return std::io::Result::Ok(Some(pid));
                }
            }
            Ok(None)
        })
        .await;
        let holder = match ready {
            Ok(Ok(Some(pid))) => pid,
            _ => {
                let _ = child.start_kill();
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(1), e.read_to_string(&mut err))
                            .await;
                }
                anyhow::bail!("bwrap couldn't make the chat's network: {}", err.trim());
            }
        };
        if let Some(mut e) = child.stderr.take() {
            tokio::spawn(async move {
                let mut s = String::new();
                let _ = e.read_to_string(&mut s).await;
                if !s.trim().is_empty() {
                    tracing::debug!(output = %s.trim(), "chat network helper");
                }
            });
        }
        let inode = netns_of(holder)
            .ok_or_else(|| anyhow::anyhow!("the chat's network went away at once"))?;
        let pid_file = dir.join("pasta.pid");
        let argv = pasta_argv(&tools, block, &setup.host_ports, holder, &pid_file);
        let out = tokio::time::timeout(
            SETUP_WAIT,
            tokio::process::Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let failed = |why: String| {
            signal(holder, libc::SIGKILL);
            anyhow::anyhow!("pasta couldn't connect the chat's network: {why}")
        };
        match out {
            Ok(Ok(o)) if o.status.success() => {}
            Ok(Ok(o)) => {
                let why = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                return Err(failed(format!("{why} ({})", o.status)));
            }
            Ok(Err(e)) => return Err(failed(e.to_string())),
            Err(_) => return Err(failed("it took too long".into())),
        }
        let pasta = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .ok_or_else(|| failed("it wrote no pid".into()))?;
        JOINED
            .lock()
            .unwrap()
            .insert(chat, (tools.nsenter.clone(), holder));
        tracing::info!(%chat, holder, pasta, "chat has a network of its own");
        Ok(Arc::new(Self {
            chat,
            holder,
            pasta,
            inode,
            block,
            sock,
            dir,
            child: Mutex::new(Some(child)),
            remaps: Default::default(),
        }))
    }

    /// Whether its helper still holds it (else no process can join it).
    pub fn alive(&self) -> bool {
        alive(self.holder) && netns_of(self.holder) == Some(self.inode)
    }

    /// The listening sockets that are Turnout's own, not the chat's: the helper's forwards and
    /// pasta's way out to this computer's servers.
    pub fn ours(&self, pid: u32) -> bool {
        pid == self.holder || pid == self.pasta
    }

    /// Where each port the chat listens on (`addr`, inner port) is reachable from this
    /// computer: ports of the block as they are, others on a free port of the block, which the
    /// helper starts forwarding now. Forwards of ports nothing listens on any more stop.
    pub async fn map(&self, listening: &[(IpAddr, u16)]) -> HashMap<u16, u16> {
        let (start, end) = self.block;
        let inside = |p: u16| (start..=end).contains(&p);
        let mut remaps = self.remaps.lock().await;
        let wanted: HashSet<u16> = listening.iter().map(|(_, p)| *p).collect();
        let stale: Vec<(u16, u16)> = remaps
            .iter()
            .filter(|(inner, _)| !wanted.contains(inner))
            .map(|(i, h)| (*i, *h))
            .collect();
        for (inner, host) in stale {
            remaps.remove(&inner);
            if let Err(e) = self.ask(&Command::Drop { port: host }).await {
                tracing::debug!(chat = %self.chat, host, error = %e, "dropping a forward failed");
            }
        }
        let mut out = HashMap::new();
        for (addr, inner) in listening {
            if inside(*inner) {
                out.insert(*inner, *inner);
                continue;
            }
            if let Some(h) = remaps.get(inner) {
                out.insert(*inner, *h);
                continue;
            }
            let taken: HashSet<u16> = wanted
                .iter()
                .copied()
                .filter(|p| inside(*p))
                .chain(remaps.values().copied())
                .collect();
            let Some(host) = pick_port(start, end, &taken) else {
                tracing::debug!(chat = %self.chat, inner, "no free port of the block to forward to");
                continue;
            };
            let cmd = Command::Forward {
                listen: *addr,
                port: host,
                to: target(*addr),
                to_port: *inner,
            };
            match self.ask(&cmd).await {
                Ok(()) => {
                    tracing::debug!(chat = %self.chat, inner, host, "forwarding a port");
                    remaps.insert(*inner, host);
                    out.insert(*inner, host);
                }
                Err(e) => {
                    tracing::debug!(chat = %self.chat, inner, error = %e, "forwarding a port failed")
                }
            }
        }
        out
    }

    async fn ask(&self, cmd: &Command) -> anyhow::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let talk = async {
            let mut s = tokio::net::UnixStream::connect(&self.sock).await?;
            s.write_all(cmd.line().as_bytes()).await?;
            s.shutdown().await?;
            let mut answer = String::new();
            s.read_to_string(&mut answer).await?;
            anyhow::Ok(answer)
        };
        let answer = tokio::time::timeout(SETUP_WAIT, talk)
            .await
            .map_err(|_| anyhow::anyhow!("the helper doesn't answer"))??;
        match answer.trim() {
            "ok" => Ok(()),
            other => anyhow::bail!("{other}"),
        }
    }

    /// No process of the chat joins it any more.
    pub fn unjoin(&self) {
        let mut j = JOINED.lock().unwrap();
        if j.get(&self.chat).is_some_and(|(_, h)| *h == self.holder) {
            j.remove(&self.chat);
        }
    }

    /// Stop everything in the namespace, the helper and pasta.
    pub async fn shut(self: Arc<Self>) {
        self.unjoin();
        // pasta first: the block's ports of this computer are free again at once.
        if self.pasta_running() {
            signal(self.pasta, libc::SIGTERM);
        }
        let inside = members(self.inode);
        for p in &inside {
            signal(*p, libc::SIGTERM);
        }
        let until = tokio::time::Instant::now() + super::procs::GRACE;
        while (self.pasta_running() || inside.iter().any(|p| running(*p)))
            && tokio::time::Instant::now() < until
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for p in members(self.inode) {
            signal(p, libc::SIGKILL);
        }
        if self.pasta_running() {
            signal(self.pasta, libc::SIGKILL);
        }
        let child = self.child.lock().unwrap().take();
        if let Some(mut c) = child {
            let _ = c.kill().await;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        tracing::info!(chat = %self.chat, "chat's network stopped");
    }

    /// Whether `pasta` is still our pasta (its pid isn't reused): its command line names our folder.
    fn pasta_running(&self) -> bool {
        let dir = self.dir.display().to_string();
        std::fs::read(format!("/proc/{}/cmdline", self.pasta))
            .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&dir))
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.unjoin();
    }
}

/// The process that holds a chat's namespace and forwards ports inside it. Plain threads: it
/// runs alone, started by the daemon as [`HELPER_VAR`] says.
#[cfg(target_os = "linux")]
mod helper {
    use super::Command;
    use std::collections::HashMap;
    use std::io::{BufRead, Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    type Forwards = Arc<Mutex<HashMap<u16, Vec<(Arc<TcpListener>, Arc<AtomicBool>)>>>>;

    pub fn run(sock: &Path) -> std::io::Result<()> {
        let _ = std::fs::remove_file(sock);
        let control = UnixListener::bind(sock)?;
        let mut out = std::io::stdout();
        writeln!(out, "ready {}", std::process::id())?;
        out.flush()?;
        // Gone with the daemon: it holds the other end of stdin.
        std::thread::spawn(|| {
            let mut b = [0u8; 64];
            let mut input = std::io::stdin();
            while matches!(input.read(&mut b), Ok(n) if n > 0) {}
            std::process::exit(0);
        });
        let forwards: Forwards = Default::default();
        for c in control.incoming() {
            let Ok(c) = c else { continue };
            let f = forwards.clone();
            std::thread::spawn(move || answer(c, &f));
        }
        Ok(())
    }

    fn answer(mut c: UnixStream, forwards: &Forwards) {
        let mut line = String::new();
        if std::io::BufReader::new(&c).read_line(&mut line).is_err() {
            return;
        }
        let reply = match Command::parse(&line) {
            Some(Command::Forward {
                listen,
                port,
                to,
                to_port,
            }) => match forward(SocketAddr::new(listen, port), SocketAddr::new(to, to_port)) {
                Ok(l) => {
                    forwards.lock().unwrap().entry(port).or_default().push(l);
                    "ok".to_owned()
                }
                Err(e) => format!("error {e}"),
            },
            Some(Command::Drop { port }) => {
                for (l, stop) in forwards.lock().unwrap().remove(&port).unwrap_or_default() {
                    stop.store(true, Ordering::SeqCst);
                    // SAFETY: wakes the thread blocked in `accept` on this socket.
                    unsafe { libc::shutdown(l.as_raw_fd(), libc::SHUT_RDWR) };
                }
                "ok".to_owned()
            }
            None => format!("error not a command: {}", line.trim()),
        };
        let _ = writeln!(c, "{reply}");
    }

    fn forward(
        at: SocketAddr,
        to: SocketAddr,
    ) -> std::io::Result<(Arc<TcpListener>, Arc<AtomicBool>)> {
        let l = Arc::new(TcpListener::bind(at)?);
        let stop = Arc::new(AtomicBool::new(false));
        let (l2, stop2) = (l.clone(), stop.clone());
        std::thread::spawn(move || {
            for c in l2.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else { continue };
                std::thread::spawn(move || {
                    if let Ok(t) = TcpStream::connect(to) {
                        pipe(c, t);
                    }
                });
            }
        });
        Ok((l, stop))
    }

    /// Both ways until both sides are done.
    fn pipe(a: TcpStream, b: TcpStream) {
        let (Ok(a2), Ok(b2)) = (a.try_clone(), b.try_clone()) else {
            return;
        };
        let up = std::thread::spawn(move || {
            let (mut from, to) = (a, b2);
            let _ = std::io::copy(&mut from, &mut &to);
            let _ = to.shutdown(Shutdown::Write);
        });
        let (mut from, to) = (b, a2);
        let _ = std::io::copy(&mut from, &mut &to);
        let _ = to.shutdown(Shutdown::Write);
        let _ = up.join();
    }
}

#[cfg(test)]
mod tests;
