//! Ports of chats, managed by the node.
//!
//! **Blocks**: every chat on this node gets a block of [`BLOCK_SIZE`] ports from the node's pool
//! ([`turnout_protocol::ports`]); its agent, terminals, setup and check get `TURNOUT_PORT_RANGE_START` and `TURNOUT_PORT_RANGE_END` from
//! it ([`Ports::env`]). Chats on one branch share the folder, not the ports. A block is the chat's
//! while the chat is here or anything it started still listens; then it is free, and kept for
//! the chat (`port_blocks.held = 0`) so that it gets the same ports back if nobody took them.
//!
//! **What listens** is looked up, nobody has to say it: after each of a chat's tool calls and every
//! [`EVERY`] while chats are here, [`Ports::scan`] lists the listening TCP sockets of this computer
//! (`/proc` on Linux, `libproc` on macOS), finds whose they are (the process's
//! [`procs::CHAT_VAR`], else a process group the chat started, of it or of a parent), asks each
//! new one `GET /` ([`page`]) and reports a chat's [`ChatPorts`] when they changed. Ports outside
//! the block count too. A port still open after its chat left is `left_running`; `StopPort` stops
//! its process group.
//!
//! **A network of its own** (`isolate_network`, Linux, [`super::netns`]): a chat that starts here
//! while it is on gets a namespace with its own loopback ([`netns::Net`], made in
//! [`Ports::acquire`], stopped with everything in it in [`Ports::leave`]). Its sockets are read
//! from that namespace, and each is reported with the port this computer reaches it on: the
//! same inside the block, a free one of the block for others ([`OpenPort::inner`] then says
//! which port it is inside).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

/// The value of `name` in a process's environment as it was started; `None` where that can't be
/// read.
pub fn env_var(pid: u32, name: &str) -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return os::env_var(pid, name);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (pid, name);
        None
    }
}

/// When `pid` started, on platforms where a process's environment can't always be read.
pub fn process_start_time(pid: u32) -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    return os::process_start_time(pid);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod os {
    //! Nowhere else to look: nothing is found.
    #[derive(Default)]
    pub struct Owners;
    impl Owners {
        pub fn listeners(&mut self, _: &[u32]) -> Vec<super::Socket> {
            vec![]
        }
    }
    pub fn process(_: u32) -> Option<super::Proc> {
        None
    }
    pub fn env_var(_: u32, _: &str) -> Option<String> {
        None
    }
}

use super::netns::{Net, NetSetup};
use super::procs::{self, CHAT_VAR};
use crate::{
    hub_client::HubLink,
    local_cache::{LocalCache, PortBlock},
};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_protocol::{
    ids::{BlockId, ProjectId},
    ports::{BLOCK_SIZE, ChatPorts, OpenPort, block, block_env, starts},
    rpc::DaemonEvent,
};

/// How often to look while chats are here.
pub const EVERY: Duration = Duration::from_secs(3);
/// How long a page may take to answer.
const PAGE_WAIT: Duration = Duration::from_millis(300);
/// The most of a page that is read for its title.
const PAGE_MAX: usize = 64 * 1024;
/// How often a port that doesn't answer HTTP is asked again (a server may still be starting).
const PAGE_TRIES: u8 = 5;

/// A listening TCP socket.
#[derive(Clone, Debug, PartialEq)]
pub struct Socket {
    pub addr: IpAddr,
    pub port: u16,
    pub pid: u32,
    /// In the network of a chat that has its own: a process of it (`None` = this computer's).
    pub net: Option<u32>,
}

/// What a process is.
#[derive(Clone, Debug, PartialEq)]
pub struct Proc {
    pub ppid: u32,
    pub pgid: u32,
    pub name: String,
}

/// Where a chat's block goes: the one it had if it still holds it, or had it and nobody took it
/// or listens there; else a block nobody ever had; else the one let go of longest ago. Blocks
/// where something listens (`busy`) are skipped.
pub fn choose(rows: &[PortBlock], chat: BlockId, busy: &HashSet<u16>) -> Option<u16> {
    let clear = |start: u16| block(start).is_some_and(|mut r| r.all(|p| !busy.contains(&p)));
    if let Some(own) = rows.iter().find(|r| r.block_id == chat)
        && (own.held || clear(own.start))
    {
        return Some(own.start);
    }
    let known: HashSet<u16> = rows.iter().map(|r| r.start).collect();
    if let Some(s) = starts().find(|s| !known.contains(s) && clear(*s)) {
        return Some(s);
    }
    let mut kept: Vec<&PortBlock> = rows.iter().filter(|r| !r.held).collect();
    kept.sort_by_key(|r| (r.updated_at, r.start));
    kept.into_iter().map(|r| r.start).find(|s| clear(*s))
}

/// Whose a listening process is: the chat named in its environment, else the chat whose process
/// group it or one of its parents is in.
pub fn owner(
    pid: u32,
    groups: &HashMap<i32, BlockId>,
    known: &HashSet<BlockId>,
    process: impl Fn(u32) -> Option<Proc>,
    env_var: impl Fn(u32, &str) -> Option<String>,
) -> Option<BlockId> {
    if let Some(c) = env_var(pid, CHAT_VAR).and_then(|v| v.parse::<BlockId>().ok())
        && known.contains(&c)
    {
        return Some(c);
    }
    let mut at = pid;
    for _ in 0..64 {
        let p = process(at)?;
        if let Some(c) = i32::try_from(p.pgid).ok().and_then(|g| groups.get(&g)) {
            return Some(*c);
        }
        if p.ppid <= 1 {
            return None;
        }
        at = p.ppid;
    }
    None
}

/// What `GET /` on a port says: whether it is HTTP, and the page's title.
pub async fn page(addr: IpAddr, port: u16) -> (bool, Option<String>) {
    let ip = match addr {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        a => a,
    };
    let ask = async {
        let mut s = tokio::net::TcpStream::connect(SocketAddr::new(ip, port)).await?;
        let req = format!(
            "GET / HTTP/1.0\r\nHost: localhost:{port}\r\nAccept: text/html\r\nUser-Agent: turnoutd\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await?;
        let mut got = Vec::new();
        let mut buf = vec![0u8; 8192];
        while got.len() < PAGE_MAX {
            let n = s.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
            // Enough to say what it is.
            if title(&got).is_some() {
                break;
            }
        }
        std::io::Result::Ok(got)
    };
    // What came before the time ran out counts too.
    let got = match tokio::time::timeout(PAGE_WAIT, ask).await {
        Ok(Ok(g)) => g,
        _ => return (false, None),
    };
    let web = got.starts_with(b"HTTP/");
    (web, web.then(|| title(&got)).flatten())
}

/// The first `<title>` of a page, without tags or surrounding space.
pub fn title(page: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(&page[..page.len().min(PAGE_MAX)]);
    let lower = text.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let t = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let t = t
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    (!t.is_empty()).then(|| t.chars().take(200).collect())
}

/// The chat's ports in words, for its agent (`status`).
pub fn describe(ports: Option<&ChatPorts>) -> String {
    let Some(p) = ports else {
        return "This chat has no ports on this node.".into();
    };
    let mut out = format!(
        "This chat's ports: {}-{} ($TURNOUT_PORT_RANGE_START = {}, $TURNOUT_PORT_RANGE_END = {}).",
        p.start, p.end, p.start, p.end
    );
    if p.open.is_empty() {
        out.push_str(" Nothing of it listens.");
        return out;
    }
    out.push_str(" Listening:");
    for o in &p.open {
        out.push_str(&format!("\n- {} on {} ({}", o.port, o.addr, o.process));
        if o.web {
            match &o.title {
                Some(t) => out.push_str(&format!(", a web page: \"{t}\"")),
                None => out.push_str(", answers HTTP"),
            }
        }
        if let Some(inner) = o.inner {
            out.push_str(&format!(", {inner} inside this chat's own network"));
        }
        if o.left_running {
            out.push_str(", left running");
        }
        out.push(')');
    }
    out
}

#[derive(Clone)]
struct Held {
    start: u16,
    project: Option<ProjectId>,
}

#[derive(Clone)]
struct Page {
    web: bool,
    title: Option<String>,
    tries: u8,
}

#[derive(Default)]
struct State {
    held: HashMap<BlockId, Held>,
    /// Chats on this node now (from their start until they stop or leave).
    here: HashSet<BlockId>,
    /// Every port that listened on this computer at the last look.
    busy: HashSet<u16>,
    /// What each chat was last reported to have.
    sent: HashMap<BlockId, ChatPorts>,
    pages: HashMap<(u32, u16), Page>,
}

/// The node's port blocks and what listens for its chats.
pub struct Ports {
    cache: LocalCache,
    link: HubLink,
    /// The process groups chats started.
    pub groups: procs::Groups,
    state: Mutex<State>,
    owners: Arc<Mutex<os::Owners>>,
    /// One block handed out at a time.
    giving: tokio::sync::Mutex<()>,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
    kick: tokio::sync::Notify,
    /// Chats that start here from now on get a network of their own (`isolate_network`).
    isolate: AtomicBool,
    /// How their networks are made; `None` until the runner says.
    net_setup: Mutex<Option<NetSetup>>,
    /// The chats that have a network of their own.
    nets: Mutex<HashMap<BlockId, Arc<Net>>>,
    /// Networks of chats that left, being stopped: one that comes back waits for it (pasta
    /// still holds its block's ports until then).
    stopping: Mutex<HashMap<BlockId, tokio::task::JoinHandle<()>>>,
}

impl Ports {
    pub async fn new(cache: LocalCache, link: HubLink) -> anyhow::Result<Self> {
        let held = cache
            .port_blocks()
            .await?
            .into_iter()
            .filter(|r| r.held)
            .map(|r| {
                let h = Held {
                    start: r.start,
                    project: None,
                };
                (r.block_id, h)
            })
            .collect();
        Ok(Self {
            cache,
            link,
            groups: Default::default(),
            state: Mutex::new(State {
                held,
                ..Default::default()
            }),
            owners: Default::default(),
            giving: Default::default(),
            looking: Default::default(),
            kick: Default::default(),
            isolate: Default::default(),
            net_setup: Default::default(),
            nets: Default::default(),
            stopping: Default::default(),
        })
    }

    /// How chats' networks are made (see [`Self::isolate`]).
    pub fn set_net_setup(&self, setup: NetSetup) {
        *self.net_setup.lock().unwrap() = Some(setup);
    }

    /// How chats' networks are made, once the runner said.
    pub fn net_setup(&self) -> Option<NetSetup> {
        self.net_setup.lock().unwrap().clone()
    }

    /// Whether chats that start here from now on get a network of their own. Chats here keep
    /// what they have.
    pub fn isolate(&self, on: bool) {
        self.isolate.store(on, Ordering::SeqCst);
    }

    /// The chat's network, if it has its own.
    pub fn net(&self, chat: BlockId) -> Option<Arc<Net>> {
        self.nets.lock().unwrap().get(&chat).cloned()
    }

    /// The chat's block, given now if it has none.
    /// The chat is here from now on, until [`Self::leave`].
    /// A chat that arrives while [`Self::isolate`] is on gets a network of its own.
    pub async fn acquire(&self, chat: BlockId, project: ProjectId) -> anyhow::Result<u16> {
        let _one = self.giving.lock().await;
        let arrived = !self.state.lock().unwrap().here.contains(&chat);
        let start = self.block_for(chat, project).await?;
        let setup = self.net_setup.lock().unwrap().clone();
        // A network whose helper died can't be joined: the chat gets a new one.
        let broken = self.net(chat).filter(|n| !n.alive());
        if broken.is_some() {
            tracing::warn!(%chat, "the chat's network is gone; making a new one");
            self.stop_net(chat);
        }
        let stopping = self.stopping.lock().unwrap().remove(&chat);
        let came_back = stopping.is_some();
        if let Some(s) = stopping {
            let _ = s.await;
        }
        let wanted = broken.is_some()
            || (arrived && self.isolate.load(Ordering::SeqCst) && self.net(chat).is_none());
        if let (true, Some(setup)) = (wanted, setup) {
            let block = (start, start + BLOCK_SIZE - 1);
            let mut made = Net::create(chat, block, &setup).await;
            // Back at once: the old pasta's connections may still be closing on the block's
            // ports for a moment, which keeps the new one from binding them.
            let until = tokio::time::Instant::now() + procs::GRACE;
            while came_back
                && tokio::time::Instant::now() < until
                && made
                    .as_ref()
                    .is_err_and(|e| format!("{e:#}").contains("Address already in use"))
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
                made = Net::create(chat, block, &setup).await;
            }
            match made {
                Ok(net) => {
                    self.nets.lock().unwrap().insert(chat, net);
                }
                Err(e) => {
                    self.state.lock().unwrap().here.remove(&chat);
                    return Err(e.context("this computer gives every chat a network of its own"));
                }
            }
        }
        Ok(start)
    }

    async fn block_for(&self, chat: BlockId, project: ProjectId) -> anyhow::Result<u16> {
        {
            let mut s = self.state.lock().unwrap();
            s.here.insert(chat);
            if let Some(h) = s.held.get_mut(&chat) {
                h.project = Some(project);
                return Ok(h.start);
            }
        }
        let rows = self.cache.port_blocks().await?;
        let mut busy = self.state.lock().unwrap().busy.clone();
        // The last look may be seconds old (or not yet made): a block another program took since is
        // skipped by trying its ports now. The chat's own block is its own, whatever listens there.
        let own = rows.iter().find(|r| r.block_id == chat).map(|r| r.start);
        let start = loop {
            let start = choose(&rows, chat, &busy)
                .ok_or_else(|| anyhow::anyhow!("every port block of this node is in use"))?;
            let taken: Vec<u16> = if Some(start) == own {
                vec![]
            } else {
                block(start)
                    .into_iter()
                    .flatten()
                    .filter(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_err())
                    .collect()
            };
            if taken.is_empty() {
                break start;
            }
            busy.extend(taken);
        };
        self.cache.hold_port_block(chat, start).await?;
        let held = Held {
            start,
            project: Some(project),
        };
        self.state.lock().unwrap().held.insert(chat, held);
        tracing::debug!(%chat, start, "port block given");
        self.kick();
        Ok(start)
    }

    /// The chat is no longer here: its process groups are stopped, and its block is free once
    /// nothing of it listens any more.
    /// Its network, when it has its own, is stopped with everything in it.
    pub fn leave(&self, chat: BlockId) {
        self.state.lock().unwrap().here.remove(&chat);
        self.groups.stop(chat);
        self.stop_net(chat);
        self.kick();
    }

    /// Stop the chat's network, if it has one: no process joins it from now on.
    fn stop_net(&self, chat: BlockId) {
        let Some(net) = self.nets.lock().unwrap().remove(&chat) else {
            return;
        };
        net.unjoin();
        let task = tokio::spawn(net.shut());
        let mut stopping = self.stopping.lock().unwrap();
        stopping.retain(|_, t| !t.is_finished());
        stopping.insert(chat, task);
    }

    /// First port of the chat's block, if it has one.
    pub fn start_of(&self, chat: BlockId) -> Option<u16> {
        self.state.lock().unwrap().held.get(&chat).map(|h| h.start)
    }

    /// Variables of the chat's processes: its ports and [`CHAT_VAR`].
    pub fn env(&self, chat: BlockId) -> Vec<(String, String)> {
        let mut env = self.start_of(chat).map(block_env).unwrap_or_default();
        env.push((CHAT_VAR.into(), chat.to_string()));
        env
    }

    /// The chat's block and what of it listens, as last found.
    pub fn of(&self, chat: BlockId) -> Option<ChatPorts> {
        let s = self.state.lock().unwrap();
        s.sent.get(&chat).cloned().or_else(|| {
            s.held.get(&chat).map(|h| ChatPorts {
                start: h.start,
                end: h.start + BLOCK_SIZE - 1,
                open: vec![],
            })
        })
    }

    /// Ports open for chats of `project` (a parent may look at its subagent's server).
    pub fn open_in(&self, project: ProjectId) -> HashSet<u16> {
        let s = self.state.lock().unwrap();
        s.sent
            .iter()
            .filter(|(c, _)| s.held.get(c).and_then(|h| h.project) == Some(project))
            .flat_map(|(_, p)| p.open.iter().map(|o| o.port))
            .collect()
    }

    /// Whether any chat has a block (then it is worth looking regularly).
    pub fn any(&self) -> bool {
        !self.state.lock().unwrap().held.is_empty()
    }

    /// Look soon.
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    pub async fn kicked(&self) {
        self.kick.notified().await;
    }

    /// Tell the Hub again what every chat has (after a reconnect).
    pub async fn report_all(&self) {
        let all: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .sent
            .clone()
            .into_iter()
            .collect();
        for (block_id, ports) in all {
            let ev = DaemonEvent::Ports {
                block_id,
                ports: Some(ports),
            };
            self.link.emit(ev).await;
        }
    }

    /// Stop whatever of the chat listens on `port`. `false`: nothing does.
    pub async fn stop(&self, chat: BlockId, port: u16) -> bool {
        // As it is now, not as it was at the last look.
        self.scan().await;
        let pid = {
            let s = self.state.lock().unwrap();
            let open = s.sent.get(&chat).map(|p| p.open.as_slice()).unwrap_or(&[]);
            open.iter().find(|o| o.port == port).map(|o| o.pid)
        };
        let Some(pid) = pid else { return false };
        tracing::info!(%chat, port, pid, "stopping what listens");
        // Its whole group, unless that is an agent's (a group the daemon started for the chat but
        // doesn't know, like ACP's): the agent goes on, only the server stops.
        let me = std::process::id();
        let known = self.groups.alive();
        let group = os::process(pid).is_some_and(|p| {
            i32::try_from(p.pgid).is_ok_and(|g| known.contains_key(&g))
                || os::process(p.pgid).is_none_or(|leader| leader.ppid != me)
        });
        procs::stop_process(pid, group).await;
        self.scan().await;
        true
    }

    /// Look at what listens, report what changed, and let go of blocks of chats that left and
    /// have nothing listening any more.
    pub async fn scan(&self) {
        let _one = self.looking.lock().await;
        let known: HashSet<BlockId> = self.state.lock().unwrap().held.keys().copied().collect();
        let groups = self.groups.alive();
        let owners = self.owners.clone();
        let nets: Vec<Arc<Net>> = self.nets.lock().unwrap().values().cloned().collect();
        let holders: Vec<u32> = nets.iter().map(|n| n.holder).collect();
        let by_holder: HashMap<u32, Arc<Net>> =
            nets.iter().map(|n| (n.holder, n.clone())).collect();
        let found = tokio::task::spawn_blocking(move || {
            let me = std::process::id();
            let sockets = owners.lock().unwrap().listeners(&holders);
            let busy: HashSet<u16> = sockets
                .iter()
                .filter(|s| s.net.is_none())
                .map(|s| s.port)
                .collect();
            let mut theirs: HashMap<u32, Option<BlockId>> = HashMap::new();
            let mut mine = Vec::new();
            for s in sockets.into_iter().filter(|s| s.pid != me) {
                let chat = match s.net.and_then(|h| by_holder.get(&h)) {
                    // Everything in a chat's own network is the chat's, but what Turnout runs there.
                    Some(net) if net.ours(s.pid) => None,
                    Some(net) => Some(net.chat),
                    None => *theirs
                        .entry(s.pid)
                        .or_insert_with(|| owner(s.pid, &groups, &known, os::process, os::env_var)),
                };
                if let Some(c) = chat {
                    let name = os::process(s.pid).map(|p| p.name).unwrap_or_default();
                    mine.push((c, s, name));
                }
            }
            (busy, mine)
        })
        .await;
        let Ok((busy, mut mine)) = found else { return };

        // Sockets in a chat's own network: the port this computer reaches each on.
        let mut inner_of: HashMap<(u32, u16), u16> = HashMap::new();
        for net in &nets {
            let listening: Vec<(IpAddr, u16)> = mine
                .iter()
                .filter(|(_, k, _)| k.net == Some(net.holder))
                .map(|(_, k, _)| (k.addr, k.port))
                .collect();
            let map = net.map(&listening).await;
            for (_, k, _) in mine
                .iter_mut()
                .filter(|(_, k, _)| k.net == Some(net.holder))
            {
                if let Some(host) = map.get(&k.port) {
                    if *host != k.port {
                        inner_of.insert((k.pid, *host), k.port);
                    }
                    k.port = *host;
                } else {
                    // Reachable from nowhere: not reported.
                    k.port = 0;
                }
            }
        }
        mine.retain(|(_, k, _)| k.port != 0);

        // Ask new ports what they are.
        let asks: Vec<(u32, u16, IpAddr)> = {
            let s = self.state.lock().unwrap();
            mine.iter()
                .filter(|(_, k, _)| {
                    s.pages
                        .get(&(k.pid, k.port))
                        .is_none_or(|p| !p.web && p.tries < PAGE_TRIES)
                })
                .map(|(_, k, _)| (k.pid, k.port, k.addr))
                .collect()
        };
        let answers =
            futures::future::join_all(asks.iter().map(|(_, port, addr)| page(*addr, *port))).await;

        let mut emit = Vec::new();
        let mut gone = Vec::new();
        {
            let mut s = self.state.lock().unwrap();
            s.busy = busy;
            let present = s.here.clone();
            for ((pid, port, _), (web, title)) in asks.into_iter().zip(answers) {
                let p = s.pages.entry((pid, port)).or_insert(Page {
                    web: false,
                    title: None,
                    tries: 0,
                });
                p.tries = p.tries.saturating_add(1);
                if web {
                    (p.web, p.title) = (true, title);
                }
            }
            let listening: HashSet<(u32, u16)> =
                mine.iter().map(|(_, k, _)| (k.pid, k.port)).collect();
            s.pages.retain(|k, _| listening.contains(k));

            let mut open: HashMap<BlockId, Vec<OpenPort>> = HashMap::new();
            for (chat, k, name) in mine {
                let page = s.pages.get(&(k.pid, k.port)).cloned();
                let list = open.entry(chat).or_default();
                // One port, several sockets (IPv4 and IPv6): the widest bind tells most.
                let widest = |a: &IpAddr| (!a.is_unspecified(), !a.is_loopback(), a.is_ipv6());
                if let Some(o) = list.iter_mut().find(|o| o.port == k.port) {
                    if widest(&k.addr) < widest(&o.addr.parse().unwrap_or(k.addr)) {
                        o.addr = k.addr.to_string();
                    }
                    continue;
                }
                list.push(OpenPort {
                    port: k.port,
                    addr: k.addr.to_string(),
                    pid: k.pid,
                    process: name,
                    web: page.as_ref().is_some_and(|p| p.web),
                    title: page.and_then(|p| p.title),
                    left_running: !present.contains(&chat),
                    inner: inner_of.get(&(k.pid, k.port)).copied(),
                });
            }
            let chats: Vec<(BlockId, u16)> = s.held.iter().map(|(c, h)| (*c, h.start)).collect();
            for (chat, start) in chats {
                let mut list = open.remove(&chat).unwrap_or_default();
                if list.is_empty() && !present.contains(&chat) {
                    s.held.remove(&chat);
                    if s.sent.remove(&chat).is_some() {
                        emit.push((chat, None));
                    }
                    gone.push(chat);
                    continue;
                }
                list.sort_by(|a, b| (a.port, &a.addr).cmp(&(b.port, &b.addr)));
                let now = ChatPorts {
                    start,
                    end: start + BLOCK_SIZE - 1,
                    open: list,
                };
                if s.sent.get(&chat) != Some(&now) {
                    s.sent.insert(chat, now.clone());
                    emit.push((chat, Some(now)));
                }
            }
        }
        for chat in gone {
            tracing::debug!(%chat, "port block free");
            if let Err(e) = self.cache.release_port_block(chat).await {
                tracing::warn!(%chat, error = %e, "letting go of a port block failed");
            }
        }
        for (block_id, ports) in emit {
            self.link.emit(DaemonEvent::Ports { block_id, ports }).await;
        }
    }
}

#[cfg(test)]
mod tests;
