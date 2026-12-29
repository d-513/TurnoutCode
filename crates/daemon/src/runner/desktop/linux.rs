//! Linux virtual screen backend: private headless sway + wayvnc + D-Bus + AT-SPI2.

use super::{
    CAP, DesktopStatusInfo, IDLE, SIZE, WAIT, atspi, host, session, snapshot, sway, tools,
    turned_off, wl,
};
use crate::hub_client::HubLink;
use session::{Paths, Programs};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    desktop::{DesktopMode, DesktopState, DesktopWindow},
    ids::BlockId,
    rpc::DaemonEvent,
};

/// wayvnc keeps running this long after the last viewer left.
const VNC_LINGER: Duration = Duration::from_secs(30);
/// Set in every program of a screen: whose it is (leftovers are found by it).
pub(crate) const OWNER_VAR: &str = "TURNOUT_DESKTOP_OF";

/// The screens of this node's chats (both isolated Sway screens and the single Host session).
pub struct Desktops {
    programs: Result<Programs, String>,
    off: bool,
    /// Sockets: `<rt_root>/<chat>` (short: unix socket paths have a limit).
    rt_root: PathBuf,
    /// Homes and the group files: `<state_root>/<chat>`.
    state_root: PathBuf,
    link: HubLink,
    groups: Weak<super::super::ports::Ports>,
    slots: Arc<Semaphore>,
    open: Mutex<HashMap<BlockId, Arc<Desktop>>>,
    starting: Mutex<HashMap<BlockId, Arc<tokio::sync::Mutex<()>>>>,
    /// Host / user-session CUA manager (`DesktopMode::Host`).
    pub host: host::HostManager,
}

/// Where the screens' sockets go: `<runtime_dir>/desktop`, unless that is too long for the
/// sockets in it (108 bytes), then a folder of this user's in the temporary directory.
fn rt_root(runtime_dir: &Path) -> PathBuf {
    let preferred = runtime_dir.join("desktop");
    if preferred.as_os_str().len() + 32 < 100 {
        return preferred;
    }
    // SAFETY: plain syscall.
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("turnout-desktop-{uid}"))
}

/// A chat's folder name: short, for socket paths.
fn short(chat: BlockId) -> String {
    let s = chat.to_string().replace('-', "");
    s[s.len() - 16..].to_owned()
}

/// The programs, from `TURNOUT_DESKTOP_TOOLS` and `PATH`.
pub fn programs() -> Result<Programs, String> {
    let tools = crate::config::var("desktop_tools").map(PathBuf::from);
    session::find(tools.as_deref(), std::env::var_os("PATH").as_deref())
}

/// Human-readable availability for Settings → This computer.
pub fn desktop_status() -> DesktopStatusInfo {
    let host_info = host::host_status();
    if turned_off() {
        return DesktopStatusInfo {
            available: false,
            backend: "none".into(),
            summary: "Turned off".into(),
            detail: "Virtual screens are disabled on this node (TURNOUT_DESKTOP=off).".into(),
            host: host_info,
        };
    }
    match programs() {
        Ok(p) => DesktopStatusInfo {
            available: true,
            backend: "sway".into(),
            summary: "Headless Sway (Wayland)".into(),
            detail: format!(
                "Isolated Wayland screen per chat via {} and {}{}{}.",
                p.sway.display(),
                p.wayvnc.display(),
                if p.xwayland.is_some() {
                    ", with Xwayland"
                } else {
                    ""
                },
                if p.registryd.is_some() {
                    " and AT-SPI2"
                } else {
                    ""
                },
            ),
            host: host_info,
        },
        Err(missing) => DesktopStatusInfo {
            available: false,
            backend: "none".into(),
            summary: format!("Missing {missing}"),
            detail: format!(
                "Install {missing} (or set TURNOUT_DESKTOP_TOOLS) to enable isolated virtual screens on this node."
            ),
            host: host_info,
        },
    }
}

impl Desktops {
    /// What earlier daemons left running is stopped and their folders deleted. Everything
    /// closes on `shutdown`.
    pub fn new(
        runtime_dir: &Path,
        state_root: PathBuf,
        link: HubLink,
        ports: Weak<super::super::ports::Ports>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let rt_root = rt_root(runtime_dir);
        stop_leftovers(&state_root);
        let _ = std::fs::remove_dir_all(&state_root);
        let _ = std::fs::remove_dir_all(&rt_root);
        let this = Arc::new(Self {
            programs: programs(),
            off: turned_off(),
            rt_root,
            state_root,
            link: link.clone(),
            groups: ports,
            slots: Arc::new(Semaphore::new(CAP)),
            open: Default::default(),
            starting: Default::default(),
            host: host::HostManager::new(link),
        });
        let weak = Arc::downgrade(&this);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    () = shutdown.cancelled() => break,
                }
                let Some(this) = weak.upgrade() else { return };
                this.tidy();
            }
            if let Some(this) = weak.upgrade() {
                let all: Vec<_> = this.open.lock().unwrap().drain().map(|(_, d)| d).collect();
                for d in all {
                    d.shutdown().await;
                }
                this.host.shutdown_all().await;
            }
        });
        this
    }

    /// The node can give chats an isolated virtual screen.
    pub fn available(&self) -> bool {
        !self.off && self.programs.is_ok()
    }

    /// Whether this node can serve `desktop_*` tools for `mode`.
    pub fn available_for(&self, mode: DesktopMode) -> bool {
        match mode {
            DesktopMode::Off => false,
            DesktopMode::Isolated => self.available(),
            DesktopMode::Host => self.host.available(),
        }
    }

    /// Why this node cannot start a headless Sway screen, if it cannot.
    pub fn unavailable_reason(&self) -> Option<String> {
        if self.off {
            return Some(
                "virtual screens are turned off on this node (TURNOUT_DESKTOP=off)".into(),
            );
        }
        if let Err(missing) = &self.programs {
            return Some(format!(
                "this node is missing {missing} (install them or set TURNOUT_DESKTOP_TOOLS)"
            ));
        }
        None
    }

    /// One line for `status`.
    pub fn describe(&self, chat: BlockId, mode: DesktopMode) -> String {
        match mode {
            DesktopMode::Off => "Screen: disabled for this chat.".into(),
            DesktopMode::Host => self.host.describe(chat),
            DesktopMode::Isolated => {
                if self.off {
                    return "Screen: turned off on this node (TURNOUT_DESKTOP=off), so there are no desktop_* tools.".into();
                }
                match (&self.programs, self.get(chat)) {
                    (Err(missing), _) => format!(
                        "Screen: none on this node ({missing} missing), so there are no desktop_* tools."
                    ),
                    (Ok(_), Some(d)) => {
                        let s = d.state();
                        format!(
                            "Screen: {}x{}, {} window{}; GUI apps you start open there.",
                            s.width,
                            s.height,
                            s.windows.len(),
                            if s.windows.len() == 1 { "" } else { "s" }
                        )
                    }
                    (Ok(_), None) => "Screen: not started; any desktop_* tool starts it, then GUI apps you start open there.".into(),
                }
            }
        }
    }

    fn paths(&self, chat: BlockId) -> Paths {
        Paths {
            rt: self.rt_root.join(short(chat)),
            home: self.state_root.join(chat.to_string()).join("home"),
        }
    }

    /// Variables for the chat's processes:
    /// - `Off`: empty (host display vars remain stripped by `child_env`).
    /// - `Isolated`: private Sway socket/bus paths (host display vars remain stripped).
    /// - `Host`: explicitly passes the user's real display/session env vars from the daemon.
    pub fn env(&self, chat: BlockId, mode: DesktopMode) -> Vec<(String, String)> {
        match mode {
            DesktopMode::Off => vec![],
            DesktopMode::Host => host::host_session_env(),
            DesktopMode::Isolated => {
                if !self.available() {
                    return vec![];
                }
                let p = self.paths(chat);
                let mut env = session::app_env(&p);
                if let Some(d) = self.get(chat)
                    && let Some(display) = &d.display
                {
                    env.push(("DISPLAY".into(), display.clone()));
                }
                env
            }
        }
    }

    /// Handle `DesktopTake` (take over / pause agent, plus optional window focus) for whichever
    /// mode (isolated or host) is currently active on `chat`.
    pub async fn take(
        &self,
        chat: BlockId,
        taken: bool,
        focus: Option<i64>,
    ) -> anyhow::Result<DesktopState> {
        if let Some(h) = self.host.get(chat) {
            if let Some(id) = focus {
                h.focus_window(id).await?;
            }
            h.set_taken(taken).await;
            h.touch();
            return Ok(h.state());
        }
        let Some(d) = self.get(chat) else {
            anyhow::bail!("the chat has no screen");
        };
        if let Some(id) = focus {
            d.focus_window(id).await?;
        }
        d.set_taken(taken).await;
        d.touch();
        Ok(d.state())
    }

    /// Variables for a standalone GUI app run (`gui = true` in `.turnout.toml`), once its screen
    /// is running: includes `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, and
    /// `DISPLAY` so GTK/Qt/Electron/Tauri/SDL apps open inside this Sway screen.
    pub fn gui_app_env(&self, owner: BlockId) -> Vec<(String, String)> {
        let Some(d) = self.get(owner) else {
            return vec![];
        };
        session::gui_app_env(&d.paths, d.display.as_deref())
    }

    pub fn get(&self, chat: BlockId) -> Option<Arc<Desktop>> {
        let d = self.open.lock().unwrap().get(&chat).cloned()?;
        if d.is_closed() {
            self.open.lock().unwrap().remove(&chat);
            return None;
        }
        Some(d)
    }

    /// Close a chat's screen (isolated or host) and everything on it.
    pub fn close(&self, chat: BlockId) {
        self.host.close(chat);
        self.starting.lock().unwrap().remove(&chat);
        if let Some(d) = self.open.lock().unwrap().remove(&chat) {
            tokio::spawn(async move { d.shutdown().await });
        }
    }

    /// Close a screen and wait until its processes and directories are gone.
    pub async fn close_now(&self, chat: BlockId) {
        self.starting.lock().unwrap().remove(&chat);
        let d = self.open.lock().unwrap().remove(&chat);
        if let Some(d) = d {
            d.shutdown().await;
        }
    }

    /// Close idle screens without windows, and forget closed ones.
    fn tidy(&self) {
        let idle: Vec<BlockId> = self
            .open
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, d)| {
                d.is_closed()
                    || (d.close_when_idle && d.idle_for() >= IDLE && d.state().windows.is_empty())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in idle {
            self.close(id);
        }
    }

    /// Tell the Hub again what is open (after a reconnect).
    pub async fn report_all(&self) {
        let all: Vec<_> = self.open.lock().unwrap().values().cloned().collect();
        for d in all.into_iter().filter(|d| !d.is_closed()) {
            d.announce().await;
        }
        self.host.report_all().await;
    }

    /// The chat's screen, started if needed. `env`: the chat's own variables (its ports, which
    /// name the chat and put the programs in its network when it has one).
    pub async fn get_or_start(
        &self,
        chat: BlockId,
        env: Vec<(String, String)>,
    ) -> anyhow::Result<Arc<Desktop>> {
        self.get_or_start_with(chat, env, SIZE, true).await
    }

    /// An isolated headless Sway screen for a GUI app run (`gui = true` in `.turnout.toml`),
    /// sized to `size` and kept alive for the lifetime of the run (closed when the run stops).
    pub async fn get_or_start_app(
        &self,
        owner: BlockId,
        env: Vec<(String, String)>,
        size: (u32, u32),
    ) -> anyhow::Result<Arc<Desktop>> {
        self.get_or_start_with(owner, env, size, false).await
    }

    async fn get_or_start_with(
        &self,
        chat: BlockId,
        env: Vec<(String, String)>,
        size: (u32, u32),
        close_when_idle: bool,
    ) -> anyhow::Result<Arc<Desktop>> {
        let one = self
            .starting
            .lock()
            .unwrap()
            .entry(chat)
            .or_default()
            .clone();
        let _one = one.lock().await;
        if let Some(d) = self.get(chat) {
            return Ok(d);
        }
        anyhow::ensure!(!self.off, "{}", self.describe(chat, DesktopMode::Isolated));
        let programs = self
            .programs
            .clone()
            .map_err(|_| anyhow::anyhow!("{}", self.describe(chat, DesktopMode::Isolated)))?;
        let slot = match self.slots.clone().try_acquire_owned() {
            Ok(s) => s,
            Err(_) => tokio::time::timeout(WAIT, self.slots.clone().acquire_owned())
                .await
                .map_err(|_| {
                    let holders = self.open.lock().unwrap().len();
                    anyhow::anyhow!(
                        "{CAP} screens are already open on this node ({holders} active), \
                         the most it runs at once, and none closed within a minute. Try again later."
                    )
                })??,
        };
        let paths = self.paths(chat);
        let d = Desktop::start(
            chat,
            programs,
            paths,
            env,
            size,
            close_when_idle,
            self.link.clone(),
            slot,
        )
        .await?;
        if let Some(p) = self.groups.upgrade() {
            p.groups.add(chat, d.pgid);
        }
        self.open.lock().unwrap().insert(chat, d.clone());
        tokio::spawn(Desktop::follow(Arc::downgrade(&d)));
        d.announce().await;
        Ok(d)
    }
}

/// Stop the programs of screens an earlier daemon left: each folder's `group` names a process
/// group, stopped only if its leader still says it belongs to that screen.
fn stop_leftovers(state_root: &Path) {
    let Ok(dirs) = std::fs::read_dir(state_root) else {
        return;
    };
    for d in dirs.flatten() {
        let name = d.file_name().to_string_lossy().into_owned();
        let Some(pgid) = std::fs::read_to_string(d.path().join("group"))
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|g| *g > 1)
        else {
            continue;
        };
        let environ = std::fs::read(format!("/proc/{pgid}/environ")).unwrap_or_default();
        let mark = format!("{OWNER_VAR}={name}");
        if environ.split(|b| *b == 0).any(|e| e == mark.as_bytes()) {
            // SAFETY: plain syscall on a group that is a leftover screen's.
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
        }
    }
}

pub struct Desktop {
    pub chat: BlockId,
    pub(super) paths: Paths,
    programs: Programs,
    /// The process group of every program of the screen.
    pub pgid: i32,
    /// The programs, killed when dropped.
    children: Mutex<Vec<tokio::process::Child>>,
    pub wl: wl::Wl,
    pub sway: sway::Ipc,
    /// Xwayland's display (`:2`), if it has one.
    pub display: Option<String>,
    /// The accessibility registry runs.
    pub a11y: bool,
    /// The daemon's connection to the screen's bus ([`atspi`]).
    pub(super) bus: tokio::sync::Mutex<Option<atspi::A11y>>,
    /// The chat's variables the programs were started with.
    env: Vec<(String, String)>,
    vnc: tokio::sync::Mutex<Option<tokio::process::Child>>,
    viewers: Mutex<usize>,
    /// Counts viewers coming and going: a stop of wayvnc planned before is off.
    vnc_gen: AtomicU64,
    state: Mutex<DesktopState>,
    windows: Mutex<Vec<sway::Window>>,
    /// What the agent was last shown of the windows and trees.
    pub seen: Mutex<tools::Seen>,
    pub refs: Mutex<snapshot::Refs>,
    /// The factor from the last whole-screen screenshot's pixels to the screen's.
    pub shot_scale: Mutex<f64>,
    last_used: Mutex<Instant>,
    /// Close automatically after [`IDLE`] with no windows (true for chats; false for GUI app runs
    /// whose lifecycle is tied to the run itself).
    close_when_idle: bool,
    taken: watch::Sender<bool>,
    closed: AtomicBool,
    stop: CancellationToken,
    link: HubLink,
    _slot: OwnedSemaphorePermit,
}

/// Kills the screen's process group if [`Desktop::start`] is dropped/cancelled mid-startup.
struct StartupGroupGuard(i32);

impl Drop for StartupGroupGuard {
    fn drop(&mut self) {
        if self.0 > 1 {
            kill_group(self.0);
        }
    }
}

impl Desktop {
    #[allow(clippy::too_many_arguments)]
    async fn start(
        chat: BlockId,
        programs: Programs,
        paths: Paths,
        env: Vec<(String, String)>,
        size: (u32, u32),
        close_when_idle: bool,
        link: HubLink,
        slot: OwnedSemaphorePermit,
    ) -> anyhow::Result<Arc<Self>> {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_dir_all(&paths.rt);
        std::fs::create_dir_all(&paths.rt)?;
        std::fs::set_permissions(&paths.rt, std::fs::Permissions::from_mode(0o700))?;
        std::fs::create_dir_all(&paths.home)?;
        let state_dir = paths.home.parent().unwrap_or(&paths.home).to_owned();
        let (w, h) = size;
        let initial_state = DesktopState {
            mode: DesktopMode::Isolated,
            width: w,
            height: h,
            scale: 1,
            windows: vec![],
            taken_over: false,
        };
        let _ = std::fs::write(
            paths.bar_status_file(),
            session::format_bar_status(&initial_state),
        );
        let sway_conf = state_dir.join("sway.conf");
        std::fs::write(
            &sway_conf,
            session::sway_config(
                w,
                h,
                1,
                programs.xwayland.is_some(),
                &paths.display_file(),
                &paths.bar_status_file(),
                programs.swaybar.as_deref(),
            ),
        )?;
        let bus_conf = state_dir.join("bus.conf");
        std::fs::write(&bus_conf, session::bus_config(&paths.bus()))?;

        let short_name = chat.to_string();
        let mut base: Vec<(String, String)> = env.clone();
        base.extend([
            ("HOME".into(), paths.home.display().to_string()),
            ("XDG_RUNTIME_DIR".into(), paths.rt.display().to_string()),
            (
                "XDG_CONFIG_HOME".into(),
                paths.home.join(".config").display().to_string(),
            ),
            (
                "XDG_CACHE_HOME".into(),
                paths.home.join(".cache").display().to_string(),
            ),
            (
                "XDG_DATA_HOME".into(),
                paths.home.join(".local/share").display().to_string(),
            ),
            ("DBUS_SESSION_BUS_ADDRESS".into(), paths.bus_address()),
            ("AT_SPI_BUS_ADDRESS".into(), paths.bus_address()),
            (OWNER_VAR.into(), short_name),
        ]);
        let log = |name: &str| -> std::process::Stdio {
            std::fs::File::create(state_dir.join(name))
                .map(Into::into)
                .unwrap_or_else(|_| std::process::Stdio::null())
        };
        let spawn = |argv: Vec<String>,
                     extra: &[(&str, String)],
                     group: i32,
                     out: std::process::Stdio|
         -> anyhow::Result<tokio::process::Child> {
            let mut e = base.clone();
            e.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
            let mut c = super::super::procs::command(argv, &paths.home, &e);
            c.process_group(group)
                .stdout(std::process::Stdio::null())
                .stderr(out);
            Ok(c.spawn()?)
        };
        let s = |p: &Path| p.display().to_string();

        // 1. The bus; its process group is the screen's.
        let mut children = vec![];
        let bus = spawn(
            vec![
                s(&programs.dbus_daemon),
                format!("--config-file={}", bus_conf.display()),
                "--nofork".into(),
                "--nosyslog".into(),
            ],
            &[],
            0,
            log("dbus.log"),
        )
        .map_err(|e| anyhow::anyhow!("starting dbus-daemon failed: {e}"))?;
        let pgid = bus.id().map(|p| p as i32).unwrap_or(0);
        let mut pgid_guard = StartupGroupGuard(pgid);
        std::fs::write(state_dir.join("group"), pgid.to_string())?;
        children.push(bus);
        let alive = |cs: &mut Vec<tokio::process::Child>| {
            cs.iter_mut().all(|c| matches!(c.try_wait(), Ok(None)))
        };
        let fail = |what: &str, cs: &mut Vec<tokio::process::Child>, logfile: &str| {
            kill_group(pgid);
            cs.clear();
            let said = std::fs::read_to_string(state_dir.join(logfile)).unwrap_or_default();
            let said: Vec<&str> = said.lines().rev().take(8).collect();
            let said: Vec<&str> = said.into_iter().rev().collect();
            anyhow::anyhow!("the screen didn't start: {what}\n{}", said.join("\n"))
        };
        if !session::appears(&paths.bus(), Duration::from_secs(5), || {
            alive(&mut children)
        })
        .await
        {
            return Err(fail("dbus-daemon made no bus", &mut children, "dbus.log"));
        }

        // 2. sway, headless, without a GPU.
        let mut sway_env = vec![
            ("WLR_BACKENDS", "headless".to_owned()),
            ("WLR_LIBINPUT_NO_DEVICES", "1".into()),
            ("WLR_RENDERER", "pixman".into()),
            ("SWAYSOCK", s(&paths.sway_ipc())),
        ];
        if let Some(x) = &programs.xwayland {
            sway_env.push(("WLR_XWAYLAND", s(x)));
        }
        let sway = spawn(
            vec![s(&programs.sway), "-c".into(), s(&sway_conf)],
            &sway_env,
            pgid,
            log("sway.log"),
        );
        match sway {
            Ok(c) => children.push(c),
            Err(e) => {
                return Err(fail(
                    &format!("starting sway failed: {e}"),
                    &mut children,
                    "sway.log",
                ));
            }
        }
        let ok = session::appears(&paths.wayland(), Duration::from_secs(10), || {
            alive(&mut children)
        })
        .await
            && session::appears(&paths.sway_ipc(), Duration::from_secs(5), || {
                alive(&mut children)
            })
            .await;
        if !ok {
            return Err(fail("sway made no display", &mut children, "sway.log"));
        }

        // 3. Our own devices, before any app can start.
        let socket = paths.wayland();
        let wl = match tokio::task::spawn_blocking(move || wl::Wl::connect(&socket, size)).await? {
            Ok(w) => w,
            Err(e) => {
                return Err(fail(
                    &format!("connecting to sway failed: {e:#}"),
                    &mut children,
                    "sway.log",
                ));
            }
        };

        // 4. The accessibility registry: apps register with it only when they start.
        let mut a11y = false;
        if let Some(r) = &programs.registryd {
            match spawn(vec![s(r)], &[], pgid, log("a11y.log")) {
                Ok(c) => {
                    children.push(c);
                    a11y = true;
                }
                Err(e) => tracing::warn!(error = %e, "at-spi2-registryd didn't start"),
            }
        }
        // sway writes Xwayland's display once it has read its configuration.
        let display = if programs.xwayland.is_some() {
            session::appears(&paths.display_file(), Duration::from_secs(2), || true).await;
            std::fs::read_to_string(paths.display_file())
                .ok()
                .map(|d| d.trim().to_owned())
                .filter(|d| d.starts_with(':'))
        } else {
            None
        };
        let this = Arc::new(Self {
            chat,
            sway: sway::Ipc::new(&paths.sway_ipc()),
            paths,
            programs,
            pgid,
            children: Mutex::new(children),
            wl,
            display,
            a11y,
            bus: Default::default(),
            env,
            vnc: Default::default(),
            viewers: Mutex::new(0),
            vnc_gen: AtomicU64::new(0),
            state: Mutex::new(DesktopState {
                mode: DesktopMode::Isolated,
                width: w,
                height: h,
                scale: 1,
                windows: vec![],
                taken_over: false,
            }),
            windows: Default::default(),
            seen: Default::default(),
            refs: Default::default(),
            shot_scale: Mutex::new(1.0),
            last_used: Mutex::new(Instant::now()),
            close_when_idle,
            taken: watch::channel(false).0,
            closed: AtomicBool::new(false),
            stop: CancellationToken::new(),
            link,
            _slot: slot,
        });
        pgid_guard.0 = 0;
        if a11y {
            // Be the bus's `org.a11y.Bus`, saying a screen reader runs: Chromium and Qt build
            // their trees only then. Before any app starts.
            if let Err(e) = this.a11y().await {
                tracing::debug!(error = %e, "the accessibility bus didn't answer");
            }
        }
        Ok(this)
    }

    pub fn state(&self) -> DesktopState {
        self.state.lock().unwrap().clone()
    }

    /// The windows as last seen.
    pub fn windows(&self) -> Vec<sway::Window> {
        self.windows.lock().unwrap().clone()
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    fn idle_for(&self) -> Duration {
        if *self.viewers.lock().unwrap() > 0 {
            return Duration::ZERO;
        }
        self.last_used.lock().unwrap().elapsed()
    }

    pub async fn focus_window(&self, id: i64) -> anyhow::Result<()> {
        self.sway.run(&format!("[con_id={id}] focus")).await
    }

    fn write_bar_status(&self) {
        let line = session::format_bar_status(&self.state());
        let path = self.paths.bar_status_file();
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, &line).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    async fn announce(&self) {
        self.write_bar_status();
        let state = self.state();
        self.link
            .emit(DaemonEvent::Desktop {
                block_id: self.chat,
                state: Some(state),
            })
            .await;
    }

    /// Read the windows again; announced when they changed.
    pub async fn refresh(&self) -> anyhow::Result<Vec<sway::Window>> {
        let wins = self.sway.windows().await?;
        let shown: Vec<DesktopWindow> = wins
            .iter()
            .map(|w| DesktopWindow {
                id: w.id,
                app: w.app.clone(),
                title: w.title.clone(),
                focused: w.focused,
            })
            .collect();
        *self.windows.lock().unwrap() = wins.clone();
        let changed = {
            let mut s = self.state.lock().unwrap();
            let changed = s.windows != shown;
            s.windows = shown;
            changed
        };
        if changed {
            self.announce().await;
        }
        Ok(wins)
    }

    /// Watch the windows while the screen lives; close it if sway goes away.
    async fn follow(this: Weak<Self>) {
        let stop = match this.upgrade() {
            Some(d) => d.stop.clone(),
            None => return,
        };
        loop {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                () = stop.cancelled() => return,
            }
            let Some(d) = this.upgrade() else { return };
            if d.refresh().await.is_err() {
                tracing::info!(chat = %d.chat, "the chat's screen went away");
                d.shutdown().await;
                return;
            }
        }
    }

    /// Wait while the user has the screen.
    pub async fn wait_for_user(&self) -> anyhow::Result<()> {
        let mut rx = self.taken.subscribe();
        let free = tokio::time::timeout(WAIT, rx.wait_for(|t| !*t)).await;
        anyhow::ensure!(
            matches!(free, Ok(Ok(_))),
            "The user is using the screen and hasn't given it back within a minute. Wait and \
             try again, or ask the user to give it back. Screenshots and snapshots still work."
        );
        Ok(())
    }

    /// Take over (`true`) or give back.
    pub async fn set_taken(&self, taken: bool) {
        let changed = self.taken.send_replace(taken) != taken;
        self.state.lock().unwrap().taken_over = taken;
        if changed {
            self.announce().await;
        }
    }

    pub fn is_taken(&self) -> bool {
        *self.taken.borrow()
    }

    /// Change the screen's size and scale.
    pub async fn resize(&self, width: u32, height: u32, scale: u32) -> anyhow::Result<()> {
        self.sway
            .run(&format!(
                "output HEADLESS-1 mode {width}x{height} scale {scale}; floating_maximum_size {} x {}",
                width / scale,
                height / scale
            ))
            .await?;
        // The pointer's extent is in layout pixels.
        let size = (width / scale, height / scale);
        self.wl
            .run(move |c| {
                c.size = size;
                Ok(())
            })
            .await?;
        {
            let mut s = self.state.lock().unwrap();
            s.width = width;
            s.height = height;
            s.scale = scale;
        }
        self.announce().await;
        Ok(())
    }

    /// wayvnc for the viewers, started if it isn't running.
    pub async fn ensure_vnc(&self) -> anyhow::Result<PathBuf> {
        let sock = self.paths.vnc();
        let mut vnc = self.vnc.lock().await;
        if let Some(c) = vnc.as_mut()
            && matches!(c.try_wait(), Ok(None))
            && sock.exists()
        {
            return Ok(sock);
        }
        let _ = std::fs::remove_file(&sock);
        let s = |p: &Path| p.display().to_string();
        let mut e = self.env.clone();
        e.extend([
            ("HOME".into(), s(&self.paths.home)),
            ("XDG_RUNTIME_DIR".into(), s(&self.paths.rt)),
            ("WAYLAND_DISPLAY".into(), s(&self.paths.wayland())),
            (OWNER_VAR.into(), self.chat.to_string()),
        ]);
        let argv = vec![
            s(&self.programs.wayvnc),
            "--config=/dev/null".into(),
            "--render-cursor".into(),
            "--max-fps=60".into(),
            "--disable-resizing".into(),
            "--log-level=error".into(),
            format!("--socket={}", s(&self.paths.rt.join("vnc-ctl"))),
            "--output=HEADLESS-1".into(),
            "--unix-socket".into(),
            s(&sock),
        ];
        let mut c = super::super::procs::command(argv, &self.paths.home, &e);
        c.process_group(self.pgid)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = c
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting wayvnc failed: {e}"))?;
        let up = session::appears(&sock, Duration::from_secs(5), || {
            matches!(child.try_wait(), Ok(None))
        })
        .await;
        anyhow::ensure!(up, "wayvnc didn't start");
        *vnc = Some(child);
        Ok(sock)
    }

    /// A viewer came (`true`) or left. The last one leaving gives the screen back, and wayvnc
    /// stops a little later unless another comes.
    pub fn viewer(self: &Arc<Self>, came: bool) {
        let generation = self.vnc_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let last = {
            let mut v = self.viewers.lock().unwrap();
            *v = if came { *v + 1 } else { v.saturating_sub(1) };
            *v == 0
        };
        if came || !last {
            return;
        }
        let d = self.clone();
        tokio::spawn(async move {
            d.set_taken(false).await;
            d.touch();
            tokio::time::sleep(VNC_LINGER).await;
            if d.vnc_gen.load(Ordering::SeqCst) == generation
                && *d.viewers.lock().unwrap() == 0
                && let Some(mut c) = d.vnc.lock().await.take()
            {
                let _ = c.start_kill();
            }
        });
    }

    /// Close it and everything on it.
    pub async fn shutdown(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stop.cancel();
        kill_group(self.pgid);
        // Apps the agent started from its terminal aren't in the group; without their screen
        // they end by themselves.
        let children: Vec<_> = std::mem::take(&mut *self.children.lock().unwrap());
        for mut c in children {
            let _ = tokio::time::timeout(Duration::from_secs(2), c.wait()).await;
        }
        if let Some(mut c) = self.vnc.lock().await.take() {
            let _ = c.start_kill();
        }
        let _ = std::fs::remove_dir_all(&self.paths.rt);
        if let Some(dir) = self.paths.home.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.link
            .emit(DaemonEvent::Desktop {
                block_id: self.chat,
                state: None,
            })
            .await;
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::SeqCst) {
            kill_group(self.pgid);
        }
    }
}

fn kill_group(pgid: i32) {
    // SAFETY: plain syscall; never this daemon's group.
    if pgid > 1 && pgid != unsafe { libc::getpgrp() } {
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
