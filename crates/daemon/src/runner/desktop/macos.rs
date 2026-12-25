//! macOS virtual screen backend (`docs/Computer_Use.md`).
//!
//! Why macOS cannot isolate host apps directly: macOS WindowServer enforces a single hardware
//! cursor, single key focus, single menubar/Dock, and single pasteboard per Aqua login session.
//! Even with private `CGVirtualDisplay`, `CGEventPost` warps the user's real cursor and steals
//! focus, while `CGEventPostToPid` does not reliably deliver mouse clicks to background AppKit
//! or Electron windows. Turnout never hijacks the user's real desktop.
//!
//! Genuine isolation on macOS therefore comes from virtualization:
//! 1. **Built-in Podman/Docker sandbox** (already supported on macOS via `executor/oci.rs`): runs
//!    Linux `turnoutd` + `sway` + `wayvnc` + AT-SPI inside a Linux container VM for cross-platform
//!    and web/Electron/GTK/Qt GUI apps.
//! 2. **Tart macOS VM backend** (implemented here): when `tart` (Cirrus Labs, built on Apple
//!    `Virtualization.framework`) is installed AND `TURNOUT_DESKTOP_VM=<base-vm>` is configured,
//!    each chat that opts into a virtual screen gets an instant APFS copy-on-write clone
//!    (`tart clone`) booted headlessly with `tart run --no-graphics --vnc-experimental`, driven
//!    over its localhost RFB server (`rfb.rs`) and streamed live to `DesktopPanel` with take-over
//!    gating (`view::Filter`).

use super::{CAP, DesktopStatusInfo, HEADER, IDLE, WAIT, keys, rfb, turned_off};
use crate::hub_client::HubLink;
use anyhow::{Context, anyhow, bail};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    desktop::{DesktopState, DesktopWindow},
    ids::BlockId,
    rpc::DaemonEvent,
};

/// Prefix for ephemeral Tart clones created by Turnout (cleaned up on close and daemon start).
const VM_PREFIX: &str = "turnout-screen-";
/// How long to wait for `tart run --vnc-experimental` to print its VNC URI and accept connections.
const BOOT_TIMEOUT: Duration = Duration::from_secs(90);

/// Detected macOS screen configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacosPrograms {
    pub tart: PathBuf,
    pub base_vm: String,
}

/// Pure detection logic (unit-tested with fake lookups).
pub fn detect_status(
    off: bool,
    tart: Option<PathBuf>,
    vm: Option<String>,
    oci: Option<&str>,
) -> (Result<MacosPrograms, String>, DesktopStatusInfo) {
    if off {
        return (
            Err("turned off (TURNOUT_DESKTOP=off)".into()),
            DesktopStatusInfo {
                available: false,
                backend: "none".into(),
                summary: "Turned off".into(),
                detail: "Virtual screens are disabled on this Mac (TURNOUT_DESKTOP=off).".into(),
            },
        );
    }
    let vm = vm.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    match (tart, vm) {
        (Some(tart), Some(base_vm)) => {
            let summary = format!("Tart macOS VM ({base_vm})");
            let detail = format!(
                "Isolated Apple Virtualization macOS VMs via {} using base image {base_vm} \
                 (APFS copy-on-write clone per chat, headless VNC, never touches your Mac's cursor or focus).",
                tart.display()
            );
            (
                Ok(MacosPrograms { tart, base_vm }),
                DesktopStatusInfo {
                    available: true,
                    backend: "tart_vm".into(),
                    summary,
                    detail,
                },
            )
        }
        (Some(tart), None) => {
            let oci_hint = oci
                .map(|r| format!(" For Linux/web GUI apps, your {r} sandbox already includes a Sway virtual screen."))
                .unwrap_or_default();
            let detail = format!(
                "Tart was found at {}, but TURNOUT_DESKTOP_VM is not set. Set TURNOUT_DESKTOP_VM=<vm-name> \
                 (for example a pulled Cirrus Labs macOS image) to enable isolated macOS VM screens.{oci_hint}",
                tart.display()
            );
            (
                Err("TURNOUT_DESKTOP_VM not set".into()),
                DesktopStatusInfo {
                    available: false,
                    backend: "none".into(),
                    summary: "Needs a Tart VM image".into(),
                    detail,
                },
            )
        }
        (None, _) => {
            let detail = match oci {
                Some(r) => format!(
                    "macOS cannot isolate host GUI apps without hijacking your real cursor and focus. \
                     Two isolated options work on this Mac: (1) run the chat in a built-in {r} sandbox \
                     (detected — includes an isolated Linux Sway virtual screen), or (2) install Tart \
                     (`brew install cirruslabs/cli/tart`) and set TURNOUT_DESKTOP_VM=<vm-name> for isolated macOS VMs."
                ),
                None => "macOS cannot isolate host GUI apps without hijacking your real cursor and focus. \
                     To use virtual screens on this Mac, either run chats in a Podman/Docker sandbox \
                     (isolated Linux Sway screen) or install Tart (`brew install cirruslabs/cli/tart`) \
                     and set TURNOUT_DESKTOP_VM=<vm-name> for isolated macOS VMs."
                    .into(),
            };
            (
                Err("no isolated macOS screen backend (install tart + set TURNOUT_DESKTOP_VM, or use a Podman/Docker sandbox)".into()),
                DesktopStatusInfo {
                    available: false,
                    backend: "none".into(),
                    summary: oci
                        .map(|r| format!("Available in {r} sandboxes"))
                        .unwrap_or_else(|| "Unavailable on macOS host".into()),
                    detail,
                },
            )
        }
    }
}

fn find_oci_runtime() -> Option<&'static str> {
    if crate::capabilities::which("podman").is_some() {
        Some("Podman")
    } else if crate::capabilities::which("docker").is_some() {
        Some("Docker")
    } else {
        None
    }
}

pub fn desktop_status() -> DesktopStatusInfo {
    detect_status(
        turned_off(),
        crate::capabilities::which("tart"),
        crate::config::var("desktop_vm"),
        find_oci_runtime(),
    )
    .1
}

pub fn programs() -> Result<MacosPrograms, String> {
    detect_status(
        turned_off(),
        crate::capabilities::which("tart"),
        crate::config::var("desktop_vm"),
        find_oci_runtime(),
    )
    .0
}

/// Parse `tart run --vnc-experimental` stdout for a VNC URI:
/// `vnc://:<password>@127.0.0.1:<port>` or `vnc://127.0.0.1:<port>`.
pub fn parse_vnc_uri(line: &str) -> Option<(SocketAddr, Option<String>)> {
    let idx = line.find("vnc://")?;
    let rest = &line[idx + 6..];
    let token = rest
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ','))
        .next()?;
    let (auth, hostport) = match token.rsplit_once('@') {
        Some((a, hp)) => (Some(a), hp),
        None => (None, token),
    };
    let password = auth.and_then(|a| {
        let p = a.split_once(':').map(|(_, p)| p).unwrap_or(a);
        (!p.is_empty()).then(|| p.to_owned())
    });
    let hostport = hostport.trim_end_matches('/');
    let addr: SocketAddr = hostport.parse().ok()?;
    Some((addr, password))
}

fn vm_name(chat: BlockId) -> String {
    let s = chat.to_string().replace('-', "");
    format!("{VM_PREFIX}{}", &s[s.len() - 12..])
}

pub struct Desktops {
    programs: Result<MacosPrograms, String>,
    status: DesktopStatusInfo,
    link: HubLink,
    slots: Arc<Semaphore>,
    open: Mutex<HashMap<BlockId, Arc<Desktop>>>,
    starting: Mutex<HashMap<BlockId, Arc<tokio::sync::Mutex<()>>>>,
}

impl Desktops {
    pub fn new(
        _runtime_dir: &Path,
        _state_root: PathBuf,
        link: HubLink,
        _ports: Weak<super::super::ports::Ports>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let (programs, status) = detect_status(
            turned_off(),
            crate::capabilities::which("tart"),
            crate::config::var("desktop_vm"),
            find_oci_runtime(),
        );
        if let Ok(p) = &programs {
            let tart = p.tart.clone();
            tokio::spawn(async move { cleanup_leftover_vms(&tart).await });
        }
        let this = Arc::new(Self {
            programs,
            status,
            link,
            slots: Arc::new(Semaphore::new(CAP)),
            open: Default::default(),
            starting: Default::default(),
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
            }
        });
        this
    }

    pub fn available(&self) -> bool {
        self.programs.is_ok()
    }

    pub fn describe(&self, chat: BlockId) -> String {
        if let Some(d) = self.get(chat) {
            let s = d.state();
            return format!(
                "Screen: isolated macOS VM ({}x{} via Tart); drive it with desktop_* tools.",
                s.width, s.height
            );
        }
        if self.available() {
            format!(
                "Screen: not started ({}); any desktop_* tool boots an isolated macOS VM.",
                self.status.summary
            )
        } else {
            format!("Screen: {} ({})", self.status.summary, self.status.detail)
        }
    }

    /// Host macOS processes never receive a Linux `WAYLAND_DISPLAY` or `DISPLAY`.
    pub fn env(&self, _chat: BlockId) -> Vec<(String, String)> {
        vec![]
    }

    pub fn get(&self, chat: BlockId) -> Option<Arc<Desktop>> {
        let d = self.open.lock().unwrap().get(&chat).cloned()?;
        if d.is_closed() {
            self.open.lock().unwrap().remove(&chat);
            return None;
        }
        Some(d)
    }

    pub fn close(&self, chat: BlockId) {
        self.starting.lock().unwrap().remove(&chat);
        if let Some(d) = self.open.lock().unwrap().remove(&chat) {
            tokio::spawn(async move { d.shutdown().await });
        }
    }

    fn tidy(&self) {
        let idle: Vec<BlockId> = self
            .open
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, d)| d.is_closed() || d.idle_for() >= IDLE)
            .map(|(id, _)| *id)
            .collect();
        for id in idle {
            self.close(id);
        }
    }

    pub async fn report_all(&self) {
        let all: Vec<_> = self.open.lock().unwrap().values().cloned().collect();
        for d in all.into_iter().filter(|d| !d.is_closed()) {
            d.announce().await;
        }
    }

    pub async fn get_or_start(
        &self,
        chat: BlockId,
        workspace: Option<&Path>,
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
        let programs = self
            .programs
            .clone()
            .map_err(|_| anyhow!("{}", self.describe(chat)))?;
        let slot = match self.slots.clone().try_acquire_owned() {
            Ok(s) => s,
            Err(_) => tokio::time::timeout(WAIT, self.slots.clone().acquire_owned())
                .await
                .map_err(|_| {
                    anyhow!("{CAP} virtual screens are already open on this Mac; try again later.")
                })??,
        };
        let d = Desktop::start_tart(chat, programs, workspace, self.link.clone(), slot).await?;
        self.open.lock().unwrap().insert(chat, d.clone());
        d.announce().await;
        Ok(d)
    }

    pub async fn view<W, R>(&self, chat: BlockId, mut send: W, recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
        let Some(d) = self.get(chat) else {
            let _ = send.shutdown().await;
            anyhow::bail!("the chat has no screen");
        };
        d.viewer(true);
        let _gone = Leaving(d.clone());
        let d_taken = d.clone();
        let d_act = d.clone();
        rfb::proxy_vnc(
            d.vnc_addr,
            d.vnc_password.as_deref(),
            send,
            recv,
            move || d_taken.is_taken(),
            move || d_act.touch(),
        )
        .await
    }
}

struct Leaving(Arc<Desktop>);
impl Drop for Leaving {
    fn drop(&mut self) {
        self.0.viewer(false);
    }
}

async fn cleanup_leftover_vms(tart: &Path) {
    let Ok(out) = tokio::process::Command::new(tart)
        .args(["list", "--quiet"])
        .output()
        .await
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    for name in String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(VM_PREFIX))
    {
        let _ = tokio::process::Command::new(tart)
            .args(["stop", name])
            .output()
            .await;
        let _ = tokio::process::Command::new(tart)
            .args(["delete", name])
            .output()
            .await;
    }
}

pub(crate) struct VncEndpoint {
    addr: SocketAddr,
    password: Option<String>,
}

struct TartProcess {
    tart: PathBuf,
    vm: String,
    child: tokio::process::Child,
}

pub struct Desktop {
    pub chat: BlockId,
    tart: Option<PathBuf>,
    vm: Option<String>,
    child: Mutex<Option<tokio::process::Child>>,
    vnc_addr: SocketAddr,
    vnc_password: Option<String>,
    client: tokio::sync::Mutex<rfb::Client>,
    state: Mutex<DesktopState>,
    shot_scale: Mutex<f64>,
    viewers: Mutex<usize>,
    last_used: Mutex<Instant>,
    taken: watch::Sender<bool>,
    closed: AtomicBool,
    link: HubLink,
    _slot: OwnedSemaphorePermit,
}

impl Desktop {
    fn from_client(
        chat: BlockId,
        proc: Option<TartProcess>,
        vnc: VncEndpoint,
        client: rfb::Client,
        link: HubLink,
        slot: OwnedSemaphorePermit,
    ) -> Arc<Self> {
        let (tart, vm, child) = match proc {
            Some(p) => (Some(p.tart), Some(p.vm), Some(p.child)),
            None => (None, None, None),
        };
        let state = DesktopState {
            width: client.width,
            height: client.height,
            scale: 1,
            windows: vec![DesktopWindow {
                id: 1,
                app: "macos-vm".into(),
                title: if client.name.is_empty() {
                    "macOS VM".into()
                } else {
                    client.name.clone()
                },
                focused: true,
            }],
            taken_over: false,
        };
        Arc::new(Self {
            chat,
            tart,
            vm,
            child: Mutex::new(child),
            vnc_addr: vnc.addr,
            vnc_password: vnc.password,
            client: tokio::sync::Mutex::new(client),
            state: Mutex::new(state),
            shot_scale: Mutex::new(1.0),
            viewers: Mutex::new(0),
            last_used: Mutex::new(Instant::now()),
            taken: watch::channel(false).0,
            closed: AtomicBool::new(false),
            link,
            _slot: slot,
        })
    }

    /// Connect to an already-running RFB endpoint (used by unit tests).
    #[cfg(test)]
    pub(crate) async fn from_rfb(
        chat: BlockId,
        vnc: VncEndpoint,
        link: HubLink,
        slot: OwnedSemaphorePermit,
    ) -> anyhow::Result<Arc<Self>> {
        let client = rfb::Client::connect(vnc.addr, vnc.password.as_deref()).await?;
        Ok(Self::from_client(chat, None, vnc, client, link, slot))
    }

    async fn start_tart(
        chat: BlockId,
        programs: MacosPrograms,
        workspace: Option<&Path>,
        link: HubLink,
        slot: OwnedSemaphorePermit,
    ) -> anyhow::Result<Arc<Self>> {
        let name = vm_name(chat);
        // Clean any stale clone of the same name first.
        let _ = tokio::process::Command::new(&programs.tart)
            .args(["delete", &name])
            .output()
            .await;
        let clone = tokio::process::Command::new(&programs.tart)
            .args(["clone", &programs.base_vm, &name])
            .output()
            .await
            .context("running `tart clone`")?;
        if !clone.status.success() {
            bail!(
                "tart clone {} failed: {}",
                programs.base_vm,
                String::from_utf8_lossy(&clone.stderr).trim()
            );
        }

        let mut args = vec![
            "run".into(),
            "--no-graphics".into(),
            "--vnc-experimental".into(),
        ];
        if let Some(dir) = workspace {
            args.push(format!("--dir=workspace:{}", dir.display()));
        }
        args.push(name.clone());

        let mut cmd = tokio::process::Command::new(&programs.tart);
        cmd.args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tokio::process::Command::new(&programs.tart)
                    .args(["delete", &name])
                    .output()
                    .await;
                return Err(e.into());
            }
        };
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("no tart stdout"))?;
        let mut lines = BufReader::new(stdout).lines();
        let found = tokio::time::timeout(BOOT_TIMEOUT, async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(uri) = parse_vnc_uri(&line) {
                    return Ok(uri);
                }
            }
            Err(anyhow!("tart exited before advertising a VNC endpoint"))
        })
        .await;
        let (vnc_addr, vnc_password) = match found {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let _ = child.start_kill();
                let _ = tokio::process::Command::new(&programs.tart)
                    .args(["delete", &name])
                    .output()
                    .await;
                return Err(e);
            }
            Err(_) => {
                let _ = child.start_kill();
                let _ = tokio::process::Command::new(&programs.tart)
                    .args(["delete", &name])
                    .output()
                    .await;
                bail!("tart VM timed out waiting for VNC server");
            }
        };
        // Retry RFB connect briefly while the VM's VNC listener comes up.
        let deadline = Instant::now() + Duration::from_secs(15);
        let client = loop {
            match rfb::Client::connect(vnc_addr, vnc_password.as_deref()).await {
                Ok(c) => break c,
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(e) => {
                    let _ = child.start_kill();
                    let _ = tokio::process::Command::new(&programs.tart)
                        .args(["stop", &name])
                        .output()
                        .await;
                    let _ = tokio::process::Command::new(&programs.tart)
                        .args(["delete", &name])
                        .output()
                        .await;
                    return Err(e.context("connecting to tart VM VNC server"));
                }
            }
        };
        Ok(Self::from_client(
            chat,
            Some(TartProcess {
                tart: programs.tart,
                vm: name,
                child,
            }),
            VncEndpoint {
                addr: vnc_addr,
                password: vnc_password,
            },
            client,
            link,
            slot,
        ))
    }

    pub fn state(&self) -> DesktopState {
        self.state.lock().unwrap().clone()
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

    pub async fn focus_window(&self, _id: i64) -> anyhow::Result<()> {
        Ok(())
    }

    pub async fn wait_for_user(&self) -> anyhow::Result<()> {
        let mut rx = self.taken.subscribe();
        let free = tokio::time::timeout(WAIT, rx.wait_for(|t| !*t)).await;
        anyhow::ensure!(
            matches!(free, Ok(Ok(_))),
            "The user is using the screen and hasn't given it back within a minute. \
             Screenshots still work."
        );
        Ok(())
    }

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

    fn viewer(self: &Arc<Self>, came: bool) {
        let last = {
            let mut v = self.viewers.lock().unwrap();
            *v = if came { *v + 1 } else { v.saturating_sub(1) };
            *v == 0
        };
        if !came && last {
            let d = self.clone();
            tokio::spawn(async move {
                d.set_taken(false).await;
                d.touch();
            });
        }
    }

    async fn announce(&self) {
        let state = self.state();
        self.link
            .emit(DaemonEvent::Desktop {
                block_id: self.chat,
                state: Some(state),
            })
            .await;
    }

    pub async fn shutdown(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let child = self.child.lock().unwrap().take();
        if let Some(mut c) = child {
            let _ = c.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), c.wait()).await;
        }
        if let (Some(tart), Some(vm)) = (&self.tart, &self.vm) {
            let _ = tokio::process::Command::new(tart)
                .args(["stop", vm])
                .output()
                .await;
            let _ = tokio::process::Command::new(tart)
                .args(["delete", vm])
                .output()
                .await;
        }
        self.link
            .emit(DaemonEvent::Desktop {
                block_id: self.chat,
                state: None,
            })
            .await;
    }
}

pub mod tools {
    use super::{Desktop, HEADER, keys, rfb};
    use crate::runner::tools::Content;
    use anyhow::{anyhow, bail};
    use serde_json::{Value, json};
    use std::time::Duration;
    use turnout_protocol::ids::BlockId;

    const MAX_SIDE: u32 = 1568;

    pub fn is_tool(name: &str) -> bool {
        name.starts_with("desktop_")
    }

    pub fn definitions() -> Vec<Value> {
        let num = |d: &str| json!({"type": "number", "description": d});
        let int = |d: &str| json!({"type": "integer", "description": d});
        let str_ = |d: &str| json!({"type": "string", "description": d});
        let bool_ = |d: &str| json!({"type": "boolean", "description": d});
        let region = json!({
            "type": "object",
            "properties": {"x": num("Left"), "y": num("Top"), "width": num("Width"), "height": num("Height")},
            "required": ["x", "y", "width", "height"],
            "additionalProperties": false
        });
        let pt = json!({
            "type": "object",
            "properties": {"x": num("X"), "y": num("Y")},
            "required": ["x", "y"],
            "additionalProperties": false
        });
        vec![
            json!({
                "name": "desktop_windows",
                "description": "Describe the chat's isolated macOS VM screen (size and workspace mount path).",
                "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            }),
            json!({
                "name": "desktop_screenshot",
                "description": "Take a JPEG screenshot of the chat's isolated macOS VM screen or a region of it.",
                "inputSchema": {"type": "object", "properties": {"region": region.clone()}, "additionalProperties": false},
            }),
            json!({
                "name": "desktop_zoom",
                "description": "Crop a region of the screen at full resolution to inspect small text or icons.",
                "inputSchema": {"type": "object", "properties": {"region": region}, "required": ["region"], "additionalProperties": false},
            }),
            json!({
                "name": "desktop_click",
                "description": "Click at screen coordinates (x, y) inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "x": num("X in screenshot pixels"),
                        "y": num("Y in screenshot pixels"),
                        "button": {"type": "string", "enum": ["left", "middle", "right"]},
                        "count": int("1 = click, 2 = double click"),
                    },
                    "required": ["x", "y"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_type",
                "description": "Type text into the focused field inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"text": str_("Text to type"), "submit": bool_("Press Return after typing")},
                    "required": ["text"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_key",
                "description": "Press a key or chord (e.g. `cmd+space`, `Return`, `Escape`, `ctrl+c`) inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"keys": str_("Key or chord"), "repeat": int("Times to press (default 1)")},
                    "required": ["keys"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_scroll",
                "description": "Scroll at (x, y) inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "x": num("X"),
                        "y": num("Y"),
                        "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                        "amount": int("Wheel ticks (default 3)"),
                    },
                    "required": ["x", "y", "direction"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_drag",
                "description": "Drag from one point to another inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"from": pt.clone(), "to": pt, "steps": int("Intermediate steps (default 8)")},
                    "required": ["from", "to"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_mouse",
                "description": "Move the pointer or press/release the primary button inside the isolated macOS VM.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["move", "down", "up"]},
                        "x": num("X"),
                        "y": num("Y"),
                    },
                    "required": ["action", "x", "y"],
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_clipboard",
                "description": "Read or write the isolated macOS VM's clipboard.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"write": str_("If set, write this text to the VM clipboard; else read it")},
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_wait",
                "description": "Wait briefly for the screen to change or settle.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"timeout_ms": int("Milliseconds to wait (default 1000, max 10000)")},
                    "additionalProperties": false,
                },
            }),
            json!({
                "name": "desktop_close",
                "description": "Stop and delete this chat's ephemeral isolated macOS VM.",
                "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            }),
        ]
    }

    pub struct Reply {
        pub content: Vec<Content>,
        pub shot: Option<Vec<u8>>,
    }

    fn pt(d: &Desktop, x: f64, y: f64) -> (u16, u16) {
        let s = *d.shot_scale.lock().unwrap();
        let st = d.state();
        let px = ((x * s).round() as i64).clamp(0, st.width.saturating_sub(1) as i64) as u16;
        let py = ((y * s).round() as i64).clamp(0, st.height.saturating_sub(1) as i64) as u16;
        (px, py)
    }

    pub async fn call(d: &Desktop, name: &str, args: &Value) -> anyhow::Result<Reply> {
        d.touch();
        let reply = |t: String| Reply {
            content: vec![Content::Text(t)],
            shot: None,
        };
        match name {
            "desktop_windows" => {
                let s = d.state();
                Ok(reply(format!(
                    "{HEADER}\nIsolated macOS VM screen ({}x{}). Your repo folder is mounted inside the VM at `/Volumes/My Shared Files/workspace`. Use `desktop_screenshot` and coordinate tools (`desktop_click`, `desktop_type`, `desktop_key`) to drive apps.",
                    s.width, s.height
                )))
            }
            "desktop_screenshot" | "desktop_zoom" => {
                let mut c = d.client.lock().await;
                let full = c.capture().await?;
                let (w, h) = full.dimensions();
                let (img, desc, is_full) =
                    if let Some(r) = args.get("region").filter(|v| !v.is_null()) {
                        let s = *d.shot_scale.lock().unwrap();
                        let rx = ((r["x"].as_f64().unwrap_or(0.0) * s).round() as u32)
                            .min(w.saturating_sub(1));
                        let ry = ((r["y"].as_f64().unwrap_or(0.0) * s).round() as u32)
                            .min(h.saturating_sub(1));
                        let rw = ((r["width"].as_f64().unwrap_or(0.0) * s).round() as u32)
                            .max(1)
                            .min(w - rx);
                        let rh = ((r["height"].as_f64().unwrap_or(0.0) * s).round() as u32)
                            .max(1)
                            .min(h - ry);
                        let crop = image::imageops::crop_imm(&full, rx, ry, rw, rh).to_image();
                        (crop, format!("Region {rw}x{rh} at {rx},{ry}."), false)
                    } else {
                        (full, format!("The screen, {w}x{h} at 0,0."), true)
                    };
                let (jpeg, scale) = rfb::encode_jpeg(&img, MAX_SIDE)?;
                if is_full {
                    *d.shot_scale.lock().unwrap() = scale;
                }
                Ok(Reply {
                    content: vec![
                        Content::Text(format!("{desc}\n{HEADER}")),
                        Content::Jpeg(jpeg.clone()),
                    ],
                    shot: Some(jpeg),
                })
            }
            "desktop_click" => {
                d.wait_for_user().await?;
                let x = args["x"].as_f64().ok_or_else(|| anyhow!("x is required"))?;
                let y = args["y"].as_f64().ok_or_else(|| anyhow!("y is required"))?;
                let mask = match args["button"].as_str().unwrap_or("left") {
                    "left" => 1u8,
                    "middle" => 2u8,
                    "right" => 4u8,
                    b => bail!("unknown button {b:?}"),
                };
                let count = args["count"].as_u64().unwrap_or(1).clamp(1, 3);
                let (px, py) = pt(d, x, y);
                let mut c = d.client.lock().await;
                for _ in 0..count {
                    c.pointer(0, px, py).await?;
                    c.pointer(mask, px, py).await?;
                    c.pointer(0, px, py).await?;
                }
                Ok(reply(format!("Clicked at {px},{py}.")))
            }
            "desktop_type" => {
                d.wait_for_user().await?;
                let text = args["text"]
                    .as_str()
                    .ok_or_else(|| anyhow!("text is required"))?;
                let mut c = d.client.lock().await;
                for ch in text.chars() {
                    let sym = keys::char_sym(ch);
                    if let Some(code) = keys::keysym_code(&sym) {
                        c.key(true, code).await?;
                        c.key(false, code).await?;
                    }
                }
                if args["submit"] == true {
                    c.key(true, 0xff0d).await?;
                    c.key(false, 0xff0d).await?;
                }
                Ok(reply(format!("Typed {} characters.", text.chars().count())))
            }
            "desktop_key" => {
                d.wait_for_user().await?;
                let spec = args["keys"]
                    .as_str()
                    .ok_or_else(|| anyhow!("keys is required"))?;
                let chord = keys::chord(spec)?;
                let code = keys::keysym_code(&chord.sym)
                    .ok_or_else(|| anyhow!("unsupported key {:?}", chord.sym))?;
                let mods = keys::modifier_keysyms(chord.mods);
                let repeat = args["repeat"].as_u64().unwrap_or(1).clamp(1, 20);
                let mut c = d.client.lock().await;
                for _ in 0..repeat {
                    for &m in &mods {
                        c.key(true, m).await?;
                    }
                    c.key(true, code).await?;
                    c.key(false, code).await?;
                    for &m in mods.iter().rev() {
                        c.key(false, m).await?;
                    }
                }
                Ok(reply(format!("Pressed {spec}.")))
            }
            "desktop_scroll" => {
                d.wait_for_user().await?;
                let x = args["x"].as_f64().ok_or_else(|| anyhow!("x is required"))?;
                let y = args["y"].as_f64().ok_or_else(|| anyhow!("y is required"))?;
                let bit = match args["direction"].as_str().unwrap_or("down") {
                    "up" => 1u8 << 3,
                    "down" => 1u8 << 4,
                    "left" => 1u8 << 5,
                    "right" => 1u8 << 6,
                    other => bail!("unknown direction {other:?}"),
                };
                let amount = args["amount"].as_u64().unwrap_or(3).clamp(1, 30);
                let (px, py) = pt(d, x, y);
                let mut c = d.client.lock().await;
                for _ in 0..amount {
                    c.pointer(bit, px, py).await?;
                    c.pointer(0, px, py).await?;
                }
                Ok(reply(format!("Scrolled at {px},{py}.")))
            }
            "desktop_drag" => {
                d.wait_for_user().await?;
                let fx = args["from"]["x"]
                    .as_f64()
                    .ok_or_else(|| anyhow!("from.x required"))?;
                let fy = args["from"]["y"]
                    .as_f64()
                    .ok_or_else(|| anyhow!("from.y required"))?;
                let tx = args["to"]["x"]
                    .as_f64()
                    .ok_or_else(|| anyhow!("to.x required"))?;
                let ty = args["to"]["y"]
                    .as_f64()
                    .ok_or_else(|| anyhow!("to.y required"))?;
                let steps = args["steps"].as_u64().unwrap_or(8).clamp(1, 40);
                let (x0, y0) = pt(d, fx, fy);
                let (x1, y1) = pt(d, tx, ty);
                let mut c = d.client.lock().await;
                c.pointer(0, x0, y0).await?;
                c.pointer(1, x0, y0).await?;
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    let ix = (x0 as f64 + (x1 as f64 - x0 as f64) * t).round() as u16;
                    let iy = (y0 as f64 + (y1 as f64 - y0 as f64) * t).round() as u16;
                    c.pointer(1, ix, iy).await?;
                }
                c.pointer(0, x1, y1).await?;
                Ok(reply(format!("Dragged {x0},{y0} -> {x1},{y1}.")))
            }
            "desktop_mouse" => {
                d.wait_for_user().await?;
                let x = args["x"].as_f64().ok_or_else(|| anyhow!("x required"))?;
                let y = args["y"].as_f64().ok_or_else(|| anyhow!("y required"))?;
                let (px, py) = pt(d, x, y);
                let mask = match args["action"].as_str().unwrap_or("move") {
                    "move" | "up" => 0u8,
                    "down" => 1u8,
                    other => bail!("unknown mouse action {other:?}"),
                };
                d.client.lock().await.pointer(mask, px, py).await?;
                Ok(reply(format!("Pointer at {px},{py}.")))
            }
            "desktop_clipboard" => {
                if let Some(text) = args["write"].as_str() {
                    d.wait_for_user().await?;
                    d.client.lock().await.set_clipboard(text).await?;
                    Ok(reply(format!(
                        "Wrote {} bytes to the VM clipboard.",
                        text.len()
                    )))
                } else {
                    let txt = d.client.lock().await.clipboard().to_owned();
                    Ok(reply(format!("{HEADER}\n{txt}")))
                }
            }
            "desktop_wait" => {
                let ms = args["timeout_ms"].as_u64().unwrap_or(500).min(10_000);
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(reply(format!("Waited {ms} ms.")))
            }
            other => bail!("unsupported desktop tool {other:?} on macOS VM"),
        }
    }

    impl crate::runner::Runner {
        pub async fn desktop_tool(
            &self,
            chat: BlockId,
            name: &str,
            args: &Value,
        ) -> anyhow::Result<Vec<Content>> {
            if name == "desktop_close" {
                let had = self.desktops.get(chat).is_some();
                self.desktops.close(chat);
                return Ok(vec![Content::Text(if had {
                    "Closed the chat's isolated macOS VM screen.".into()
                } else {
                    "This chat had no open screen.".into()
                })]);
            }
            let ws = self.block(chat).map(|b| b.workspace.path);
            let d = self.desktops.get_or_start(chat, ws.as_deref()).await?;
            let r = call(&d, name, args).await?;
            if let Some(jpeg) = r.shot {
                self.show_screenshot(chat, jpeg, "screen".into()).await;
            }
            Ok(r.content)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_cache::LocalCache;
    use crate::runner::tools::Content;
    use serde_json::json;

    #[test]
    fn detects_macos_backends_honestly() {
        let (p, s) = detect_status(
            true,
            Some("/opt/bin/tart".into()),
            Some("sonoma".into()),
            Some("Podman"),
        );
        assert!(p.is_err());
        assert!(!s.available);
        assert_eq!(s.backend, "none");

        let (p, s) = detect_status(false, None, None, Some("Podman"));
        assert!(p.is_err());
        assert!(!s.available);
        assert!(s.summary.contains("Podman"));
        assert!(s.detail.contains("cursor"));

        let (p, s) = detect_status(false, Some("/opt/bin/tart".into()), None, None);
        assert!(p.is_err());
        assert!(!s.available);
        assert!(s.detail.contains("TURNOUT_DESKTOP_VM"));

        let (p, s) = detect_status(
            false,
            Some("/opt/bin/tart".into()),
            Some("macos-sequoia".into()),
            None,
        );
        assert_eq!(
            p.unwrap(),
            MacosPrograms {
                tart: "/opt/bin/tart".into(),
                base_vm: "macos-sequoia".into(),
            }
        );
        assert!(s.available);
        assert_eq!(s.backend, "tart_vm");
    }

    #[test]
    fn parses_tart_vnc_stdout_lines() {
        assert_eq!(
            parse_vnc_uri("VNC server is running at vnc://:alpha-beta@127.0.0.1:59123"),
            Some((
                "127.0.0.1:59123".parse().unwrap(),
                Some("alpha-beta".into())
            ))
        );
        assert_eq!(
            parse_vnc_uri("vnc://127.0.0.1:5900"),
            Some(("127.0.0.1:5900".parse().unwrap(), None))
        );
        assert_eq!(parse_vnc_uri("Booting macOS VM..."), None);
    }

    #[tokio::test]
    async fn macos_desktop_tools_drive_rfb_end_to_end() {
        let (addr, log) = rfb::tests::spawn_mock_rfb(Some("vm-pass"), 320, 200).await;
        let link = HubLink::new(LocalCache::in_memory().await.unwrap());
        let sem = Arc::new(Semaphore::new(1));
        let slot = sem.acquire_owned().await.unwrap();
        let d = Desktop::from_rfb(
            BlockId::new(),
            VncEndpoint {
                addr,
                password: Some("vm-pass".into()),
            },
            link,
            slot,
        )
        .await
        .unwrap();

        let r = tools::call(&d, "desktop_screenshot", &json!({}))
            .await
            .unwrap();
        assert!(r.shot.is_some());
        assert!(matches!(r.content[0], Content::Text(ref t) if t.contains("320x200")));

        tools::call(&d, "desktop_click", &json!({"x": 40, "y": 50}))
            .await
            .unwrap();
        tools::call(&d, "desktop_type", &json!({"text": "hi", "submit": true}))
            .await
            .unwrap();
        tools::call(&d, "desktop_key", &json!({"keys": "cmd+c"}))
            .await
            .unwrap();
        tools::call(&d, "desktop_clipboard", &json!({"write": "copied"}))
            .await
            .unwrap();
        let clip = tools::call(&d, "desktop_clipboard", &json!({}))
            .await
            .unwrap();
        assert!(matches!(clip.content[0], Content::Text(ref t) if t.ends_with("copied")));

        // Flush stream with a screenshot before inspecting mock server log.
        let _ = tools::call(&d, "desktop_screenshot", &json!({}))
            .await
            .unwrap();
        let events = log.lock().unwrap().clone();
        assert!(events.contains(&"ptr:1:40,50".to_owned()), "{events:?}");
        assert!(events.contains(&"key:1:0x68".to_owned()), "{events:?}");
        assert!(events.contains(&"key:1:0xff0d".to_owned()), "{events:?}");
        assert!(events.contains(&"key:1:0xffeb".to_owned()), "{events:?}");
        assert!(events.contains(&"cut:copied".to_owned()), "{events:?}");
        d.shutdown().await;
    }
}
